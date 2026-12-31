use super::{self as narrative, Person, Query};
use crate::{
    host::{HostError, HostFuture, ToolConcurrency, ToolExecutionContext},
    timeline_tree::TimelineTree,
    tool_registry::{ToolContribution, ToolHandler, ToolRegistry, definition},
};
use dim_agent_runtime::{AgentBuilder, Feature, Names};
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[cfg(feature = "testing")]
pub use super::testing;

pub const RECALL_TOOL: &str = "recall";

pub(crate) fn feature() -> Feature {
    Feature::new("Recall").session("Recall", |names| Ok(Box::new(RecallPlugin::new(names)?)))
}

pub fn install(builder: &mut AgentBuilder) {
    builder.require_feature(feature());
}

fn recall_definition() -> ToolDefinition {
    let mut definition = definition(
        RECALL_TOOL,
        "Recall what happened earlier in this conversation, including what a compaction summarized: what the user said, what you did and what came back. With no arguments it lists past turns; open any line by its id, or search with about. A shortened input that ends in [input <id>] is read in full by opening that id.",
        json!({
            "type": "object",
            "properties": narrative::query_properties(),
            "additionalProperties": false
        }),
    );
    definition.source = ToolSource::Extension;
    definition.risk = Some("session".into());
    definition
}

pub(crate) struct RecallPlugin {
    tree: Key<TimelineTree>,
    tools: Key<ToolRegistry>,
}

impl RecallPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            tools: names.key()?,
        })
    }
}

impl DynPlugin for RecallPlugin {
    fn name(&self) -> &str {
        "Recall"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.tools.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let tools = ctx.require_at(&self.tools)?;
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: recall_definition(),
                    handler: Arc::new(RecallTool(tree)),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

struct RecallTool(Arc<TimelineTree>);

impl RecallTool {
    async fn run(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        let query = match Query::parse(RECALL_TOOL, &call.input) {
            Ok(query) => query,
            Err(message) => return Ok(ToolResult::error(message)),
        };
        narrative::read(
            &self.0,
            &context.branch_id,
            Some(&context.turn_id),
            Person::Second,
            &query,
            &cancel,
        )
        .await
    }
}

impl ToolHandler for RecallTool {
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Concurrent
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(self.run(call, context, cancel))
    }
}
