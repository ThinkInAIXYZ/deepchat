use crate::{RUN_JS_TOOL, branch::RunProgram};
use dim_agent_capabilities::{
    host::{HostError, HostFuture, ToolExecutionContext},
    tool_registry::{ToolContribution, ToolHandler, ToolRegistry, definition},
};
use dim_agent_runtime::{LineCall, Names, RouteError, SessionScope};
use dim_agent_types::{ToolCall, ToolResult, ToolSource};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const DESCRIPTION: &str = "Run a raw JavaScript async function body in a fresh context. Top-level await and return are supported.

Give every program a title: one short line, at most 20 characters, saying what it does. The transcript shows it instead of `Ran code`, so write it for the person watching.

Write `code` as a JSON string value: JSON string rules encode quotes, line breaks, and backslashes. Text the program carries — file contents, shell commands, patterns — is read again by JavaScript string or template literal rules. Choose a literal form that fits the text and write it so it survives both readings; prefer plain quoted strings when in doubt.

All tools are discovered and called through `run_js`.
Delegated core builtin tool signatures are already provided in `<dim-state source=\"dim/codemode/core-tools\">` and can be called directly with `tools.call(name, args)` (use `tools.schema` if you need full details).
For other tools, find what you need with `tools.list` or `tools.search` (search may miss tools whose wording differs, so check `tools.list` before assuming something is unavailable), inspect parameters with `tools.schema`, then call them with `tools.call`.

tools.search(query, { type?, cursor? }) -> Page
tools.list({ type?, cursor? }) -> Page
  type: \"builtin\" | \"extension\" | \"mcp\" (or array); pass nextCursor as cursor while hasMore is true
  Page: {tools: [{name, type, server?, originalName?, temporary?, description}], total, returned, hasMore, nextCursor}
tools.schema(name | names[]) -> [{name, inputSchema}]
tools.call(name, args) -> tool result
  args is a JSON object.
  {content, structuredContent?, isError?, ...}: content is a string or content blocks; structuredContent holds structured data.
  Returning an unmodified result (even inside arrays or objects) outputs only {content}.
  For the value alone: return (await tools.call(name, args)).content
  For structured data: pick fields from result.structuredContent explicitly.
  A failed tool throws ToolCallError with code, message, and optional data. Catch only expected probe failures.
  Use Promise.all for independent reads and await edits before tests.
  run_js cannot call itself.

When a program spans several tools or feeds a count, sum, or comparison, compute the result in JavaScript and return a named object whose fields keep each value with its source; do not return a positional array of raw child results for a later step to tally.

No Node, filesystem, network, timers or console. The only host surface is `tools`.
Return a JSON-serializable value; undefined becomes null. Do not JSON.stringify.
Only the outer return enters model context. Its JSON must fit the UTF-8 byte limit before images are restored.
Images pass through from `return result`, `return result.content`, or nested inside returned arrays and named objects (preserving surrounding keys, delimiters, and sibling values as text). Each image must exactly match an image block delivered by a successful tools.call in this program; unmatched items stay JSON text, and if no image matches, the whole return stays JSON text.";

pub struct CodeModeSessionPlugin {
    tools: Key<ToolRegistry>,
    identity: Key<SessionScope>,
}

impl CodeModeSessionPlugin {
    pub fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            tools: names.key()?,
            identity: names.key()?,
        })
    }
}

impl DynPlugin for CodeModeSessionPlugin {
    fn name(&self) -> &str {
        "CodeModeSession"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tools.erase(), self.identity.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tools = ctx.require_at(&self.tools)?;
            let identity = ctx.require_at(&self.identity)?;
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: run_js_definition(),
                    handler: Arc::new(CodeModeTool { identity }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

fn run_js_definition() -> dim_agent_types::ToolDefinition {
    let mut definition = definition(
        RUN_JS_TOOL,
        DESCRIPTION,
        json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "description": "A single-line transcript label of at most 20 characters naming what the program does. Use a 2-5 word noun phrase such as \"CLI check\" or \"Diff review\", capitalizing the first word where appropriate."
                },
                "code": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Raw JavaScript async function body. Return a JSON-serializable value."
                }
            },
            "required": ["code", "title"],
            "additionalProperties": false
        }),
    );
    definition.source = ToolSource::Extension;
    definition.risk = Some("session".into());
    definition
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CodeModeInput {
    code: String,
    #[allow(
        dead_code,
        reason = "the call's Timeline input carries the label to clients; the handler never reads it"
    )]
    title: Option<String>,
}

struct CodeModeTool {
    identity: Arc<SessionScope>,
}

impl ToolHandler for CodeModeTool {
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("Code Mode program cancelled".into()));
            }
            let input: CodeModeInput =
                serde_json::from_value(serde_json::Value::Object(call.input)).map_err(|error| {
                    HostError::failed(format!("Invalid run_js arguments: {error}"))
                })?;
            let line = context.branch_id.clone();
            let request = RunProgram {
                outer_call_id: call.id,
                code: input.code,
                context,
            };
            let reply = self
                .identity
                .line_call(LineCall::new(
                    line,
                    "codeModeLine",
                    "run",
                    vec![serde_json::to_value(&request).expect("Code Mode request is data")],
                ))
                .await
                .map_err(routed)?;
            serde_json::from_value::<ToolResult>(reply.unwrap_or_default())
                .map_err(|error| HostError::failed(error.to_string()))
        })
    }
}

fn routed(error: RouteError) -> HostError {
    match error {
        RouteError::NoLine { .. } | RouteError::LineEnded { .. } | RouteError::NoService { .. } => {
            HostError::failed("Code Mode is not available on the calling line")
        }
        RouteError::Owner {
            code: Some(code),
            message,
            ..
        } if code == "cancelled" => HostError::Cancelled(message),
        RouteError::Owner { message, .. } => HostError::failed(message),
        other => HostError::failed(other.to_string()),
    }
}
