use crate::engine::{
    AdmittedInput, Caller, ModalityTasksError, TaskExport, cancel_as, export_as, status_as,
    submit_as, task_directory, wait_as,
};
#[cfg(unix)]
use crate::engine::{open_verified, same_file};
use crate::task::TaskState;
use crate::{ModalityTasks, TaskSubmit};
use dim_agent_capabilities::host::{
    CancelledFn, HostFuture, ToolConcurrency, ToolExecutionContext,
};
use dim_agent_capabilities::permission::file_access::{FileAccessFacts, FileFacts};
use dim_agent_capabilities::permission::{AdviceReply, AdviceRequest, Decision, Permission};
use dim_agent_capabilities::tool_registry::{
    ToolContribution, ToolHandler, ToolRegistry, definition,
};
use dim_agent_runtime::{Feature, Names, SessionScope};
use dim_agent_types::grant::GrantMode;
use dim_agent_types::{FileAccess, ModelId, ToolCall, ToolResult, ToolSource};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const TOOL: &str = "modality";
const MAX_REPLY_TEXT_BYTES: usize = 32 * 1024;

pub fn feature() -> Feature {
    Feature::new("ModalitySession")
        .session(TOOL, |names| {
            Ok(Box::new(ModalitySessionPlugin::new(names)?))
        })
        .branch("ModalityApproval", |names| {
            Ok(Box::new(ModalityApprovalPlugin::new(names)?))
        })
}

pub struct ModalitySessionPlugin {
    tools: Key<ToolRegistry>,
    scope: Key<SessionScope>,
    facts: Key<FileAccessFacts>,
    tasks: Key<ModalityTasks>,
}
impl ModalitySessionPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            tools: names.key()?,
            scope: names.key()?,
            facts: names.key()?,
            tasks: names.key()?,
        })
    }
}
impl DynPlugin for ModalitySessionPlugin {
    fn name(&self) -> &str {
        "ModalitySession"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tools.erase(), self.scope.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tools = ctx.require_at(&self.tools)?;
            if ctx.get_at(&self.tasks).is_none() {
                return Ok(Effect::Done);
            }
            let handler = Arc::new(ModalityTool {
                tasks: self.tasks.clone(),
                scope: ctx.require_at(&self.scope)?,
                facts: self.facts.clone(),
                ctx: ctx.clone(),
            });
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: tool_definition(),
                    handler,
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

fn tool_definition() -> dim_agent_types::ToolDefinition {
    let mut tool = definition(
        TOOL,
        "Submit and read Modality tasks: image generate, edit and enhance; video; speech synthesis and transcription; OCR; music, audio, asset and motion where this build serves them. `capabilities` answers what this build serves now, with the reason each unavailable operation gives. `submit` starts one task and returns its id; `params` is the operation's own parameter object, validated by the Modality owner, so read the capability text first. `status` reads a record; `wait` waits for it to end or for `timeoutMs`; `cancel` stops it where the provider allows. The provider bills each generation, and a submitted video job cannot be cancelled by the provider. Results stay in Modality's files: the reply names each result file with its media type, size and path for the read tool, which views images, and keeps transcripts and OCR text; pixels are not attached. Outside full-access, reading a result path asks for approval; a client without a shell retrieves results by task id and file name.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["action"],
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["capabilities", "submit", "status", "wait", "cancel"],
                    "description": "What to do."
                },
                "category": {
                    "type": "string",
                    "description": "The Modality category: image, video, speech, ocr, music, audio, asset or motion."
                },
                "operation": {
                    "type": "string",
                    "description": "The operation in the category, such as generate, edit, enhance, synthesize, transcribe or recognize."
                },
                "params": {
                    "type": "object",
                    "additionalProperties": true,
                    "description": "The operation's own parameters; the Modality owner validates them."
                },
                "files": {
                    "type": "array",
                    "description": "Input files; each path is absolute or relative to the Session working directory, and must be readable under the Session's file access.",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["name", "mediaType", "path"],
                        "properties": {
                            "name": {"type": "string", "description": "The file's name inside the task."},
                            "mediaType": {"type": "string", "description": "Its media type, such as image/png, audio/mpeg or application/pdf."},
                            "path": {"type": "string", "description": "Its path."}
                        }
                    }
                },
                "model": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["providerId", "modelId"],
                    "description": "One model instead of the operation's current default.",
                    "properties": {
                        "providerId": {"type": "string"},
                        "modelId": {"type": "string"}
                    }
                },
                "node": {
                    "type": "string",
                    "description": "The node a host-executed category runs on."
                },
                "clientTaskId": {
                    "type": "string",
                    "description": "An idempotency key: a submission repeating it answers the task it already made."
                },
                "taskId": {
                    "type": "string",
                    "description": "The task status, wait and cancel name."
                },
                "timeoutMs": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "The longest wait, in milliseconds."
                }
            }
        }),
    );
    tool.source = ToolSource::Extension;
    tool.risk = Some("network".into());
    tool
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Capabilities,
    Submit,
    Status,
    Wait,
    Cancel,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    action: Action,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    operation: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    files: Vec<FileInput>,
    #[serde(default)]
    model: Option<ModelId>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    client_task_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileInput {
    name: String,
    media_type: String,
    path: String,
}

struct ModalityTool {
    tasks: Key<ModalityTasks>,
    scope: Arc<SessionScope>,
    facts: Key<FileAccessFacts>,
    ctx: Ctx,
}

impl ToolHandler for ModalityTool {
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Concurrent
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            let input: Input = match serde_json::from_value(Value::Object(call.input)) {
                Ok(input) => input,
                Err(error) => return Ok(ToolResult::error(format!("invalid input: {error}"))),
            };
            let Some(tasks) = self.ctx.get_at(&self.tasks) else {
                return Ok(task_error(ModalityTasksError::ServiceReloading {
                    message: "the Modality owner is not loaded; the task methods are available once it is active".into(),
                }));
            };
            let cancelled = cancelled_when(&cancel);
            match input.action {
                Action::Capabilities => match tasks.capabilities(cancelled).await {
                    Ok(snapshot) => Ok(ToolResult::text(
                        serde_json::to_string_pretty(&snapshot).unwrap_or_else(|error| {
                            format!("The snapshot cannot be written: {error}")
                        }),
                    )),
                    Err(error) => Ok(task_error(error)),
                },
                Action::Submit => self.submit(&tasks, input, &cancel, cancelled).await,
                Action::Status => match input.task_id.clone() {
                    Some(task_id) => {
                        let caller = self
                            .caller(&tasks, &task_id, GrantMode::Read, &cancel)
                            .await;
                        match status_as(&tasks, caller.clone(), crate::TaskStatus { task_id }).await
                        {
                            Ok(reply) => self.describe(&tasks, &caller, reply).await,
                            Err(error) => Ok(task_error(error)),
                        }
                    }
                    None => Ok(missing_task_id(input.action)),
                },
                Action::Wait => match input.task_id.clone() {
                    Some(task_id) => {
                        let caller = self
                            .caller(&tasks, &task_id, GrantMode::Read, &cancel)
                            .await;
                        match wait_as(
                            &tasks,
                            caller.clone(),
                            crate::TaskWait {
                                task_id,
                                timeout_ms: input.timeout_ms,
                            },
                            cancelled,
                        )
                        .await
                        {
                            Ok(reply) => self.describe(&tasks, &caller, reply).await,
                            Err(error) => Ok(task_error(error)),
                        }
                    }
                    None => Ok(missing_task_id(input.action)),
                },
                Action::Cancel => match input.task_id.clone() {
                    Some(task_id) => {
                        let caller = self
                            .caller(&tasks, &task_id, GrantMode::Write, &cancel)
                            .await;
                        match cancel_as(
                            &tasks,
                            caller.clone(),
                            crate::TaskCancel { task_id },
                            cancelled,
                        )
                        .await
                        {
                            Ok(reply) => self.describe(&tasks, &caller, reply).await,
                            Err(error) => Ok(task_error(error)),
                        }
                    }
                    None => Ok(missing_task_id(input.action)),
                },
            }
        })
    }
}

impl ModalityTool {
    async fn submit(
        &self,
        tasks: &ModalityTasks,
        input: Input,
        cancel: &CancellationToken,
        cancelled: CancelledFn,
    ) -> Result<ToolResult, dim_agent_capabilities::host::HostError> {
        let (Some(category), Some(operation)) = (input.category, input.operation) else {
            return Ok(ToolResult::error("submit needs category and operation"));
        };
        let mut files = Vec::with_capacity(input.files.len());
        for file in &input.files {
            match self.input_file(file, cancel).await {
                Ok(input) => files.push(input),
                Err(message) => return Ok(ToolResult::error(message)),
            }
        }
        let request = TaskSubmit {
            category,
            operation,
            params: input.params.unwrap_or_else(|| json!({})),
            files: Vec::new(),
            model: input.model,
            node: input.node,
            client_task_id: input.client_task_id,
        };
        let caller = Caller::Session(self.scope.session_id().clone());
        match submit_as(tasks, caller.clone(), request, files, cancelled).await {
            Ok(reply) => self.describe(tasks, &caller, reply).await,
            Err(error) => Ok(task_error(error)),
        }
    }

    async fn caller(
        &self,
        tasks: &ModalityTasks,
        task_id: &str,
        mode: GrantMode,
        cancel: &CancellationToken,
    ) -> Caller {
        let granted = async {
            let Some(directory) = task_directory(tasks, task_id).await else {
                return false;
            };
            let Some(facts) = self.ctx.get_at(&self.facts) else {
                return false;
            };
            let (access, mode) = match mode {
                GrantMode::Read => (FileAccess::ReadOnly, GrantMode::Read),
                GrantMode::Write => (FileAccess::WorkspaceReadWrite, GrantMode::Write),
            };
            facts
                .0
                .facts(
                    &self.scope.session_id(),
                    access,
                    &directory,
                    mode,
                    cancel.clone(),
                )
                .await
                .is_ok_and(|facts| facts.grant)
        }
        .await;
        if granted {
            return Caller::Granted;
        }
        Caller::Session(self.scope.session_id().clone())
    }

    async fn input_file(
        &self,
        file: &FileInput,
        cancel: &CancellationToken,
    ) -> Result<AdmittedInput, String> {
        let cwd = PathBuf::from(
            &self
                .scope
                .describe()
                .map_err(|error| format!("This Session is closing: {error}"))?
                .config
                .cwd,
        );
        let path = Path::new(&file.path);
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            cwd.join(path)
        };
        let path = tokio::fs::canonicalize(&path)
            .await
            .map_err(|error| format!("{} cannot be read: {error}", file.path))?;
        let before = tokio::fs::metadata(&path)
            .await
            .map_err(|error| format!("{} cannot be read: {error}", file.path))?;
        let Some(facts) = self.ctx.get_at(&self.facts) else {
            return Err(
                "This Session has no file-access facts, so a local input cannot be authorized; submit without files or use the Modality CLI"
                    .into(),
            );
        };
        let facts = facts
            .0
            .facts(
                &self.scope.session_id(),
                FileAccess::ReadOnly,
                &path,
                GrantMode::Read,
                cancel.clone(),
            )
            .await
            .map_err(|error| format!("File access could not be read: {error}"))?;
        refuse_outside(&path, &file.path, &facts)?;
        admit_authorized(path, file, before).await
    }

    async fn describe(
        &self,
        tasks: &ModalityTasks,
        caller: &Caller,
        reply: crate::TaskReply,
    ) -> Result<ToolResult, dim_agent_capabilities::host::HostError> {
        let record = reply.task;
        let mut out = String::new();
        let _ = writeln!(out, "task_id: {}", record.task_id);
        let _ = writeln!(out, "state: {}", state_name(record.state));
        let _ = writeln!(out, "operation: {}.{}", record.category, record.operation);
        match &record.executor {
            crate::task::Executor::Provider { provider, .. } => {
                let _ = writeln!(
                    out,
                    "model: {}/{} (provider)",
                    provider.provider_id, provider.model_id
                );
            }
            crate::task::Executor::Host { target, .. } => {
                let _ = writeln!(
                    out,
                    "model: {}/{} (host)",
                    target.provider_id, target.model_id
                );
            }
        }
        if let Some(client_task_id) = &record.client_task_id {
            let _ = writeln!(out, "client_task_id: {client_task_id}");
        }
        if let Some(handle) = &record.remote_handle {
            let _ = writeln!(out, "remote_handle: {handle}");
        }
        if let Some(cancel) = &record.remote_cancel {
            let _ = writeln!(out, "remote_cancel: {cancel}");
        }
        if let Some(error) = &record.error {
            let _ = writeln!(out, "error: {}: {}", error.code, error.message);
        }
        let mut text_file = None;
        let mut files = Vec::new();
        if let Some(result) = &record.result {
            for file in &result.files {
                let path = match export_as(
                    tasks,
                    caller.clone(),
                    TaskExport {
                        task_id: record.task_id.clone(),
                        name: file.name.clone(),
                    },
                )
                .await
                {
                    Ok(source) => source.path,
                    Err(error) => format!("(path unavailable: {})", error.code()),
                };
                if file.media_type.starts_with("text/") {
                    text_file.get_or_insert(path.clone());
                }
                files.push(json!({
                    "name": file.name,
                    "mediaType": file.media_type,
                    "bytes": file.bytes,
                }));
                let _ = writeln!(
                    out,
                    "file: {} {} {} bytes {path}",
                    file.name, file.media_type, file.bytes
                );
            }
            if let Some(text) = result_text(result.data.as_ref()) {
                let _ = writeln!(out, "text:");
                let mut cut = text.len().min(MAX_REPLY_TEXT_BYTES);
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                out.push_str(&text[..cut]);
                if cut < text.len() {
                    match &text_file {
                        Some(path) => {
                            let _ = write!(
                                out,
                                "\n[truncated at {MAX_REPLY_TEXT_BYTES} bytes; the full text is in {path}]"
                            );
                        }
                        None => {
                            let _ = write!(out, "\n[truncated at {MAX_REPLY_TEXT_BYTES} bytes]");
                        }
                    }
                }
                out.push('\n');
            }
        }
        let mut tool_result = ToolResult::text(out);
        tool_result.structured_content = json!({
            "taskId": record.task_id,
            "state": state_name(record.state),
            "files": files,
        })
        .as_object()
        .cloned();
        Ok(tool_result)
    }
}

async fn admit_authorized(
    path: PathBuf,
    file: &FileInput,
    before: std::fs::Metadata,
) -> Result<AdmittedInput, String> {
    #[cfg(not(unix))]
    {
        let _ = (path, before);
        return Err(format!(
            "invalid_input: {} cannot be submitted as a Session file input on this platform: it cannot verify that the opened file is the one the Session authorized; submit without files or use the Modality CLI",
            file.path
        ));
    }
    #[cfg(unix)]
    {
        let opened = {
            let path = path.clone();
            tokio::task::spawn_blocking(move || open_verified(&path))
                .await
                .map_err(|error| format!("{} cannot be read: {error}", file.path))?
                .map_err(|error| format!("{} cannot be read: {error}", file.path))?
        };
        let unchanged = same_file(&opened, &before)
            .map_err(|error| format!("{} cannot be read: {error}", file.path))?;
        if !unchanged {
            return Err(format!(
                "{} changed while it was being authorized; submit again",
                file.path
            ));
        }
        Ok(AdmittedInput {
            name: file.name.clone(),
            media_type: file.media_type.clone(),
            file: opened,
        })
    }
}

fn missing_task_id(action: Action) -> ToolResult {
    ToolResult::error(format!(
        "invalid_input: {} needs taskId",
        action_name(action)
    ))
}

fn action_name(action: Action) -> &'static str {
    match action {
        Action::Capabilities => "capabilities",
        Action::Submit => "submit",
        Action::Status => "status",
        Action::Wait => "wait",
        Action::Cancel => "cancel",
    }
}

fn state_name(state: TaskState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn result_text(data: Option<&Value>) -> Option<String> {
    let data = data?;
    if let Some(text) = data.get("text").and_then(Value::as_str) {
        return Some(text.to_owned());
    }
    let pages = data.get("pages")?.as_array()?;
    let mut text = String::new();
    for page in pages {
        let number = page.get("page").and_then(Value::as_u64).unwrap_or(0);
        let Some(body) = page.get("text").and_then(Value::as_str) else {
            continue;
        };
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        let _ = write!(text, "page {number}:\n{body}");
    }
    (!text.is_empty()).then_some(text)
}

fn refuse_outside(path: &Path, given: &str, facts: &FileFacts) -> Result<(), String> {
    if facts.workspace || facts.system || facts.owned || facts.grant {
        return Ok(());
    }
    let discovery = facts
        .discovery_error
        .as_ref()
        .map(|error| format!(" (worktree discovery: {error})"))
        .unwrap_or_default();
    Err(format!(
        "{given} is outside the Session's file access: {} is not in the workspace, a system root, a Session-owned file or a grant{discovery}",
        path.display()
    ))
}

fn task_error(error: ModalityTasksError) -> ToolResult {
    ToolResult::error(format!("{}: {error}", error.code()))
}

fn cancelled_when(token: &CancellationToken) -> CancelledFn {
    let token = token.clone();
    Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

pub struct ModalityApprovalPlugin {
    permission: Key<Permission>,
}
impl ModalityApprovalPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            permission: names.key()?,
        })
    }
}
impl DynPlugin for ModalityApprovalPlugin {
    fn name(&self) -> &str {
        "ModalityApproval"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.permission.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            ctx.require_at(&self.permission)?
                .advise(ctx, TOOL.into(), modality_advice)?;
            Ok(Effect::Done)
        })
    }
}

fn modality_advice(request: AdviceRequest) -> BoxFuture<'static, rutis::Result<AdviceReply>> {
    Box::pin(async move {
        if request.call.name != TOOL
            || request.risk.as_deref() != Some("network")
            || !matches!(request.decision, Decision::Ask { .. })
        {
            return Ok(AdviceReply::None);
        }
        Ok(AdviceReply::Ask {
            reason: format!(
                "Tool `{TOOL}` requires approval for network access; the provider bills each generation, and a submitted video job cannot be cancelled by the provider"
            ),
        })
    })
}

#[cfg(all(test, not(unix)))]
mod platform_tests {
    use super::{FileInput, admit_authorized};

    #[tokio::test]
    async fn an_authorized_session_file_input_is_refused_on_a_platform_without_the_handle_check() {
        let directory = std::env::temp_dir().join(format!("dm-input-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("in.png");
        std::fs::write(&path, b"png").unwrap();
        let file = FileInput {
            name: "in.png".into(),
            media_type: "image/png".into(),
            path: path.to_string_lossy().into_owned(),
        };
        let before = std::fs::metadata(&path).unwrap();
        let refusal = admit_authorized(path, &file, before)
            .await
            .err()
            .expect("the platform cannot admit a Session file input");
        assert!(
            refusal.starts_with("invalid_input: "),
            "the owner's existing code: {refusal}"
        );
        assert!(
            refusal
                .contains("cannot verify that the opened file is the one the Session authorized"),
            "{refusal}"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
