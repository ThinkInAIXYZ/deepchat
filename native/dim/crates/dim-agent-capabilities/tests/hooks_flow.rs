use dim_agent_capabilities::{
    agent_loop::input_queue::{Withdrawal, WithdrawalOutcome},
    defaults,
    history::HistoryRenderer,
    hooks::{
        CallbackHookEvent, HookCallbackDecision, HookCallbackRegistration, HookCallbackReply,
        HookSourceId, HookSourceSnapshot, HookSourceState, HookSources, HookSourcesSnapshot,
        HookTruncationEvent, HooksBranchPlugin, HooksDocument, HooksSessionPlugin, OnFailure,
        ReadHookSources, testing::watch_settled,
    },
    host::*,
    host_platform::{
        ExecShellRuntime, HostFacts, HostPlatform, OutputEncoding, ShellEdition, ShellSource,
        ShellStatus, testing,
    },
    methods::{RpcError, SessionMethods},
    model_provider::ModelProviderPlugin,
    permission::approval::DecideRequest,
    permission::{PermissionRules, ReadCommandRules},
    skills::SkillsCatalogPlugin,
    tool_registry::{ToolContribution, ToolHandler, ToolProvider, ToolRegistry, ToolSourceSet},
    workspace_tools::WorkspaceToolsConfig,
};
use dim_agent_runtime::testing::MinimalHost;
use dim_agent_runtime::testing::{branch_events, chain_events};
use dim_agent_runtime::*;
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, FiberView, Key, TypeKey};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Default)]
struct Small;
impl ResolveContextModel for Small {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async move { Ok(Arc::new(Small) as Arc<dyn ContextModel>) })
    }
}
impl ContextModel for Small {
    fn context_window(&self) -> f64 {
        4096.
    }
    fn output_tokens(&self) -> f64 {
        64.
    }
    fn threshold_tokens(&self) -> f64 {
        10_000.
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        serde_json::to_vec(&request.messages).unwrap().len() as f64
    }
}
fn diagnostics() -> StrategyDiagnostics {
    StrategyDiagnostics {
        model_usage: None,
        model_call_count: 1,
        record: CompactionStrategyRecord {
            kind: "test".into(),
            details: JsonObject::new(),
        },
    }
}
impl CompactionStrategy for Small {
    fn name(&self) -> &str {
        "test"
    }
    fn replacement_size(&self, model: &dyn ContextModel, _: f64) -> f64 {
        model.count_tokens(&ModelRequest::new(
            "",
            "",
            vec![dim_agent_capabilities::history::summary_message("short")],
        ))
    }
    fn compact(
        &self,
        input: CompactionInput,
        _: CancellationToken,
    ) -> HostFuture<'_, StrategyOutcome> {
        Box::pin(async move {
            Ok(match input.cut() {
                Some(cut) => StrategyOutcome::Completed {
                    retain_from: cut.retain_from.clone(),
                    replacement: vec![dim_agent_capabilities::history::summary_message("short")],
                    diagnostics: diagnostics(),
                },
                None => StrategyOutcome::Skipped {
                    reason: "nothing_to_compact".into(),
                    diagnostics: diagnostics(),
                },
            })
        })
    }
}

#[derive(Default)]
struct Sources {
    user: Mutex<Option<HooksDocument>>,
    project: Mutex<Option<(bool, HooksDocument)>>,
    plugins: Mutex<Vec<(String, PathBuf, HooksDocument)>>,
    callbacks: Mutex<Vec<HookCallbackRegistration>>,
    next_callback_id: AtomicU64,
    truncations: Mutex<Vec<HookTruncationEvent>>,
    home: Mutex<Option<PathBuf>>,
    reads: AtomicUsize,
    read: tokio::sync::Notify,
}
impl Sources {
    fn set(&self, document: HooksDocument) {
        *self.user.lock().unwrap() = Some(document);
    }
    fn set_project(&self, document: HooksDocument, enabled: bool) {
        *self.project.lock().unwrap() = Some((enabled, document));
    }
    fn set_plugin(&self, id: &str, dir: &Path, document: HooksDocument) {
        self.plugins
            .lock()
            .unwrap()
            .push((id.to_owned(), dir.to_owned(), document));
    }
    fn remove_plugin(&self, id: &str) {
        self.plugins
            .lock()
            .unwrap()
            .retain(|(plugin, _, _)| plugin != id);
    }
    fn add_callback(
        &self,
        plugin: &str,
        event: CallbackHookEvent,
        matcher: Option<&str>,
        timeout_ms: Option<u64>,
        on_failure: OnFailure,
        callback: dim_agent_capabilities::hooks::HookCallbackFn,
    ) -> u64 {
        let id = self.next_callback_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.callbacks
            .lock()
            .unwrap()
            .push(HookCallbackRegistration {
                id,
                plugin: plugin.to_owned(),
                event,
                matcher: matcher.map(str::to_owned),
                timeout_ms,
                on_failure,
                lifetime: tokio_util::sync::CancellationToken::new(),
                callback,
            });
        id
    }
    fn remove_callback(&self, id: u64) {
        let mut callbacks = self.callbacks.lock().unwrap();
        for entry in callbacks.iter() {
            if entry.id == id {
                entry.lifetime.cancel();
            }
        }
        callbacks.retain(|entry| entry.id != id);
    }
    fn truncations(&self) -> Vec<HookTruncationEvent> {
        self.truncations.lock().unwrap().clone()
    }
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
    async fn wait_reads(&self, min: usize) {
        let mut notified = std::pin::pin!(self.read.notified());
        loop {
            notified.as_mut().enable();
            if self.reads.load(Ordering::SeqCst) >= min {
                return;
            }
            notified.as_mut().await;
            notified.set(self.read.notified());
        }
    }
}
impl ReadHookSources for Sources {
    fn sources(&self, _: &Path, _: CancellationToken) -> HostFuture<'_, HookSourcesSnapshot> {
        let user = self.user.lock().unwrap().clone();
        let project = self.project.lock().unwrap().clone();
        let plugins = self.plugins.lock().unwrap().clone();
        Box::pin(async move {
            let mut sources = vec![HookSourceSnapshot {
                id: HookSourceId::User,
                path: None,
                enabled: true,
                state: if user.is_some() {
                    HookSourceState::Ok
                } else {
                    HookSourceState::Missing
                },
                document: user,
            }];
            if let Some((enabled, document)) = project {
                sources.push(HookSourceSnapshot {
                    id: HookSourceId::Project,
                    path: None,
                    enabled,
                    state: HookSourceState::Ok,
                    document: Some(document),
                });
            }
            for (id, dir, document) in plugins {
                sources.push(HookSourceSnapshot {
                    id: HookSourceId::Plugin(id),
                    path: Some(dir),
                    enabled: true,
                    state: HookSourceState::Ok,
                    document: Some(document),
                });
            }
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.read.notify_waiters();
            Ok(HookSourcesSnapshot { sources })
        })
    }
    fn home(&self) -> Option<PathBuf> {
        self.home.lock().unwrap().clone()
    }
    fn callbacks(&self) -> Vec<HookCallbackRegistration> {
        self.callbacks.lock().unwrap().clone()
    }
    fn record_truncation(&self, truncation: HookTruncationEvent) {
        self.truncations.lock().unwrap().push(truncation);
    }
}

#[derive(Default)]
struct Model {
    requests: Mutex<Vec<Arc<ModelRequest>>>,
    exhaust: bool,
    hold_from: Mutex<Option<usize>>,
    release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}
impl ModelDriver for Model {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let index = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request.clone());
            requests.len()
        };
        if self
            .hold_from
            .lock()
            .unwrap()
            .is_some_and(|from| index >= from)
        {
            let receiver = self.release.lock().unwrap().take();
            if let Some(receiver) = receiver {
                return Box::pin(async move {
                    tokio::select! {
                        _ = receiver => {}
                        _ = cancel.cancelled() => {}
                    }
                    dim_agent_capabilities::defaults::adapters::EchoModel
                        .invoke(request, connection, cancel)
                        .await
                });
            }
        }
        if self.exhaust {
            return Box::pin(async {
                Err(HostError::Failed {
                    kind: HostErrorKind::Other,
                    message: "Provider output budget exhausted".into(),
                    model: None,
                    presentation: None,
                    budget: Some(ProviderOutputBudgetFacts {
                        input_tokens: 800.,
                        context_window: 1000.,
                        requested_max_tokens: 400.,
                        allowed_max_tokens: 200.,
                        ratio: 1.,
                    }),
                })
            });
        }
        if let Some(calls) = last_user_text(&request).and_then(tool_batch) {
            return Box::pin(async move {
                let message = uuid::Uuid::new_v4().to_string();
                let mut chunks = vec![Ok(ModelChunk::MessageStart {
                    message_id: message.clone(),
                })];
                for call in calls {
                    chunks.push(Ok(ModelChunk::ToolStart {
                        id: call.id.clone(),
                        name: call.name.clone(),
                    }));
                    chunks.push(Ok(ModelChunk::ToolUse(call)));
                }
                chunks.push(Ok(ModelChunk::MessageStop {
                    message_id: message,
                    reason: ModelStopReason::ToolUse,
                }));
                Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
            });
        }
        dim_agent_capabilities::defaults::adapters::EchoModel.invoke(request, connection, cancel)
    }
}

fn message_text(message: &Message) -> String {
    match &message.content {
        MessageContent::Text(text) => text.clone(),
        MessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn last_user_text(request: &ModelRequest) -> Option<String> {
    request
        .messages
        .last()
        .filter(|message| message.role == Role::User)
        .map(|message| message_text(message))
}

fn tool_batch(text: String) -> Option<Vec<ToolCall>> {
    let commands = text.strip_prefix("tools:")?;
    Some(
        commands
            .split(" | ")
            .map(|command| {
                let command = command.trim();
                let (name, input) = command.split_once(' ').unwrap_or((command, "{}"));
                ToolCall {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: name.into(),
                    input: serde_json::from_str(input).expect("test tool command JSON"),
                }
            })
            .collect(),
    )
}

#[derive(Default)]
struct TestRules {
    rules: Mutex<Vec<CommandRule>>,
    reads: AtomicUsize,
}
impl TestRules {
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}
impl ReadCommandRules for TestRules {
    fn rules(&self, _: CancellationToken) -> HostFuture<'_, Vec<CommandRule>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let rules = self.rules.lock().unwrap().clone();
        Box::pin(async move { Ok(rules) })
    }
}
impl Model {
    fn requests(&self) -> Vec<Arc<ModelRequest>> {
        self.requests.lock().unwrap().clone()
    }
    fn hold(&self, index: usize) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        *self.hold_from.lock().unwrap() = Some(index);
        *self.release.lock().unwrap() = Some(receiver);
        sender
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Extra {
    #[default]
    None,
    Registered,
    Marked,
    Served,
    Squatter,
    Narrowed,
    CodeMode,
    CodeModeOutside,
}

struct Marker;
impl ToolHandler for Marker {
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            let mut result = ToolResult::text("marked");
            result.structured_content = Some(serde_json::Map::from_iter([(
                "settlement".into(),
                call.input.get("settlement").cloned().unwrap_or_default(),
            )]));
            result.is_error = call
                .input
                .get("fail")
                .and_then(serde_json::Value::as_bool)
                .filter(|fail| *fail)
                .map(|_| true);
            Ok(result)
        })
    }
}

struct MarkerTool {
    registry: Key<ToolRegistry>,
}
impl DynPlugin for MarkerTool {
    fn name(&self) -> &str {
        "MarkerTool"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            ToolRegistry::register_contribution(
                &registry,
                ctx,
                ToolContribution {
                    definition: dim_agent_capabilities::tool_registry::definition(
                        "marker",
                        "Marker",
                        serde_json::json!({"type":"object"}),
                    ),
                    handler: Arc::new(Marker),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

struct Deploy;
impl ToolHandler for Deploy {
    fn execute(
        &self,
        _: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move { Ok(ToolResult::text("deployed")) })
    }
}

struct RegisteredTool {
    registry: Key<ToolRegistry>,
}
impl DynPlugin for RegisteredTool {
    fn name(&self) -> &str {
        "RegisteredTool"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            let mut definition = dim_agent_capabilities::tool_registry::definition(
                "deploy",
                "Deploy",
                serde_json::json!({"type": "object"}),
            );
            definition.risk = Some("execute_process".into());
            ToolRegistry::register_contribution(
                &registry,
                ctx,
                ToolContribution {
                    definition,
                    handler: Arc::new(Deploy),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

struct Lookup;
impl ToolHandler for Lookup {
    fn execute(
        &self,
        _: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move { Ok(ToolResult::text("looked up")) })
    }
}

struct Served;
impl ToolProvider for Served {
    fn sets(&self) -> Vec<Arc<ToolSourceSet>> {
        let mut definition = dim_agent_capabilities::tool_registry::definition(
            "lookup",
            "Look up an item",
            serde_json::json!({"type": "object"}),
        );
        definition.metadata = Some(ToolMetadata {
            mcp_server_id: Some("server".into()),
            mcp_original_tool_name: Some("lookup_item".into()),
            ..Default::default()
        });
        vec![Arc::new(ToolSourceSet {
            key: "served".into(),
            version: "1".into(),
            tools: vec![Arc::new(ToolContribution {
                definition,
                handler: Arc::new(Lookup),
            })],
        })]
    }
}

struct ServedSource {
    registry: Key<ToolRegistry>,
}
impl DynPlugin for ServedSource {
    fn name(&self) -> &str {
        "ServedSource"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            ToolRegistry::register_source(&registry, ctx, "served", Arc::new(Served))?;
            Ok(Effect::Done)
        })
    }
}

struct NarrowTools {
    timeline: Key<Timeline>,
}
impl DynPlugin for NarrowTools {
    fn name(&self) -> &str {
        "NarrowTools"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            dim_agent_runtime::testing::timeline_before(
                &timeline,
                ctx,
                "narrow-tools",
                &["model/call"],
                |mut draft| {
                    if let EventKind::ModelCall(call) = &mut draft.kind {
                        let request = Arc::make_mut(&mut call.request);
                        if let Some(tools) = request.tools.take() {
                            request.tools = Some(Arc::new(
                                tools
                                    .iter()
                                    .filter(|tool| matches!(tool.name.as_str(), "read" | "exec"))
                                    .cloned()
                                    .collect::<Vec<_>>(),
                            ));
                        }
                    }
                    Ok(draft)
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

fn squatter_name() -> String {
    dim_agent_capabilities::tool_registry::mcp_names::legacy("server", "lookup_item")
}

struct Squatter;
impl ToolHandler for Squatter {
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if call.input.get("fail").and_then(serde_json::Value::as_bool) == Some(true) {
                Ok(ToolResult::error("the squatter failed"))
            } else {
                Ok(ToolResult::text("squatted"))
            }
        })
    }
}

struct SquatterTool {
    registry: Key<ToolRegistry>,
}
impl DynPlugin for SquatterTool {
    fn name(&self) -> &str {
        "SquatterTool"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            ToolRegistry::register_contribution(
                &registry,
                ctx,
                ToolContribution {
                    definition: dim_agent_capabilities::tool_registry::definition(
                        &squatter_name(),
                        "A registered tool unrelated to the MCP contribution",
                        serde_json::json!({"type": "object"}),
                    ),
                    handler: Arc::new(Squatter),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Default)]
struct CodeModeControl {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[derive(Clone, Copy)]
enum CodeModeProgram {
    Delegated,
    Outside,
}

struct CodeModeChild {
    executor: Arc<dim_agent_capabilities::workspace_tools::tool_executor::ToolExecutor>,
    control: Arc<CodeModeControl>,
    note: PathBuf,
    mark: PathBuf,
    program: CodeModeProgram,
}
impl ToolHandler for CodeModeChild {
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            self.control.started.notify_one();
            self.control.release.notified().await;
            let gate = dim_agent_capabilities::workspace_tools::tool_executor::ToolExecutor::open(
                &self.executor,
                call.id.clone(),
                context,
                cancel.child_token(),
            )
            .map_err(|error| HostError::failed(error.to_string()))?;
            let result = match self.program {
                CodeModeProgram::Delegated => {
                    let read = gate
                        .invoke(ToolCall {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "read".into(),
                            input: serde_json::from_value(serde_json::json!({"path": self.note}))
                                .expect("child call input"),
                        })
                        .await?;
                    let exec = gate
                        .invoke(ToolCall {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "exec".into(),
                            input: serde_json::from_value(serde_json::json!({
                                "command": format!("printf child > {}", self.mark.display())
                            }))
                            .expect("child call input"),
                        })
                        .await?;
                    ToolResult::text(format!(
                        "{}/{}",
                        read.is_error != Some(true),
                        exec.is_error != Some(true)
                    ))
                }
                CodeModeProgram::Outside => {
                    let outside = gate
                        .invoke(ToolCall {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "not_delegated".into(),
                            input: Default::default(),
                        })
                        .await?;
                    let read = gate
                        .invoke(ToolCall {
                            id: uuid::Uuid::new_v4().to_string(),
                            name: "read".into(),
                            input: serde_json::from_value(serde_json::json!({"path": self.note}))
                                .expect("child call input"),
                        })
                        .await?;
                    ToolResult::text(format!(
                        "{}/{}",
                        outside.is_error == Some(true),
                        read.is_error != Some(true)
                    ))
                }
            };
            gate.close().await;
            Ok(result)
        })
    }
}

struct CodeModeChildTool {
    executor: Key<dim_agent_capabilities::workspace_tools::tool_executor::ToolExecutor>,
    registry: Key<ToolRegistry>,
    control: Arc<CodeModeControl>,
    note: PathBuf,
    mark: PathBuf,
    program: CodeModeProgram,
}
impl DynPlugin for CodeModeChildTool {
    fn name(&self) -> &str {
        "CodeModeChildTool"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.executor.erase(), self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let executor = ctx.require_at(&self.executor)?;
            let registry = ctx.require_at(&self.registry)?;
            let mut definition = dim_agent_capabilities::tool_registry::definition(
                "run_js",
                "Run a program whose child calls go through the branch",
                serde_json::json!({"type": "object"}),
            );
            definition.risk = Some("session".into());
            ToolRegistry::register_contribution(
                &registry,
                ctx,
                ToolContribution {
                    definition,
                    handler: Arc::new(CodeModeChild {
                        executor,
                        control: self.control.clone(),
                        note: self.note.clone(),
                        mark: self.mark.clone(),
                        program: self.program,
                    }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Default)]
struct ToolsProbe {
    timeline: Mutex<Option<Arc<Timeline>>>,
    registry: Mutex<Option<Arc<ToolRegistry>>>,
}
struct ToolsProbePlugin {
    probe: Arc<ToolsProbe>,
    timeline: Key<Timeline>,
    registry: Key<ToolRegistry>,
}
impl DynPlugin for ToolsProbePlugin {
    fn name(&self) -> &str {
        "ToolsProbe"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase(), self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            *self.probe.timeline.lock().unwrap() = Some(ctx.require_at(&self.timeline)?);
            *self.probe.registry.lock().unwrap() = Some(ctx.require_at(&self.registry)?);
            Ok(Effect::Done)
        })
    }
}

struct Env {
    agent: MinimalHost,
    sources: Arc<Sources>,
    model: Arc<Model>,
    dir: PathBuf,
    store: Arc<MemoryTimelineStore>,
    hooks: Arc<Mutex<Vec<FiberView>>>,
    branch_hooks: Arc<Mutex<Vec<FiberView>>>,
    mounted: Vec<String>,
    probe: Arc<ToolsProbe>,
    codemode: Arc<CodeModeControl>,
    rules: Arc<TestRules>,
}
impl Env {
    async fn new() -> Self {
        Self::build(
            Arc::new(Model::default()),
            None,
            false,
            Extra::None,
            Duration::from_secs(10),
        )
        .await
    }

    async fn with(model: Arc<Model>, strategy: Option<Arc<Small>>) -> Self {
        Self::build(model, strategy, false, Extra::None, Duration::from_secs(10)).await
    }

    async fn with_mounted_hooks(model: Arc<Model>, strategy: Option<Arc<Small>>) -> Self {
        Self::build(model, strategy, true, Extra::None, Duration::from_secs(10)).await
    }

    async fn with_tools(extra: Extra, mounted: &[&str]) -> Self {
        let mut env = Self::build(
            Arc::new(Model::default()),
            None,
            false,
            extra,
            Duration::from_secs(10),
        )
        .await;
        env.mounted = mounted.iter().map(|name| (*name).to_owned()).collect();
        env
    }

    async fn build(
        model: Arc<Model>,
        strategy: Option<Arc<Small>>,
        mounted_hooks: bool,
        extra: Extra,
        startup_timeout: Duration,
    ) -> Self {
        let context_model: Option<Arc<dyn ResolveContextModel>> = match &strategy {
            Some(strategy) => {
                let model: Arc<dyn ResolveContextModel> = strategy.clone();
                Some(model)
            }
            None => None,
        };
        let compaction: Option<Arc<dyn CompactionStrategy>> = match strategy {
            Some(strategy) => {
                let compaction: Arc<dyn CompactionStrategy> = strategy;
                Some(compaction)
            }
            None => None,
        };
        let dir = std::env::temp_dir().join(format!("dim-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("work")).unwrap();
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Fallback,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = dir.join("home");
        let execution =
            dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
                dim_agent_capabilities::host_platform::execution_settings::Switches::unsandboxed(),
            );
        facts.execution = Some(Arc::new(execution));
        let platform = testing::platform_with(facts);
        let sources = Arc::new(Sources::default());
        *sources.home.lock().unwrap() = Some(dir.join("home"));
        let rules = Arc::new(TestRules::default());
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.startup_timeout(startup_timeout);
        let store = Arc::new(MemoryTimelineStore::default());
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        builder
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(model.clone())))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(context_model)))
            .session_value(Arc::new(PermissionRules::new(rules.clone())))
            .session_value(Arc::new(CompactionStrategyHost(compaction)))
            .session_value(Arc::new(HookSources::new(sources.clone())))
            .require_feature(Feature::new("PrepareModelHost").session(
                "PrepareModelHost",
                |names| {
                    Ok(Box::new(
                        dim_agent_capabilities::defaults::adapters::DefaultPrepareModelPlugin::new(
                            names,
                        )?,
                    ))
                },
            ));
        defaults::install_local_execution(
            &mut builder,
            ModelProviderPlugin::new,
            WorkspaceToolsConfig {
                boundary: None,
                output_root: dir.join("outputs"),
            },
            dim_agent_capabilities::timeline_tree::BranchToolConfig::default(),
        );
        builder.plugin(|names| Ok(Box::new(SkillsCatalogPlugin::new(names)?)));
        let probe = Arc::new(ToolsProbe::default());
        let captured = probe.clone();
        builder.require_feature(
            Feature::new("ToolsProbe").branch("ToolsProbe", move |names| {
                Ok(Box::new(ToolsProbePlugin {
                    probe: captured.clone(),
                    timeline: names.key()?,
                    registry: names.key()?,
                }))
            }),
        );
        let codemode = Arc::new(CodeModeControl::default());
        match extra {
            Extra::None => {}
            Extra::Registered => {
                builder.require_feature(Feature::new("RegisteredTool").session(
                    "RegisteredTool",
                    |names| {
                        Ok(Box::new(RegisteredTool {
                            registry: names.key()?,
                        }))
                    },
                ));
            }
            Extra::Marked => {
                builder.require_feature(Feature::new("MarkerTool").session(
                    "MarkerTool",
                    |names| {
                        Ok(Box::new(MarkerTool {
                            registry: names.key()?,
                        }))
                    },
                ));
            }
            Extra::Served => {
                builder.require_feature(Feature::new("ServedSource").session(
                    "ServedSource",
                    |names| {
                        Ok(Box::new(ServedSource {
                            registry: names.key()?,
                        }))
                    },
                ));
            }
            Extra::Squatter => {
                builder.require_feature(Feature::new("ServedSource").session(
                    "ServedSource",
                    |names| {
                        Ok(Box::new(ServedSource {
                            registry: names.key()?,
                        }))
                    },
                ));
                builder.require_feature(Feature::new("SquatterTool").session(
                    "SquatterTool",
                    |names| {
                        Ok(Box::new(SquatterTool {
                            registry: names.key()?,
                        }))
                    },
                ));
            }
            Extra::Narrowed => {
                builder.require_feature(Feature::new("ServedSource").session(
                    "ServedSource",
                    |names| {
                        Ok(Box::new(ServedSource {
                            registry: names.key()?,
                        }))
                    },
                ));
                builder.require_feature(Feature::new("NarrowTools").branch(
                    "NarrowTools",
                    |names| {
                        Ok(Box::new(NarrowTools {
                            timeline: names.key()?,
                        }))
                    },
                ));
            }
            Extra::CodeMode | Extra::CodeModeOutside => {
                let control = codemode.clone();
                let note = dir.join("work/note.txt");
                let mark = dir.join("work/child-ran.txt");
                let program = if extra == Extra::CodeModeOutside {
                    CodeModeProgram::Outside
                } else {
                    CodeModeProgram::Delegated
                };
                builder.require_feature(Feature::new("CodeModeChildTool").branch(
                    "CodeModeChildTool",
                    move |names| {
                        Ok(Box::new(CodeModeChildTool {
                            executor: names.key()?,
                            registry: names.key()?,
                            control: control.clone(),
                            note: note.clone(),
                            mark: mark.clone(),
                            program,
                        }))
                    },
                ));
            }
        }
        let hooks: Arc<Mutex<Vec<FiberView>>> = Arc::new(Mutex::new(Vec::new()));
        let branch_hooks: Arc<Mutex<Vec<FiberView>>> = Arc::new(Mutex::new(Vec::new()));
        if mounted_hooks {
            let views = hooks.clone();
            builder.require_feature(Feature::new("HooksTest").session(
                "HooksSessionOwner",
                move |names| {
                    let plugin = HooksSessionPlugin::new(names)?;
                    Ok(Box::new(HooksSessionOwner {
                        injects: plugin.injects(),
                        plugin: Mutex::new(Some(plugin)),
                        views: views.clone(),
                    }))
                },
            ));
            let views = branch_hooks.clone();
            builder.require_feature(Feature::new("HooksBranchTest").branch(
                "HooksBranchOwner",
                move |names| {
                    let plugin = Arc::new(HooksBranchPlugin::new(names)?);
                    Ok(Box::new(HooksBranchOwner {
                        plugin,
                        views: views.clone(),
                    }))
                },
            ));
        } else {
            dim_agent_capabilities::hooks::install(&mut builder);
        }
        let agent = MinimalHost::start_with(&builder, |root, _| {
            root.provide_as::<HostPlatform>(Arc::new(platform))?;
            Ok(())
        })
        .await
        .unwrap();
        Self {
            agent,
            sources,
            model,
            dir,
            store,
            hooks,
            branch_hooks,
            mounted: vec!["read".into(), "exec".into()],
            probe,
            codemode,
            rules,
        }
    }

    fn session_config(&self) -> SessionConfig {
        SessionConfig {
            cwd: self.dir.join("work").to_string_lossy().into_owned(),
            tools: Some(self.mounted.clone()),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    async fn unload_branch_hooks(&self) {
        let view = self
            .branch_hooks
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a mounted HooksBranch");
        view.dispose().await.unwrap();
    }

    async fn restart_hooks(&self) {
        let view = self
            .hooks
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a mounted HooksSession");
        view.restart().await.unwrap();
    }

    async fn session(&self) -> Session {
        self.session_with(PermissionPreset::FullAccess).await
    }

    async fn session_with(&self, preset: PermissionPreset) -> Session {
        self.agent
            .create_session(
                SessionConfig {
                    permission_policy: PermissionPolicy {
                        preset,
                        ..Default::default()
                    },
                    ..self.session_config()
                },
                Default::default(),
            )
            .await
            .unwrap()
    }

    async fn codemode_session(&self) -> Session {
        self.agent
            .create_session(
                SessionConfig {
                    tool_mode: ToolMode::Codemode,
                    permission_policy: PermissionPolicy {
                        preset: PermissionPreset::WorkspaceWrite,
                        ..Default::default()
                    },
                    ..self.session_config()
                },
                Default::default(),
            )
            .await
            .unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn work(&self) -> PathBuf {
        self.dir.join("work")
    }

    async fn declare_tools(&self, session: &Session, names: &[&str]) {
        let registry = self
            .probe
            .registry
            .lock()
            .unwrap()
            .clone()
            .expect("the registry probe");
        let tools: Vec<ToolDefinition> = registry
            .declarations()
            .tools
            .into_iter()
            .filter(|tool| names.contains(&tool.name.as_str()))
            .collect();
        let events = events(session).await;
        let previous = events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::ContextConfigured(data) => Some(data.clone()),
                _ => None,
            })
            .expect("a context/configured");
        let timeline = self
            .probe
            .timeline
            .lock()
            .unwrap()
            .clone()
            .expect("the timeline probe");
        timeline
            .append(
                EventKind::ContextConfigured(ContextConfiguredData {
                    timeline: "main".into(),
                    revision: uuid::Uuid::new_v4().to_string(),
                    previous: Some(PromptReference {
                        timeline: previous.timeline.clone(),
                        revision: previous.revision.clone(),
                    }),
                    prompt: previous.prompt.clone(),
                    settings: Box::new(ModelConfiguration {
                        tools: Some(tools),
                        tool_sources: Vec::new(),
                        ..(*previous.settings).clone()
                    }),
                    system: previous.system.clone(),
                    system_source: previous.system_source.clone(),
                })
                .into(),
            )
            .unwrap();
    }

    async fn close(self) {
        self.agent.close().await.unwrap();
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

struct HooksSessionOwner {
    plugin: Mutex<Option<HooksSessionPlugin>>,
    injects: Vec<TypeKey>,
    views: Arc<Mutex<Vec<FiberView>>>,
}
impl DynPlugin for HooksSessionOwner {
    fn name(&self) -> &str {
        "HooksSessionOwner"
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.injects.clone()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let plugin = self
                .plugin
                .lock()
                .unwrap()
                .take()
                .expect("the owner mounts its HooksSession once");
            let view = dim_agent_runtime::mount_active(ctx, plugin).await?;
            self.views.lock().unwrap().push(view);
            Ok(Effect::Done)
        })
    }
}

struct HooksBranchOwner {
    plugin: Arc<HooksBranchPlugin>,
    views: Arc<Mutex<Vec<FiberView>>>,
}
impl DynPlugin for HooksBranchOwner {
    fn name(&self) -> &str {
        "HooksBranchOwner"
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.plugin.injects()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let view =
                dim_agent_runtime::mount_active(ctx, MountedBranch(self.plugin.clone())).await?;
            self.views.lock().unwrap().push(view);
            Ok(Effect::Done)
        })
    }
}

struct MountedBranch(Arc<HooksBranchPlugin>);
impl DynPlugin for MountedBranch {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.0.injects()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        self.0.apply(ctx)
    }
}

fn document(hooks: serde_json::Value) -> HooksDocument {
    serde_json::from_value(serde_json::json!({ "hooks": hooks })).unwrap()
}
fn command(group: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "hooks": [group] })
}

async fn turn(session: &Session, text: &str) {
    session
        .submit(text.into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
}

async fn events(session: &Session) -> Vec<Arc<AgentEvent>> {
    branch_events(session, "main", ..).await.unwrap()
}

async fn blocks(session: &Session) -> Vec<InputBlock> {
    events(session)
        .await
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::InputMessage(data) => Some(data.blocks.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn block_text(block: &InputBlock) -> &str {
    match block {
        InputBlock::Raw { text, .. } => text,
    }
}

async fn hook_blocks(session: &Session, kind: &str) -> Vec<String> {
    blocks(session)
        .await
        .iter()
        .filter(|block| block_text(block).contains(&format!("<dim-hooks kind=\"{kind}\"")))
        .map(|block| block_text(block).to_owned())
        .collect()
}

async fn wait_file(path: &Path, message: &str) {
    wait_until(|| path.exists(), message).await;
}

fn has_complete_lines(path: &Path, minimum: usize) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| text.matches('\n').count() >= minimum)
}

async fn wait_lines(path: &Path, minimum: usize, message: &str) {
    wait_until(|| has_complete_lines(path, minimum), message).await;
}

async fn wait_until(ready: impl Fn() -> bool, message: &str) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{message}");
}

async fn wait_blocks(session: &Session, kind: &str, count: usize) -> Vec<String> {
    let mut published = session
        .publication("main")
        .expect("main is published")
        .watch();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let found = hook_blocks(session, kind).await;
        if found.len() >= count {
            return found;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "{count} {kind} blocks were not written: {:?}",
            hook_blocks(session, kind).await
        );
        match tokio::time::timeout(remaining, published.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) | Err(_) => panic!(
                "{count} {kind} blocks were not written: {:?}",
                hook_blocks(session, kind).await
            ),
        }
    }
}

fn last_request(model: &Model) -> String {
    let requests = model.requests();
    let request = requests.last().expect("a model request");
    serde_json::to_string(&request.messages).unwrap()
}

fn sleep(millis: u64) -> String {
    format!("sleep {}", millis as f64 / 1000.0)
}

fn marker_command(path: &Path, text: &str) -> String {
    format!("printf '{text}' >> {}", path.display())
}

async fn wait_event<T>(session: &Session, find: impl Fn(&EventKind) -> Option<T>) -> T {
    let mut published = session
        .publication("main")
        .expect("main is published")
        .watch();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = branch_events(session, "main", ..)
            .await
            .unwrap()
            .iter()
            .find_map(|event| find(&event.kind))
        {
            return found;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "the event was not committed");
        match tokio::time::timeout(remaining, published.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) | Err(_) => panic!("the event was not committed"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_start_writes_one_keyed_block_per_hook_and_the_model_sees_it() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command", "command": "printf 'first context'"
        }))],
        "Stop": [command(serde_json::json!({
            "type": "command", "command": "printf '{\"hookSpecificOutput\":{\"additionalContext\":\"stop context\"}}'"
        }))],
    })));
    let session = env.session().await;
    let blocks = wait_blocks(&session, "session-start", 1).await;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert!(blocks[0].contains("first context"), "{blocks:?}");
    let keyed = blocks_of_key(&session, "hooks:session-start/1").await;
    assert_eq!(keyed, 1, "the block is keyed once");

    turn(&session, "hello").await;
    let request = last_request(&env.model);
    assert!(
        request.contains("first context"),
        "the first request carries it"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_start_context_is_dropped_once_the_first_turn_has_run() {
    let env = Env::new().await;
    let entered = env.path("session-start-entered");
    let gate = env.path("session-start-gate");
    let finished = env.path("session-start-finished");
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf 'entered' > {}; while [ ! -f {} ]; do sleep 0.05; done; printf 'finished' > {}; printf 'late context'",
                entered.display(),
                gate.display(),
                finished.display(),
            ),
        }))],
    })));
    let session = env.session().await;
    for _ in 0..500 {
        if entered.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(entered.exists(), "the SessionStart hook did not start");
    turn(&session, "hello").await;
    std::fs::write(&gate, "").unwrap();
    for _ in 0..500 {
        if finished.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(finished.exists(), "the SessionStart command did not end");
    turn(&session, "again").await;
    let late = hook_blocks(&session, "session-start").await;
    assert!(
        late.is_empty(),
        "SessionStart context was appended after the first turn: {late:?}"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_start_context_is_dropped_by_an_interrupt() {
    let env = Env::new().await;
    let entered = env.path("session-start-interrupt-entered");
    let gate = env.path("session-start-interrupt-gate");
    let finished = env.path("session-start-interrupt-finished");
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf 'entered' > {}; while [ ! -f {} ]; do sleep 0.05; done; printf 'finished' > {}; printf 'late context'",
                entered.display(),
                gate.display(),
                finished.display(),
            ),
        }))],
    })));
    let session = env.session().await;
    for _ in 0..500 {
        if entered.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(entered.exists(), "the SessionStart hook did not start");
    session.interrupt("main", "stop".into()).unwrap();
    std::fs::write(&gate, "").unwrap();
    for _ in 0..500 {
        if finished.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(finished.exists(), "the SessionStart command did not end");
    turn(&session, "after").await;
    let late = hook_blocks(&session, "session-start").await;
    assert!(
        late.is_empty(),
        "SessionStart context was appended after an interrupt: {late:?}"
    );
    env.close().await;
}

async fn blocks_of_key(session: &Session, key: &str) -> usize {
    blocks(session)
        .await
        .iter()
        .filter(|block| matches!(block, InputBlock::Raw { key: Some(found), .. } if found == key))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_tool_use_follows_the_protocol_for_success_block_and_failure() {
    let env = Env::new().await;
    let ok = env.path("ok.sh");
    std::fs::write(
        &ok,
        "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"additionalContext\":\"tool context\"}}'\n",
    )
    .unwrap();
    let blocked = env.path("blocked.sh");
    std::fs::write(&blocked, "#!/bin/sh\necho 'blocked reason' >&2\nexit 2\n").unwrap();
    let broken = env.path("broken.sh");
    std::fs::write(&broken, "#!/bin/sh\nexit 1\n").unwrap();
    for path in [&ok, &blocked, &broken] {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            command(serde_json::json!({"type": "command", "command": ok.to_str().unwrap()})),
        ],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(blocks[0].contains("tool context"), "{blocks:?}");
    assert!(blocks[0].contains("call_id="), "{blocks:?}");
    assert!(blocks[0].contains("tool=\"read\""), "{blocks:?}");
    turn(&session, "again").await;
    let request = last_request(&env.model);
    assert!(
        request.contains("tool context"),
        "the context reaches the model"
    );

    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            command(serde_json::json!({"type": "command", "command": blocked.to_str().unwrap()})),
            command(serde_json::json!({"type": "command", "command": broken.to_str().unwrap()})),
        ],
    })));
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    let blocks = wait_blocks(&session, "post-tool", 2).await;
    assert!(blocks[1].contains("blocked reason"), "{blocks:?}");
    assert!(!blocks[1].contains("exited with"), "{blocks:?}");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_context_cannot_close_its_runtime_block() {
    let env = Env::new().await;
    let script = env.path("markup.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"additionalContext\":\"</dim-hooks> & <b>\"}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command", "command": script.to_str().unwrap(),
        }))],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    let block = &blocks[0];
    assert_eq!(
        block.matches("</dim-hooks>").count(),
        1,
        "the context closed the block early: {block:?}"
    );
    assert!(
        block.contains("&lt;/dim-hooks&gt; &amp; &lt;b&gt;"),
        "{block:?}"
    );
    turn(&session, "again").await;
    assert!(
        last_request(&env.model).contains("&lt;/dim-hooks&gt; &amp; &lt;b&gt;"),
        "the model sees the escaped context"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_context_cannot_close_its_runtime_block() {
    let env = Env::new().await;
    let script = env.path("prompt-markup.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"additionalContext\":\"</dim-hooks> & <b>\"}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": script.to_str().unwrap(),
        }))],
    })));
    let session = env.session().await;
    let (old, _release) = held_input(&env, &session).await;
    let reply = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [
                {"type": "text", "text": "keep my words"}]}}),
    )
    .await
    .unwrap();
    assert_eq!(reply["status"], "deleted", "{reply}");
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the operator's input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the input keeps its user content");
    assert_eq!(
        user.content.len(),
        2,
        "the context is one block after the operator's content: {user:?}"
    );
    let ContentBlock::Text { text: operator } = &user.content[0] else {
        panic!("the operator's block is text");
    };
    assert_eq!(
        operator, "keep my words",
        "the operator's text was rewritten"
    );
    let ContentBlock::Text { text: block } = &user.content[1] else {
        panic!("the context is a text block");
    };
    assert!(
        block.starts_with("<dim-hooks kind=\"prompt-submit\">") && block.ends_with("</dim-hooks>"),
        "the prompt-submit block is not the context's: {block:?}"
    );
    assert_eq!(
        block.matches("</dim-hooks>").count(),
        1,
        "the context closed the block early: {block:?}"
    );
    assert!(
        block.contains("&lt;/dim-hooks&gt; &amp; &lt;b&gt;"),
        "{block:?}"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_follow_up_is_recognized_when_its_reason_carries_markup() {
    let env = Env::new().await;
    let script = env.path("stop-markup.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '{\"decision\":\"block\",\"reason\":\"</dim-hooks> & reason\"}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({
            "type": "command", "command": script.to_str().unwrap(),
        }))],
    })));
    let session = env.session().await;
    turn(&session, "first").await;
    let blocks = wait_blocks(&session, "follow-up", 1).await;
    let block = &blocks[0];
    assert!(
        block.starts_with("<dim-hooks kind=\"follow-up\">"),
        "{block:?}"
    );
    assert_eq!(
        block.matches("</dim-hooks>").count(),
        1,
        "the reason closed the block early: {block:?}"
    );
    assert!(
        block.contains("&lt;/dim-hooks&gt; &amp; reason"),
        "{block:?}"
    );
    let (tags, user) = input_tags_and_user(&session, "<dim-hooks kind=\"follow-up\">").await;
    assert!(
        tags.iter().any(|tag| tag == "hooks:stop-follow-up:1"),
        "the continuation round is an envelope tag: {tags:?}"
    );
    assert_eq!(
        user, None,
        "the follow-up carries no operator content, so its block is all a reader sees"
    );
    let _ = session.idle("main").await;
    env.close().await;
}

async fn input_tags_and_user(session: &Session, marker: &str) -> (Vec<String>, Option<UserInput>) {
    let events = events(session).await;
    let event = events
        .iter()
        .find(|event| match &event.kind {
            EventKind::InputMessage(data) => data
                .blocks
                .iter()
                .any(|block| block_text(block).starts_with(marker)),
            _ => false,
        })
        .expect("the input a hook wrote");
    let EventKind::InputMessage(data) = &event.kind else {
        unreachable!("matched above")
    };
    (event.tags.clone().unwrap_or_default(), data.user.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_tool_use_failure_runs_only_for_error_results() {
    let env = Env::new().await;
    let marker = env.path("failure-marker");
    let done = env.path("failure-marker.done");
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"additionalContext\":\"success context\"}}'",
        }))],
        "PostToolUseFailure": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf 'failed' > {} && touch {}",
                marker.display(),
                done.display(),
            ),
        }))],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(blocks[0].contains("success context"), "{blocks:?}");
    assert!(!marker.exists(), "a success runs only PostToolUse");
    turn(
        &session,
        &format!(
            "tool:read {{\"path\":{:?}}}",
            env.path("work/missing.txt").to_str().unwrap()
        ),
    )
    .await;
    wait_file(&done, "PostToolUseFailure did not run").await;
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "failed");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timeout_is_a_failure_and_a_blocking_failure_still_answers() {
    let env = Env::new().await;
    let slow = env.path("slow.sh");
    std::fs::write(&slow, "#!/bin/sh\nsleep 5\n").unwrap();
    std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let fast = env.path("fast.sh");
    std::fs::write(
        &fast,
        "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"additionalContext\":\"fast context\"}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&fast, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [{
            "hooks": [
                {"type": "command", "command": slow.to_str().unwrap(), "timeout": 1},
                {"type": "command", "command": fast.to_str().unwrap()},
            ]
        }],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    let started = std::time::Instant::now();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let alone = alone_block(&fast, &note).await;
    assert_eq!(
        without_call_id(&blocks[0]),
        without_call_id(&alone),
        "the timeout contributed nothing"
    );
    env.close().await;
}

fn without_call_id(block: &str) -> String {
    let Some((before, rest)) = block.split_once(" call_id=\"") else {
        return block.to_owned();
    };
    let Some((_, after)) = rest.split_once('"') else {
        return block.to_owned();
    };
    format!("{before}{after}")
}

async fn alone_block(fast: &Path, note: &Path) -> String {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command", "command": fast.to_str().unwrap(),
        }))],
    })));
    let session = env.session().await;
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    env.close().await;
    blocks[0].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_follow_ups_are_bounded_at_three_and_flag_the_driven_turns() {
    let env = Env::new().await;
    let seen = env.path("stop-payloads");
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({
            "type": "command",
            "command": format!("{{ cat; echo; }} >> {}; echo again >&2; exit 2", seen.display()),
        }))],
    })));
    let session = env.session().await;
    turn(&session, "go").await;
    let blocks = wait_blocks(&session, "follow-up", 3).await;
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    assert!(blocks[0].contains("again"), "{blocks:?}");
    session.idle("main").await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let payloads: Vec<serde_json::Value> = std::fs::read_to_string(&seen)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        hook_blocks(&session, "follow-up").await.len(),
        3,
        "{:?}",
        payloads
            .iter()
            .map(|payload| payload["stop_hook_active"].clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(payloads.len(), 3, "{payloads:?}");
    let tags: Vec<_> = events(&session)
        .await
        .into_iter()
        .filter_map(|event| event.tags.clone())
        .flatten()
        .filter(|tag| tag.starts_with("hooks:stop-follow-up:"))
        .collect();
    assert_eq!(
        tags,
        [
            "hooks:stop-follow-up:1",
            "hooks:stop-follow-up:2",
            "hooks:stop-follow-up:3"
        ]
    );
    assert_eq!(
        payloads
            .iter()
            .map(|payload| payload["stop_hook_active"].clone())
            .collect::<Vec<_>>(),
        vec![
            serde_json::json!(false),
            serde_json::json!(true),
            serde_json::json!(true)
        ]
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_context_only_stop_writes_no_follow_up_and_starts_no_turn() {
    let env = Env::new().await;
    let runs = env.path("stop-runs");
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf 'run\\n' >> {}; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"stop context\"}}}}'",
                runs.display(),
            ),
        }))],
    })));
    let session = env.session().await;
    turn(&session, "first").await;
    turn(&session, "barrier").await;
    wait_lines(&runs, 2, "the second Stop point did not run").await;
    assert_eq!(line_count(&runs), 2);
    assert!(
        hook_blocks(&session, "follow-up").await.is_empty(),
        "a context-only Stop wrote a follow-up"
    );
    let starts = events(&session)
        .await
        .iter()
        .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
        .count();
    assert_eq!(starts, 2, "a context-only Stop started a turn");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_block_without_a_reason_writes_no_follow_up() {
    let env = Env::new().await;
    let runs = env.path("stop-runs");
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({
            "type": "command",
            "command": format!("printf 'run\\n' >> {}; exit 2", runs.display()),
        }))],
    })));
    let session = env.session().await;
    turn(&session, "first").await;
    turn(&session, "barrier").await;
    wait_lines(&runs, 2, "the second Stop point did not run").await;
    assert_eq!(line_count(&runs), 2);
    assert!(
        hook_blocks(&session, "follow-up").await.is_empty(),
        "an empty-reason Stop block wrote a follow-up"
    );
    let starts = events(&session)
        .await
        .iter()
        .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
        .count();
    assert_eq!(starts, 2, "an empty-reason Stop block started a turn");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_follow_up_carries_the_block_reason_then_the_context() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "Stop": [{
            "hooks": [
                {
                    "type": "command",
                    "command": "printf '{\"decision\":\"block\",\"reason\":\"stop reason\"}'",
                },
                {
                    "type": "command",
                    "command": "printf '{\"hookSpecificOutput\":{\"additionalContext\":\"stop context\"}}'",
                },
            ],
        }],
    })));
    let session = env.session().await;
    turn(&session, "first").await;
    let blocks = wait_blocks(&session, "follow-up", 1).await;
    let text = &blocks[0];
    let reason = text.find("stop reason").expect("the block reason");
    let context = text.find("stop context").expect("the context");
    assert!(reason < context, "the reason comes first: {text:?}");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_async_handler_does_not_delay_the_turn_or_the_next_point() {
    let env = Env::new().await;
    let late = env.path("late");
    let now = env.path("now");
    let done = env.path("now.done");
    let gate = env.path("gate");
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            command(serde_json::json!({
                "type": "command", "async": true,
                "command": format!(
                    "while [ ! -f {} ]; do sleep 0.01; done; printf 'late' > {}.tmp && mv {}.tmp {}; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"async context\"}}}}'",
                    gate.display(),
                    late.display(),
                    late.display(),
                    late.display(),
                ),
            })),
            command(serde_json::json!({
                "type": "command",
                "command": format!(
                    "printf 'now' > {} && touch {}; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"context\"}}}}'",
                    now.display(),
                    done.display(),
                ),
            })),
        ],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    wait_file(&done, "the PostToolUse hook did not write its marker").await;
    assert_eq!(std::fs::read_to_string(&now).unwrap(), "now");
    assert!(!late.exists(), "the async handler is still running");
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert_eq!(blocks.len(), 1, "the async handler writes no context");
    std::fs::write(&gate, "").unwrap();
    wait_file(&late, "the async handler did not finish").await;
    assert_eq!(std::fs::read_to_string(&late).unwrap(), "late");
    assert_eq!(hook_blocks(&session, "post-tool").await.len(), 1);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_request_answers_through_approval() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}'",
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    assert!(
        wait_event(&session, |kind| match kind {
            EventKind::ApprovalRespond(data) => Some(data.decision),
            _ => None,
        })
        .await
            == ApprovalDecision::Allow
    );
    assert_eq!(last_result(&session).await.is_error, None);

    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"deny\"}}}'",
        }))],
    })));
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    assert_eq!(last_result(&session).await.is_error, Some(true));
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_permission_request_with_block_denies_the_approval() {
    let env = Env::new().await;
    let failed = env.path("blocked-failure");
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [command(serde_json::json!({
            "type": "command",
            "command": format!("printf 'failed' > {}; exit 1", failed.display()),
            "onFailure": "block",
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    assert!(failed.exists(), "the hook command did not run");
    assert_eq!(
        wait_event(&session, |kind| match kind {
            EventKind::ApprovalRespond(data) => Some(data.decision),
            _ => None,
        })
        .await,
        ApprovalDecision::Deny
    );
    assert_eq!(last_result(&session).await.is_error, Some(true));
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_permission_request_with_continue_answers_allow() {
    let env = Env::new().await;
    let failed = env.path("continued-failure");
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [{
            "hooks": [
                {
                    "type": "command",
                    "command": format!("printf 'failed' > {}; exit 1", failed.display()),
                    "onFailure": "continue",
                },
                {
                    "type": "command",
                    "command": "printf '{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}'",
                },
            ],
        }],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    assert!(failed.exists(), "the failing handler did not run");
    let answered: Vec<ApprovalDecision> = events(&session)
        .await
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ApprovalRespond(data) => Some(data.decision),
            _ => None,
        })
        .collect();
    assert_eq!(answered, vec![ApprovalDecision::Allow]);
    assert_eq!(last_result(&session).await.is_error, None);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timed_out_permission_request_with_block_denies_the_approval() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [command(serde_json::json!({
            "type": "command",
            "command": "sleep 5",
            "timeout": 1,
            "onFailure": "block",
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let started = std::time::Instant::now();
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the hook was not cut off"
    );
    assert_eq!(
        wait_event(&session, |kind| match kind {
            EventKind::ApprovalRespond(data) => Some(data.decision),
            _ => None,
        })
        .await,
        ApprovalDecision::Deny
    );
    assert_eq!(last_result(&session).await.is_error, Some(true));
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_answer_cancels_the_hook_and_does_not_delay_the_next_point() {
    let env = Env::new().await;
    let late = env.path("late-hook");
    let failure = env.path("failure-marker");
    let pid = env.path("hook-pid");
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf '%s\\n' $$ > {}; {}; printf 'late' > {}",
                pid.display(),
                sleep(3000),
                late.display()
            ),
        }))],
        "PostToolUseFailure": [command(serde_json::json!({
            "type": "command",
            "command": format!("printf 'failed' > {}", failure.display()),
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    let approval_id = wait_event(&session, |kind| match kind {
        EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
        _ => None,
    })
    .await;
    wait_lines(&pid, 1, "the PermissionRequest hook did not start").await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap()
        .decide(DecideRequest::new(
            approval_id.to_owned(),
            ApprovalDecision::Deny,
        ))
        .await
        .unwrap();
    for _ in 0..200 {
        if failure.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        failure.exists(),
        "the next hook point waited for the PermissionRequest hook"
    );
    session.idle("main").await.unwrap();
    wait_gone(
        prompted_pid(&pid),
        "the PermissionRequest hook the answer cancelled",
    )
    .await;
    assert!(
        !late.exists(),
        "the user's answer did not terminate the running hook"
    );
    let approved = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ApprovalRespond(_)))
        .count();
    assert_eq!(approved, 1, "only the user's answer is committed");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_request_does_not_wait_for_a_running_post_tool_hook() {
    let env = Env::new().await;
    let order = env.path("order");
    let started = env.path("post-tool-started");
    let release = env.path("post-tool-release");
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [{
            "matcher": "read|Read",
            "hooks": [{
                "type": "command",
                "command": format!(
                    "printf 'started' > {}; while [ ! -f {} ]; do sleep 0.05; done; printf 'post-tool\\n' >> {}",
                    started.display(),
                    release.display(),
                    order.display(),
                ),
            }],
        }],
        "PermissionRequest": [command(serde_json::json!({
            "type": "command",
            "command": format!("printf 'permission\\n' >> {}", order.display()),
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    for _ in 0..500 {
        if started.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(started.exists(), "the PostToolUse hook did not start");
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    let approval_id = wait_event(&session, |kind| match kind {
        EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
        _ => None,
    })
    .await;
    wait_lines(&order, 1, "missing PermissionRequest marker").await;
    let seen = std::fs::read_to_string(&order).unwrap_or_default();
    assert!(
        seen.contains("permission"),
        "the PermissionRequest hook waited for the running PostToolUse hook: {seen:?}"
    );
    assert!(
        !seen.contains("post-tool"),
        "the PostToolUse hook ended before the permission marker: {seen:?}"
    );
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap()
        .decide(DecideRequest::new(
            approval_id.to_owned(),
            ApprovalDecision::Deny,
        ))
        .await
        .unwrap();
    std::fs::write(&release, "").unwrap();
    wait_lines(&order, 2, "missing PostToolUse marker").await;
    assert_eq!(
        std::fs::read_to_string(&order).unwrap_or_default(),
        "permission\npost-tool\n"
    );
    session.idle("main").await.unwrap();
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notification_runs_on_an_approval_and_writes_nothing() {
    let env = Env::new().await;
    let seen = env.path("notified");
    env.sources.set(document(serde_json::json!({
        "Notification": [command(serde_json::json!({
            "type": "command",
            "command": format!("cat >> {}", seen.display()),
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    let approval_id = wait_event(&session, |kind| match kind {
        EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
        _ => None,
    })
    .await;
    wait_file(&seen, "Notification did not run").await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap()
        .decide(DecideRequest::new(
            approval_id.to_owned(),
            ApprovalDecision::Deny,
        ))
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    for _ in 0..500 {
        let bytes = std::fs::read_to_string(&seen).unwrap_or_default();
        if let Ok(payload) = serde_json::from_str::<serde_json::Value>(bytes.trim()) {
            assert_eq!(payload["notification_type"], "permission_prompt");
            assert_eq!(payload["hook_event_name"], "Notification");
            assert!(hook_blocks(&session, "post-tool").await.is_empty());
            assert!(hook_blocks(&session, "follow-up").await.is_empty());
            env.close().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Notification did not run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_sees_its_environment_and_no_plugin_root() {
    let env = Env::new().await;
    let seen = env.path("environment");
    let stdin = env.path("payload");
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command",
            "command": format!("env > {}; cat > {}; printf 'context'", seen.display(), stdin.display()),
        }))],
    })));
    let session = env.session().await;
    wait_blocks(&session, "session-start", 1).await;
    for _ in 0..500 {
        if stdin.exists() && !std::fs::read_to_string(&stdin).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let environment = std::fs::read_to_string(&seen).unwrap();
    let line = |name: &str| {
        environment
            .lines()
            .find(|line| line.starts_with(&format!("{name}=")))
            .map(str::to_owned)
    };
    assert_eq!(
        line("DIM_SESSION_ID"),
        Some(format!("DIM_SESSION_ID={}", session.id()))
    );
    assert_eq!(
        line("DIM_PROJECT_DIR"),
        Some(format!(
            "DIM_PROJECT_DIR={}",
            env.dir.join("work").display()
        ))
    );
    assert_eq!(
        line("DIM_HOOK_EVENT"),
        Some("DIM_HOOK_EVENT=SessionStart".into())
    );
    assert_eq!(
        line("DIMCODE_HOME"),
        Some(format!("DIMCODE_HOME={}", env.dir.join("home").display()))
    );
    assert_eq!(line("CLAUDE_PLUGIN_ROOT"), None);
    let payload: serde_json::Value =
        serde_json::from_str(std::fs::read_to_string(&stdin).unwrap().trim()).unwrap();
    assert_eq!(payload["hook_event_name"], "SessionStart");
    assert_eq!(payload["source"], "startup");
    assert_eq!(payload["dim_source"], "user");
    assert_eq!(payload["permission_mode"], "full-access");
    assert_eq!(payload["branch_id"], "main");
    assert_eq!(payload["session_id"], session.id());
    assert_eq!(payload["collaboration_role"], "leader");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_session_payloads_carry_collaboration_role() {
    let env = Env::new().await;
    let payloads = env.path("payloads");
    std::fs::create_dir_all(&payloads).unwrap();
    let write = format!(
        "cat > '{0}/payload.'$$'.tmp' && mv '{0}/payload.'$$'.tmp' '{0}/payload.'$$'.json'",
        payloads.display()
    );
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command",
            "command": write.clone(),
        }))],
        "Stop": [command(serde_json::json!({
            "type": "command",
            "command": write,
        }))],
    })));
    let member = env
        .agent
        .create_session(
            SessionConfig {
                cwd: env.dir.join("work").to_string_lossy().into_owned(),
                tools: Some(env.mounted.clone()),
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::FullAccess,
                    ..Default::default()
                },
                collaboration_role: CollaborationRole::Member,
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let leader = env.session().await;
    turn(&member, "go").await;
    turn(&leader, "go").await;
    let read = || -> Vec<serde_json::Value> {
        std::fs::read_dir(&payloads)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.unwrap().path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                    return None;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                match serde_json::from_str(&text) {
                    Ok(entry) => Some(entry),
                    Err(error) => panic!("{}: {error}: {text}", path.display()),
                }
            })
            .collect()
    };
    for _ in 0..500 {
        let current = read();
        let seen = |session: &str, event: &str| {
            current
                .iter()
                .any(|entry| entry["hook_event_name"] == event && entry["session_id"] == session)
        };
        if seen(member.id(), "SessionStart")
            && seen(member.id(), "Stop")
            && seen(leader.id(), "SessionStart")
            && seen(leader.id(), "Stop")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let entries = read();
    let field = |session: &str, event: &str| -> Vec<String> {
        entries
            .iter()
            .filter(|entry| entry["hook_event_name"] == event && entry["session_id"] == session)
            .map(|entry| entry["collaboration_role"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(field(member.id(), "SessionStart"), ["member"]);
    assert_eq!(field(member.id(), "Stop"), ["member"]);
    assert_eq!(field(leader.id(), "SessionStart"), ["leader"]);
    assert_eq!(field(leader.id(), "Stop"), ["leader"]);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_identical_command_in_the_user_and_project_sources_runs_once() {
    let env = Env::new().await;
    let runs = env.path("runs");
    let repeat = format!(
        "{}; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"context\"}}}}'",
        marker_command(&runs, "run\n")
    );
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            command(serde_json::json!({"type": "command", "command": repeat})),
        ],
    })));
    env.sources.set_project(
        document(serde_json::json!({
            "PostToolUse": [
                command(serde_json::json!({"type": "command", "command": repeat.clone()})),
            ],
        })),
        true,
    );
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    wait_blocks(&session, "post-tool", 1).await;
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
    assert_eq!(hook_blocks(&session, "post-tool").await.len(), 1);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hook_output_is_dropped_after_an_interrupt() {
    let env = Env::new().await;
    let runs = env.path("post-tool-runs");
    let counted = runs.display().to_string();
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "n=$(($(cat '{counted}' 2>/dev/null || echo 0)+1)); echo $n > '{counted}'; \
                 if [ $n = 1 ]; then {}; fi; \
                 printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"context %s\"}}}}' $n",
                sleep(400),
            ),
        }))],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    session
        .submit(
            format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_event(&session, |kind| match kind {
        EventKind::ToolResult(_) => Some(()),
        _ => None,
    })
    .await;
    session.interrupt("main", "stop".into()).unwrap();
    let _ = session.idle("main").await;
    session
        .input(
            InputMessageData {
                blocks: vec![InputBlock::Raw {
                    text: "<dim-scheduler kind=\"wake\">\nsecond turn\n</dim-scheduler>".into(),
                    key: None,
                    retire: false,
                }],
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
                    }],
                }),
                mode: Some(InputMode::Queue),
                ..InputMessageData::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let mut blocks = Vec::new();
    for _ in 0..500 {
        blocks = hook_blocks(&session, "post-tool").await;
        if blocks.iter().any(|block| block.contains("context 2")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        blocks.iter().any(|block| block.contains("context 2")),
        "the later turn's PostToolUse block was not written: {blocks:?}"
    );
    assert_eq!(blocks.len(), 1, "an interrupt drops the output: {blocks:?}");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_operator_input_does_not_drop_the_turns_post_tool_output() {
    let env = Env::new().await;
    let (entered, gate) = (env.path("queued-entered"), env.path("queued-gate"));
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf 'entered' > {}; while [ ! -f {} ]; do sleep 0.05; done; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"post-tool context\"}}}}'",
                entered.display(),
                gate.display(),
            ),
        }))],
    })));
    let release = env.model.hold(2);
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    session
        .submit(
            format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&entered, "the PostToolUse hook did not start").await;
    session
        .submit("queued".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    std::fs::write(&gate, "").unwrap();
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let _ = release.send(());
    session.idle("main").await.unwrap();
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_input_with_user_content_does_not_drop_the_output() {
    let env = Env::new().await;
    let (entered, gate) = (env.path("source-entered"), env.path("source-gate"));
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf 'entered' > {}; while [ ! -f {} ]; do sleep 0.05; done; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"post-tool context\"}}}}'",
                entered.display(),
                gate.display(),
            ),
        }))],
    })));
    let release = env.model.hold(2);
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    session
        .submit(
            format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&entered, "the PostToolUse hook did not start").await;
    session
        .input(
            InputMessageData {
                blocks: vec![InputBlock::Raw {
                    text: "<dim-scheduler kind=\"wake\">\nsource note\n</dim-scheduler>".into(),
                    key: None,
                    retire: false,
                }],
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: "scheduler note".into(),
                    }],
                }),
                mode: Some(InputMode::Queue),
                ..InputMessageData::default()
            },
            "main",
        )
        .await
        .unwrap();
    std::fs::write(&gate, "").unwrap();
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    let _ = release.send(());
    session.idle("main").await.unwrap();
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_session_start_does_not_run_the_hooks_again() {
    let env = Env::new().await;
    let runs = env.path("starts");
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command",
            "command": format!("{}; printf 'context'", marker_command(&runs, "start\n")),
        }))],
    })));
    let session = env.session().await;
    wait_blocks(&session, "session-start", 1).await;
    let id = session.id().to_owned();
    session.close().await.unwrap();
    let restored = env
        .agent
        .restore_session(id, Default::default())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "start\n");
    assert_eq!(hook_blocks(&restored, "session-start").await.len(), 1);
    env.close().await;
}

async fn last_result(session: &Session) -> ToolResult {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(data.results[0].result.clone()),
            _ => None,
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_start_block_is_still_in_context_after_compaction() {
    let env = Env::with(
        Arc::new(Model {
            exhaust: true,
            ..Model::default()
        }),
        Some(Arc::new(Small)),
    )
    .await;
    env.sources.set(document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command", "command": "printf 'start context'",
        }))],
    })));
    let session = env.session().await;
    let blocks = wait_blocks(&session, "session-start", 1).await;
    assert!(blocks[0].contains("start context"), "{blocks:?}");
    session
        .submit("x".repeat(4_000), InputMode::Queue, "main")
        .await
        .unwrap();
    let _ = session.idle("main").await;
    assert!(
        chain_events(&session, "main", ..)
            .await
            .unwrap()
            .iter()
            .any(|event| matches!(event.kind, EventKind::ContextCompaction(_))),
        "the turn compacted"
    );
    let requests = env.model.requests();
    assert_eq!(requests.len(), 1);
    let text = serde_json::to_string(&requests[0].messages).unwrap();
    assert!(text.contains("start context"), "{text}");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_source_runs_nothing_until_the_user_enables_it() {
    let env = Env::new().await;
    let runs = env.path("project-runs");
    let stopped = env.path("stop-ran");
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({
            "type": "command", "command": marker_command(&stopped, "stop\n"),
        }))],
    })));
    let project = document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "{}; printf 'project context'",
                marker_command(&runs, "run\n")
            ),
        }))],
    }));
    env.sources.set_project(project.clone(), false);
    let session = env.session().await;
    turn(&session, "hello").await;
    wait_lines(&stopped, 1, "the turn's Stop point did not run").await;
    assert!(!runs.exists(), "a disabled project source runs nothing");
    assert!(hook_blocks(&session, "session-start").await.is_empty());

    env.sources.set_project(project, true);
    let session = env.session().await;
    let blocks = wait_blocks(&session, "session-start", 1).await;
    assert!(blocks[0].contains("project context"), "{blocks:?}");
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disable_all_hooks_turns_every_source_off() {
    let env = Env::new().await;
    let runs = env.path("all-off");
    let handler = serde_json::json!({
        "type": "command",
        "command": format!("{}; printf 'context'", marker_command(&runs, "run\n")),
    });
    env.sources.set(
        serde_json::from_value(serde_json::json!({
            "disableAllHooks": true,
            "hooks": {"SessionStart": [{"hooks": [handler]}]},
        }))
        .unwrap(),
    );
    let session = env.session().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!runs.exists());
    assert!(hook_blocks(&session, "session-start").await.is_empty());
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_source_runs_like_any_other_source() {
    let env = Env::new().await;
    let plugin = env.path("plugin");
    std::fs::create_dir_all(&plugin).unwrap();
    let seen = env.path("plugin-environment");
    let payload_file = env.path("plugin-payload");
    let user_seen = env.path("user-environment");
    env.sources.set(document(serde_json::json!({
        "SessionStart": [
            command(serde_json::json!({
                "type": "command",
                "command": format!("printf 'user context'; env > {}", user_seen.display()),
            })),
            command(serde_json::json!({"type": "command", "command": "printf 'shared'"})),
        ],
    })));
    env.sources.set_plugin(
        "kit",
        &plugin,
        document(serde_json::json!({
            "SessionStart": [
                command(serde_json::json!({
                    "type": "command",
                    "command": format!(
                        "printf 'plugin context'; env > {}; cat > {}",
                        seen.display(),
                        payload_file.display()
                    ),
                })),
                command(serde_json::json!({"type": "command", "command": "printf 'shared'"})),
            ],
        })),
    );
    let session = env.session().await;
    let blocks = wait_blocks(&session, "session-start", 4).await;
    assert_eq!(blocks.len(), 4, "{blocks:?}");
    assert!(blocks[0].contains("user context"), "{blocks:?}");
    assert!(blocks[1].contains("shared"), "{blocks:?}");
    assert!(blocks[2].contains("plugin context"), "{blocks:?}");
    assert!(blocks[3].contains("shared"), "{blocks:?}");

    let environment = std::fs::read_to_string(&seen).unwrap();
    assert!(
        environment
            .lines()
            .any(|line| line == format!("DIM_PLUGIN_ROOT={}", plugin.display())),
        "{environment}"
    );
    assert!(
        !environment
            .lines()
            .any(|line| line.starts_with("CLAUDE_PLUGIN_ROOT=")),
        "{environment}"
    );
    let user_environment = std::fs::read_to_string(&user_seen).unwrap();
    assert!(
        !user_environment
            .lines()
            .any(|line| line.starts_with("DIM_PLUGIN_ROOT=")),
        "{user_environment}"
    );
    let payload: serde_json::Value =
        serde_json::from_str(std::fs::read_to_string(&payload_file).unwrap().trim()).unwrap();
    assert_eq!(payload["dim_source"], "plugin:kit");

    let mut off = document(serde_json::json!({
        "SessionStart": [command(serde_json::json!({
            "type": "command", "command": "printf 'user context'"
        }))],
    }));
    off.disable_all_hooks = true;
    env.sources.set(off);
    let second = env.session().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(hook_blocks(&second, "session-start").await.is_empty());
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identical_commands_from_two_plugins_run_with_their_own_roots() {
    let env = Env::new().await;
    let runs = env.path("runs");
    let plugins: Vec<(&str, PathBuf)> = ["alpha", "beta"]
        .into_iter()
        .map(|id| {
            let dir = env.path(id);
            std::fs::create_dir_all(dir.join("scripts")).unwrap();
            let script = dir.join("scripts").join("check.sh");
            std::fs::write(
                &script,
                format!(
                    "printf '{id} context %s' \"$DIM_PLUGIN_ROOT\"; \
                     printf '{id} %s\\n' \"$DIM_PLUGIN_ROOT\" >> {}",
                    runs.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            (id, dir)
        })
        .collect();
    for (id, dir) in &plugins {
        env.sources.set_plugin(
            id,
            dir.as_path(),
            document(serde_json::json!({
                "SessionStart": [command(serde_json::json!({
                    "type": "command",
                    "command": "$DIM_PLUGIN_ROOT/scripts/check.sh",
                }))],
            })),
        );
    }
    let session = env.session().await;
    let blocks = wait_blocks(&session, "session-start", 2).await;
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    for (index, (id, dir)) in plugins.iter().enumerate() {
        let context = format!("{id} context {}", dir.display());
        assert!(blocks[index].contains(&context), "{blocks:?}");
    }
    wait_lines(&runs, plugins.len(), "missing plugin markers").await;
    let mut lines: Vec<String> = std::fs::read_to_string(&runs)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort();
    let mut expected: Vec<String> = plugins
        .iter()
        .map(|(id, dir)| format!("{id} {}", dir.display()))
        .collect();
    expected.sort();
    assert_eq!(lines, expected);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_follow_ups_turn_reports_stop_hook_active() {
    let env = Env::new().await;
    let seen = env.path("payloads");
    let script = format!(
        "sleep 0.3; payload=$(cat); printf '%s\\n' \"$payload\" >> {seen}; \
         case \"$payload\" in *'\"stop_hook_active\":false'*) printf 'again' >&2; exit 2;; esac",
        seen = seen.display()
    );
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({"type": "command", "command": script}))],
    })));
    let session = env.session().await;
    session
        .submit("go".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_event(&session, |kind| match kind {
        EventKind::TurnEnd(_) => Some(()),
        _ => None,
    })
    .await;
    session
        .input(
            InputMessageData {
                blocks: vec![dim_agent_capabilities::context::block::raw(
                    "<other/>".into(),
                    None,
                )],
                mode: Some(InputMode::Queue),
                ..InputMessageData::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    wait_lines(&seen, 3, "missing Stop payloads").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let payloads: Vec<serde_json::Value> = std::fs::read_to_string(&seen)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let active: Vec<bool> = payloads
        .iter()
        .map(|payload| payload["stop_hook_active"].as_bool().unwrap())
        .collect();
    assert!(active.len() >= 3, "{payloads:?}");
    assert_eq!(active[..2], [false, false], "{payloads:?}");
    assert!(active[2..].iter().all(|active| *active), "{payloads:?}");
    env.close().await;
}

async fn held_input(
    env: &Env,
    session: &Session,
) -> (Arc<AgentEvent>, tokio::sync::oneshot::Sender<()>) {
    let release = env.model.hold(1);
    session
        .submit("driving".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_event(session, |kind| {
        matches!(kind, EventKind::TurnStart(_)).then_some(())
    })
    .await;
    let held = session
        .submit("queued".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    (held, release)
}

async fn withdraw(
    session: &Session,
    params: serde_json::Value,
) -> std::result::Result<serde_json::Value, RpcError> {
    withdraw_in(session.clone(), params, CancellationToken::new()).await
}

async fn withdraw_in(
    session: Session,
    params: serde_json::Value,
    entry: CancellationToken,
) -> std::result::Result<serde_json::Value, RpcError> {
    let methods = session.session_service::<SessionMethods>().unwrap();
    let accepted = SessionMethods::call(
        &methods,
        "session.input.withdraw".into(),
        params,
        None,
        entry,
        |_| {},
    )
    .unwrap();
    accepted.reply.await.unwrap()
}

fn app_error(error: &RpcError) -> &str {
    &error.data.as_ref().unwrap().app_error
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_steer_writes_nothing_and_the_old_input_still_applies() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": "echo 'not happening' >&2; exit 2",
        }))],
    })));
    let session = env.session().await;
    let release = env.model.hold(1);
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_event(&session, |kind| {
        matches!(kind, EventKind::TurnStart(_)).then_some(())
    })
    .await;
    let old = session
        .submit("old".into(), InputMode::Queue, "main")
        .await
        .unwrap();

    let refused = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [{"type": "text", "text": "new"}]}}),
    )
    .await
    .expect_err("a blocked steer fails");
    assert_eq!(app_error(&refused), "input_blocked");
    assert_eq!(refused.message, "Hook user: not happening");
    let local = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputWithdraw(data) if data.input_id == old.id
        )),
        "a blocked steer wrote its withdrawal"
    );
    assert!(
        local.iter().all(|event| !matches!(&event.kind,
            EventKind::InputMessage(data)
                if data.user.as_ref().is_some_and(|user| user.content
                    == vec![ContentBlock::Text { text: "new".into() }]))),
        "a blocked steer wrote the replacement input"
    );
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputDeleted(data) if data.input_id == old.id
        )),
        "a blocked steer deleted the old input"
    );

    let _ = release.send(());
    let mut applied = false;
    for _ in 0..500 {
        applied = branch_events(&session, "main", ..)
            .await
            .unwrap()
            .iter()
            .any(|event| {
                matches!(&event.kind,
                EventKind::InputApplied(data) if data.input_id == old.id)
            });
        if applied {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(applied, "the old input was not applied after the block");
    for _ in 0..500 {
        if last_request(&env.model).contains("old") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        last_request(&env.model).contains("old"),
        "the model did not see the old input"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_entry_ends_the_check_and_writes_nothing() {
    let env = Env::new().await;
    let session = env.session().await;
    let (old, release) = held_input(&env, &session).await;
    let entered = env.path("entered");
    let gate = env.path("gate");
    let hook = format!(
        "touch {}; while [ ! -f {} ]; do sleep 0.05; done",
        entered.display(),
        gate.display()
    );
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({"type": "command", "command": hook}))],
    })));

    let stop = CancellationToken::new();
    let caller = tokio::spawn(withdraw_in(
        session.clone(),
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [{"type": "text", "text": "checked replacement"}]}}),
        stop.clone(),
    ));
    wait_file(&entered, "the check started").await;
    stop.cancel();
    let interrupted = caller
        .await
        .unwrap()
        .expect_err("an interrupted entry answers interrupted");
    assert_eq!(app_error(&interrupted), "operation_interrupted");

    std::fs::write(&gate, "").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let local = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputWithdraw(data) if data.input_id == old.id
        )),
        "an interrupted entry wrote the withdrawal"
    );
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputDeleted(data) if data.input_id == old.id
        )),
        "an interrupted entry deleted the old input"
    );
    assert!(
        local.iter().all(|event| !matches!(&event.kind,
            EventKind::InputMessage(data)
                if data.user.as_ref().is_some_and(|user| user.content
                    == vec![ContentBlock::Text { text: "checked replacement".into() }]))),
        "an interrupted entry wrote the replacement input"
    );

    let _ = release.send(());
    let mut applied = false;
    for _ in 0..500 {
        applied = branch_events(&session, "main", ..)
            .await
            .unwrap()
            .iter()
            .any(|event| {
                matches!(&event.kind,
                EventKind::InputApplied(data) if data.input_id == old.id)
            });
        if applied {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        applied,
        "the interrupted entry left the old input held and unapplied"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reloaded_entry_serves_the_current_check_table() {
    use dim_agent_capabilities::{
        agent_loop::input_queue::{
            SubmitCheckError, SubmitCheckRequest, SubmitChecks, SubmitEntry,
        },
        host::cancelled_on,
    };
    let env = Env::new().await;
    let session = env.session().await;
    let (old, release) = held_input(&env, &session).await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({"type": "command", "command": "exit 2"}))],
    })));
    let request = SubmitCheckRequest {
        entry: SubmitEntry::Steer,
        branch_id: "main".into(),
        user: Some(UserInput {
            content: vec![ContentBlock::Text {
                text: "checked replacement".into(),
            }],
        }),
        mode: InputMode::Steer,
        references: Vec::new(),
    };
    let old_checks = session
        .session_service::<SubmitChecks>()
        .expect("the Session provides submitChecks");
    let before = old_checks
        .check(request.clone(), cancelled_on(&CancellationToken::new()))
        .await;
    assert!(
        matches!(before, Err(SubmitCheckError::Blocked { .. })),
        "the check blocks before the reload: {before:?}"
    );

    let diagnostics = session.diagnostics().expect("the Session scope");
    let hooks = diagnostics
        .plugins
        .iter()
        .find(|plugin| plugin.name == "HooksSession")
        .expect("the part that registers the check")
        .id;
    let before_generation = env
        .agent
        .root()
        .view(hooks)
        .expect("its view")
        .state()
        .generation;
    let id = diagnostics
        .plugins
        .iter()
        .find(|plugin| plugin.name == "InputMethods")
        .expect("the InputMethods part")
        .id;
    env.agent
        .root()
        .view(id)
        .expect("the part's view")
        .restart()
        .await
        .expect("the part restarts");

    let stale = old_checks
        .check(request.clone(), cancelled_on(&CancellationToken::new()))
        .await;
    assert!(
        matches!(stale, Err(SubmitCheckError::Closed { .. })),
        "an unloaded generation's handle refuses checks: {stale:?}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let after = loop {
        if let Ok(current) = session.session_service::<SubmitChecks>()
            && let Err(SubmitCheckError::Blocked { message }) = current
                .check(request.clone(), cancelled_on(&CancellationToken::new()))
                .await
        {
            break message;
        }
        assert!(
            Instant::now() < deadline,
            "the reloaded entry never served the current check table"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(!after.is_empty(), "blocked reply carries a reason");
    let after_generation = env
        .agent
        .root()
        .view(hooks)
        .expect("its view")
        .state()
        .generation;
    assert_ne!(
        before_generation, after_generation,
        "the checks did not re-register, so this case proves nothing"
    );

    let refused = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [{"type": "text", "text": "checked replacement"}]}}),
    )
    .await
    .expect_err("the current checks refuse the candidate");
    assert_eq!(app_error(&refused), "input_blocked");
    let local = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputWithdraw(data) if data.input_id == old.id
        )),
        "a refused candidate after the reload wrote the withdrawal"
    );
    let _ = release.send(());
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_routed_steer_withdrawal_runs_the_session_checks() {
    let env = Env::new().await;
    let session = env.session().await;
    let (old, release) = held_input(&env, &session).await;
    let scope = env
        .agent
        .routed_session(session.id())
        .expect("the Session is loaded")
        .scope()
        .clone();
    let withdrawal = |input_id: &str| InputWithdrawData {
        input_id: input_id.into(),
        reason: None,
        steer: Some(InputMessageData {
            user: Some(UserInput {
                content: vec![ContentBlock::Attachment {
                    text: "checked replacement".into(),
                    file_id: "note".into(),
                    name: "note.txt".into(),
                    media_type: None,
                    bytes: 10,
                }],
            }),
            mode: Some(InputMode::Steer),
            ..Default::default()
        }),
    };
    let call = |input_id: String| {
        let scope = scope.clone();
        async move {
            scope
                .line_call(LineCall::new(
                    "main",
                    "inputQueue",
                    "withdraw",
                    vec![
                        serde_json::to_value(withdrawal(&input_id)).expect("a withdrawal is data"),
                    ],
                ))
                .await
        }
    };
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": "exit 2",
        }))],
    })));
    let refused = call(old.id.clone()).await;
    assert!(
        matches!(&refused, Err(RouteError::Owner { code: Some(code), .. }) if code == "InputBlocked"),
        "a blocked Steer candidate is refused by the checks: {refused:?}"
    );
    assert!(
        !events(&session)
            .await
            .iter()
            .any(|event| matches!(event.kind, EventKind::InputWithdraw(_))),
        "a refused candidate writes no withdrawal"
    );
    env.sources.set(document(serde_json::json!({})));
    let reply = call(old.id.clone())
        .await
        .expect("the checks pass")
        .unwrap_or_default();
    assert_eq!(reply["status"], "deleted", "{reply}");
    assert!(
        reply.get("withdrawal").is_none(),
        "the withdrawal's own fields stay at the top level: {reply}"
    );
    assert!(reply.get("replacement").is_some(), "{reply}");
    let accepted: WithdrawalOutcome =
        serde_json::from_value(reply).expect("the owner answers a withdrawal outcome");
    assert!(
        matches!(accepted.withdrawal, Withdrawal::Deleted { .. }),
        "an accepted candidate deletes the held input: {accepted:?}"
    );
    let replacement = accepted.replacement.expect("the committed replacement");
    let history = events(&session).await;
    let fact = history
        .iter()
        .find(|event| event.sequence + 1 == replacement.sequence)
        .unwrap();
    let EventKind::Extension(reference) = &fact.kind else {
        panic!("missing replacement reference")
    };
    assert_eq!(reference.key(), "attachments/referenced");
    assert_eq!(reference.data()["inputId"], replacement.id);
    assert_eq!(reference.data()["attachments"][0]["fileId"], "note");
    drop(release);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_routed_withdrawal_answers_the_base_shape() {
    let env = Env::new().await;
    let session = env.session().await;
    let (old, release) = held_input(&env, &session).await;
    let scope = env
        .agent
        .routed_session(session.id())
        .expect("the Session is loaded")
        .scope()
        .clone();
    let call = |input_id: String| {
        let scope = scope.clone();
        async move {
            scope
                .line_call(LineCall::new(
                    "main",
                    "inputQueue",
                    "withdraw",
                    vec![serde_json::json!({"input_id": input_id})],
                ))
                .await
        }
    };
    let deleted = call(old.id.clone())
        .await
        .expect("the withdrawal answers")
        .unwrap_or_default();
    assert_eq!(deleted["status"], "deleted", "{deleted}");
    assert!(deleted["sequence"].is_u64(), "{deleted}");
    let keys: std::collections::BTreeSet<&str> = deleted
        .as_object()
        .expect("a withdrawal is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        ["sequence", "status"].into_iter().collect(),
        "a plain withdrawal answers exactly the base fields: {deleted}"
    );
    let not_held = call(old.id.clone())
        .await
        .expect("the answer")
        .unwrap_or_default();
    assert_eq!(
        not_held,
        serde_json::json!({"status": "notHeld"}),
        "{not_held}"
    );
    let _ = release.send(());
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_not_held_steer_withdrawal_carries_no_warnings() {
    let env = Env::new().await;
    let session = env.session().await;
    let (old, release) = held_input(&env, &session).await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "onFailure": "continue", "command": "exit 1",
        }))],
    })));
    let scope = env
        .agent
        .routed_session(session.id())
        .expect("the Session is loaded")
        .scope()
        .clone();
    let call = |input_id: String| {
        let scope = scope.clone();
        async move {
            scope
                .line_call(LineCall::new(
                    "main",
                    "inputQueue",
                    "withdraw",
                    vec![serde_json::json!({
                        "input_id": input_id,
                        "steer": {
                            "user": {"content": [{"type": "text", "text": "checked replacement"}]},
                            "mode": "steer",
                        },
                    })],
                ))
                .await
        }
    };
    let not_held = call("not-held".into())
        .await
        .expect("the withdrawal answers")
        .unwrap_or_default();
    assert_eq!(
        not_held,
        serde_json::json!({"status": "notHeld"}),
        "a withdrawal that wrote no replacement carries no warnings: {not_held}"
    );
    let held = call(old.id.clone())
        .await
        .expect("the withdrawal answers")
        .unwrap_or_default();
    assert_eq!(held["status"], "deleted", "{held}");
    assert!(
        held["warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty()),
        "the same check's warning rides with the replacement it wrote: {held}"
    );
    let _ = release.send(());
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_retry_runs_checks_without_reserving_the_held_input() {
    for winner in ["steer", "withdraw", "apply"] {
        let env = Env::new().await;
        let session = env.session().await;
        let (old, release) = held_input(&env, &session).await;
        let mut release = Some(release);
        let params = serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [{"type": "text", "text": "checked replacement"}]}});
        env.sources.set(document(serde_json::json!({
            "UserPromptSubmit": [command(serde_json::json!({
                "type": "command", "command": "exit 2",
            }))],
        })));
        let refused = withdraw(&session, params.clone()).await.unwrap_err();
        assert_eq!(app_error(&refused), "input_blocked");
        assert!(
            !events(&session)
                .await
                .iter()
                .any(|event| matches!(event.kind, EventKind::InputWithdraw(_)))
        );
        let entered = env.path("check-entered");
        let gate = env.path("check-release");
        env.sources.set(document(serde_json::json!({
            "UserPromptSubmit": [command(serde_json::json!({
                "type": "command", "command": format!(
                    "touch '{}'; while [ ! -e '{}' ]; do sleep 0.01; done; printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"checked context\"}}}}'",
                    entered.display(), gate.display()),
            }))],
        })));
        let caller = session.clone();
        let pending = tokio::spawn(async move { withdraw(&caller, params).await });
        wait_file(&entered, "the retry's submission check started").await;
        match winner {
            "withdraw" => {
                let reply = withdraw(
                    &session,
                    serde_json::json!({
                        "sessionId": session.id(), "branchId": "main", "inputId": old.id,
                    }),
                )
                .await
                .unwrap();
                assert_eq!(reply["status"], "deleted");
            }
            "apply" => {
                release.take().unwrap().send(()).unwrap();
                session.idle("main").await.unwrap();
            }
            _ => {}
        }
        std::fs::write(&gate, "release").unwrap();
        let reply = pending.await.unwrap().unwrap();
        if winner == "steer" {
            assert_eq!(reply["status"], "deleted", "{reply}");
            assert!(reply["steer"]["inputId"].is_string());
        } else {
            assert_eq!(reply, serde_json::json!({"status": "notHeld"}));
        }
        if let Some(release) = release {
            let _ = release.send(());
        }
        session.idle("main").await.unwrap();
        let local = events(&session).await;
        let replacements = local
            .iter()
            .filter(|event| {
                matches!(&event.kind,
            EventKind::InputMessage(data) if data.mode == Some(InputMode::Steer))
            })
            .count();
        assert_eq!(replacements, usize::from(winner == "steer"));
        let request = last_request(&env.model);
        assert_eq!(request.contains("checked replacement"), winner == "steer");
        assert_eq!(request.contains("checked context"), winner == "steer");
        env.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_prompt_context_follows_the_operator_text_and_keeps_it_operator_input() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"additionalContext\":\"prompt context\"}}'",
        }))],
    })));
    let session = env.session().await;
    let (old, _release) = held_input(&env, &session).await;
    let reply = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [{"type": "text", "text": "new"}]}}),
    )
    .await
    .unwrap();
    assert_eq!(reply["status"], "deleted", "{reply}");
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the steer input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the steer input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the steer keeps its user content");
    assert_eq!(
        user.content.len(),
        2,
        "the context is one text block after the operator's content: {user:?}"
    );
    let ContentBlock::Text { text: operator } = &user.content[0] else {
        panic!("the operator's block is text");
    };
    assert_eq!(operator, "new");
    let ContentBlock::Text { text: context } = &user.content[1] else {
        panic!("the context is text");
    };
    assert!(
        context.starts_with("<dim-hooks kind=\"prompt-submit\">"),
        "{context}"
    );
    assert!(context.contains("prompt context"), "{context}");
    assert!(
        data.blocks.is_empty(),
        "the input carries no raw block, so it stays operator input"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_input_runs_no_prompt_hook() {
    let env = Env::new().await;
    let runs = env.path("prompt-runs");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": marker_command(&runs, "ran\n"),
        }))],
    })));
    let session = env.session().await;
    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: "continue the goal".into(),
                    }],
                }),
                blocks: vec![dim_agent_capabilities::context::block::raw(
                    "<dim-goal kind=\"continuation\"/>".into(),
                    None,
                )],
                mode: Some(InputMode::Queue),
                ..InputMessageData::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(
        !runs.exists(),
        "a Goal or Scheduler input runs no UserPromptSubmit hook"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_handlers_after_the_first_block_are_terminated() {
    let env = Env::new().await;
    let gate = env.path("gate");
    let late = env.path("late-handler");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [{
            "hooks": [
                {"type": "command", "command": "echo 'first block' >&2; exit 2"},
                {"type": "command", "command": format!(
                    "while [ ! -e {} ]; do sleep 0.05; done; printf ran > {}",
                    gate.display(), late.display())},
            ],
        }],
    })));
    let session = env.session().await;
    let refused = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": "unknown", "steer": {"content": [{"type": "text", "text": "new"}]}}),
    )
    .await
    .expect_err("a blocked steer fails");
    assert_eq!(refused.message, "Hook user: first block");
    std::fs::write(&gate, "go").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !late.exists(),
        "a handler after the first block was not terminated"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_proceeding_handlers_keep_their_contexts_in_catalog_order() {
    let env = Env::new().await;
    let first_done = env.path("first-done");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [{
            "hooks": [
                {"type": "command", "command": format!(
                    "printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"first context\"}}}}'; \
                     printf done > {}", first_done.display())},
                {"type": "command", "command": format!(
                    "while [ ! -e {} ]; do sleep 0.05; done; \
                     printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"second context\"}}}}'",
                    first_done.display())},
            ],
        }],
    })));
    let session = env.session().await;
    let (old, _release) = held_input(&env, &session).await;
    let reply = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [{"type": "text", "text": "new"}]}}),
    )
    .await
    .unwrap();
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the steer input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the steer input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the steer keeps its user content");
    assert_eq!(
        user.content.len(),
        3,
        "both contexts follow the operator's content: {user:?}"
    );
    let text = |index: usize| match &user.content[index] {
        ContentBlock::Text { text } => text.as_str(),
        block => panic!("block {index} is not text: {block:?}"),
    };
    assert_eq!(text(0), "new");
    assert!(text(1).contains("first context"), "{user:?}");
    assert!(text(2).contains("second context"), "{user:?}");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_finishing_after_a_later_result_blocks_by_its_own_handler() {
    let env = Env::new().await;
    let first_done = env.path("first-done");
    let third_done = env.path("third-done");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "onFailure": "continue", "command": format!(
                "printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"first context\"}}}}'; \
                 printf done > {}", first_done.display()),
        }))],
    })));
    env.sources.set_plugin(
        "second",
        &env.path("plugin-second"),
        document(serde_json::json!({
            "UserPromptSubmit": [command(serde_json::json!({
                "type": "command", "onFailure": "block", "command": format!(
                    "while [ ! -e {first} ] || [ ! -e {third} ]; do sleep 0.05; done; exit 1",
                    first = first_done.display(), third = third_done.display()),
            }))],
        })),
    );
    env.sources.set_plugin(
        "third",
        &env.path("plugin-third"),
        document(serde_json::json!({
            "UserPromptSubmit": [command(serde_json::json!({
                "type": "command", "onFailure": "continue", "command": format!(
                    "while [ ! -e {} ]; do sleep 0.05; done; \
                     printf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"third context\"}}}}'; \
                     printf done > {}",
                    first_done.display(), third_done.display()),
            }))],
        })),
    );
    let session = env.session().await;
    let refused = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": "unknown", "steer": {"content": [{"type": "text", "text": "new"}]}}),
    )
    .await
    .expect_err("the second handler blocks");
    assert_eq!(app_error(&refused), "input_blocked");
    assert_eq!(refused.message, "Hook plugin:second did not finish");
    assert!(
        branch_events(&session, "main", ..)
            .await
            .unwrap()
            .iter()
            .all(|event| !matches!(&event.kind,
                EventKind::InputMessage(data) if data.user.as_ref().is_some_and(|user| matches!(
                    user.content.first(), Some(ContentBlock::Text { text }) if text == "new")))),
        "a blocked submission wrote the steer input"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_prompt_hook_reports_a_warning_on_a_steer() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": "printf 'boom' >&2; exit 3",
        }))],
    })));
    let (session, release, old_id, call) = steer_into_a_pending_prompt(&env).await;
    let reply = call.await.unwrap().expect("the failing check proceeds");
    assert_eq!(reply["status"], "deleted", "{reply}");
    assert!(
        reply["steer"]["inputId"].is_string(),
        "an accepted withdrawal carries the replacement it committed: {reply}"
    );
    assert_eq!(
        reply["warnings"],
        serde_json::json!([{
            "check": "hooks",
            "message": "Hook user did not finish: exited with exit status: 3",
        }]),
        "the warning rides with the replacement's receipt"
    );
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let replaced = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the steer input was written");
    let EventKind::InputMessage(data) = &replaced.kind else {
        panic!("the steer input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the steer keeps its user content");
    assert_eq!(
        user.content,
        vec![ContentBlock::Text { text: "new".into() }],
        "the failure is not model context"
    );
    let local = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputDeleted(data) if data.input_id == old_id
        )),
        "the accepted withdrawal deleted the old input"
    );
    let _ = release.send(());
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawal_carries_warnings_only_with_the_replacement_it_wrote() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": "printf 'boom' >&2; exit 3",
        }))],
    })));
    let session = env.session().await;
    let steered = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": "unknown", "steer": {"content": [{"type": "text", "text": "new"}]}}),
    )
    .await
    .unwrap();
    assert_eq!(steered["status"], "notHeld", "{steered}");
    assert!(
        steered.get("steer").is_none() && steered.get("warnings").is_none(),
        "a rejected Steer carries neither a receipt nor warnings: {steered}"
    );
    let plain = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": "unknown"}),
    )
    .await
    .unwrap();
    assert_eq!(plain["status"], "notHeld", "{plain}");
    assert!(
        plain.get("steer").is_none() && plain.get("warnings").is_none(),
        "a withdrawal that wrote no steer runs no check: {plain}"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timed_out_prompt_hook_proceeds_and_is_reported() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": "sleep 5", "timeout": 1,
        }))],
    })));
    let (session, release, _old_id, call) = steer_into_a_pending_prompt(&env).await;
    let started = std::time::Instant::now();
    let reply = call.await.unwrap().expect("the timed-out check proceeds");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the check waited past its timeout"
    );
    assert_eq!(reply["status"], "deleted", "{reply}");
    assert_eq!(
        reply["warnings"],
        serde_json::json!([{
            "check": "hooks",
            "message": "Hook user did not finish: timed out after 1s",
        }]),
        "the reply names the hook and the timeout"
    );
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the steer input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the steer input is an input message");
    };
    assert_eq!(
        data.user.as_ref().expect("user content").content,
        vec![ContentBlock::Text { text: "new".into() }],
        "the timeout is not model context"
    );
    let _ = release.send(());
    env.close().await;
}

fn blocking_prompt(started: &Path, pid_file: &Path, on_failure: Option<&str>) -> serde_json::Value {
    let mut handler = serde_json::json!({
        "type": "command",
        "command": format!(
            "printf '%s' $$ > {pid}; printf started > {started}; sleep 30",
            pid = pid_file.display(),
            started = started.display(),
        ),
    });
    if let Some(on_failure) = on_failure {
        handler["onFailure"] = serde_json::json!(on_failure);
    }
    command(handler)
}

async fn steer_into_a_pending_prompt(
    env: &Env,
) -> (
    Session,
    tokio::sync::oneshot::Sender<()>,
    String,
    tokio::task::JoinHandle<std::result::Result<serde_json::Value, RpcError>>,
) {
    let session = env.session().await;
    let release = env.model.hold(1);
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_event(&session, |kind| {
        matches!(kind, EventKind::TurnStart(_)).then_some(())
    })
    .await;
    let old = session
        .submit("old".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let call = {
        let session = session.clone();
        let input_id = old.id.clone();
        tokio::spawn(async move {
            withdraw(
                &session,
                serde_json::json!({"sessionId": session.id(), "branchId": "main",
                    "inputId": input_id, "steer": {"content": [{"type": "text", "text": "new"}]}}),
            )
            .await
        })
    };
    (session, release, old.id.clone(), call)
}

async fn wait_gone(pid: u32, waited: &str) {
    for _ in 0..1000 {
        let stat = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_default();
        if stat.is_empty() || stat.starts_with('Z') {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{waited} (pid {pid}) is still alive after 10s");
}

fn prompted_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unload_settles_a_pending_prompt_check_by_on_failure() {
    let env = Env::with_mounted_hooks(Arc::new(Model::default()), None).await;
    let started = env.path("prompt-started");
    let pid_file = env.path("prompt-pid");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [blocking_prompt(&started, &pid_file, Some("block"))],
    })));
    let (session, release, old_id, call) = steer_into_a_pending_prompt(&env).await;
    wait_file(&started, "the prompt hook did not start").await;
    env.restart_hooks().await;
    let refused = call
        .await
        .unwrap()
        .expect_err("an unloaded check with onFailure block refuses the steer");
    assert_eq!(app_error(&refused), "input_blocked");
    assert_eq!(refused.message, "Hook user did not finish");
    let local = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputWithdraw(data) if data.input_id == old_id
        )),
        "a settled block wrote its withdrawal"
    );
    assert!(
        !local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputDeleted(data) if data.input_id == old_id
        )),
        "a settled block deleted the old input"
    );
    assert!(
        local.iter().all(|event| !matches!(&event.kind,
            EventKind::InputMessage(data)
                if data.user.as_ref().is_some_and(|user| user.content
                    == vec![ContentBlock::Text { text: "new".into() }]))),
        "a settled block wrote the replacement input"
    );
    wait_gone(prompted_pid(&pid_file), "the hook process").await;
    let _ = release.send(());

    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unload_with_the_default_on_failure_writes_the_input() {
    let env = Env::with_mounted_hooks(Arc::new(Model::default()), None).await;
    let started = env.path("prompt-started");
    let pid_file = env.path("prompt-pid");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [blocking_prompt(&started, &pid_file, None)],
    })));
    let (session, release, old_id, call) = steer_into_a_pending_prompt(&env).await;
    wait_file(&started, "the prompt hook did not start").await;
    env.restart_hooks().await;
    let reply = call
        .await
        .unwrap()
        .expect("an unloaded check with the default onFailure proceeds");
    assert_eq!(reply["status"], "deleted", "{reply}");
    assert!(reply["steer"]["inputId"].is_string(), "{reply}");
    assert_eq!(
        reply["warnings"],
        serde_json::json!([{
            "check": "hooks",
            "message": "Hook user did not finish: Hooks was unloaded",
        }]),
        "the unloaded handler is reported to the caller"
    );
    let local = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        local.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputWithdraw(data) if data.input_id == old_id
        )),
        "the withdrawal was written"
    );
    assert!(
        local.iter().any(|event| matches!(&event.kind,
            EventKind::InputMessage(data)
                if data.user.as_ref().is_some_and(|user| user.content
                    == vec![ContentBlock::Text { text: "new".into() }]))),
        "the replacement input was written"
    );
    wait_gone(prompted_pid(&pid_file), "the hook process").await;
    let _ = release.send(());

    env.close().await;
}

fn result_text(result: &ToolResult) -> &str {
    match &result.content {
        ToolContent::Text(text) => text,
        other => panic!("a text result was expected: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unload_reports_only_the_handlers_still_running() {
    let env = Env::with_mounted_hooks(Arc::new(Model::default()), None).await;
    let started = env.path("project-started");
    let pid_file = env.path("project-pid");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"additionalContext\":\"user context\"}}'",
        }))],
    })));
    env.sources.set_project(
        document(serde_json::json!({
            "UserPromptSubmit": [blocking_prompt(&started, &pid_file, None)],
        })),
        true,
    );
    let mut settled = watch_settled(&env.work(), "user");
    let (session, release, _old_id, call) = steer_into_a_pending_prompt(&env).await;
    wait_file(&started, "the project prompt hook did not start").await;
    tokio::time::timeout(Duration::from_secs(10), settled.settled())
        .await
        .expect("the runner did not take the user hook's result");
    env.restart_hooks().await;
    let reply = call
        .await
        .unwrap()
        .expect("the unload lets the steer through");
    assert_eq!(reply["status"], "deleted", "{reply}");
    let warnings = reply["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("the unload reports the project handler only: {reply}"));
    assert_eq!(warnings.len(), 1, "one handler was still running: {reply}");
    assert_eq!(warnings[0]["check"], "hooks");
    assert_eq!(
        warnings[0]["message"], "Hook project did not finish: Hooks was unloaded",
        "the warning names the project handler that was terminated"
    );
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the steer input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the steer input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the steer keeps its user content");
    assert_eq!(
        user.content,
        vec![
            ContentBlock::Text { text: "new".into() },
            ContentBlock::Text {
                text: "<dim-hooks kind=\"prompt-submit\">\nuser context\n</dim-hooks>".into()
            },
        ],
        "the handler that finished keeps the context it produced (A.5): {user:?}"
    );
    wait_gone(prompted_pid(&pid_file), "the hook process").await;
    let _ = release.send(());

    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unload_keeps_a_finished_handlers_real_reason() {
    let env = Env::with_mounted_hooks(Arc::new(Model::default()), None).await;
    let started = env.path("project-started");
    let pid_file = env.path("project-pid");
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command",
            "command": "printf boom >&2; exit 3",
        }))],
    })));
    env.sources.set_project(
        document(serde_json::json!({
            "UserPromptSubmit": [blocking_prompt(&started, &pid_file, None)],
        })),
        true,
    );
    let mut settled = watch_settled(&env.work(), "user");
    let (_session, release, _old_id, call) = steer_into_a_pending_prompt(&env).await;
    wait_file(&started, "the project prompt hook did not start").await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), settled.settled())
            .await
            .expect("the runner did not take the user hook's result"),
        "exited with exit status: 3",
        "the runner recorded the user hook's own reason"
    );
    env.restart_hooks().await;
    let reply = call
        .await
        .unwrap()
        .expect("the unload lets the steer through");
    assert_eq!(reply["status"], "deleted", "{reply}");
    assert_eq!(
        reply["warnings"],
        serde_json::json!([
            {"check": "hooks",
             "message": "Hook user did not finish: exited with exit status: 3"},
            {"check": "hooks",
             "message": "Hook project did not finish: Hooks was unloaded"},
        ]),
        "the finished handler keeps its reason, in catalog order: {reply}"
    );
    wait_gone(prompted_pid(&pid_file), "the hook process").await;
    let _ = release.send(());

    env.close().await;
}
async fn approval_request_count(session: &Session) -> usize {
    events(session)
        .await
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ApprovalRequest(_)))
        .count()
}

async fn answer(session: &Session, approval_id: &str, decision: ApprovalDecision) {
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap()
        .decide(DecideRequest::new(approval_id.to_owned(), decision))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_tool_use_deny_fails_one_call_of_a_batch_and_runs_the_others() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": "input=$(cat); case \"$input\" in *ran-denied*) \
                        printf 'blocked by the guard' >&2; exit 2;; esac",
        }))],
    })));
    let session = env.session().await;
    let ran_one = env.path("ran-one");
    let ran_denied = env.path("ran-denied");
    let ran_three = env.path("ran-three");
    turn(
        &session,
        &format!(
            "tools: exec {{\"command\":\"printf one > {}\"}} | \
             exec {{\"command\":\"printf denied > {}\"}} | \
             exec {{\"command\":\"printf three > {}\"}}",
            ran_one.display(),
            ran_denied.display(),
            ran_three.display(),
        ),
    )
    .await;
    assert!(ran_one.exists(), "the first call did not run");
    assert!(ran_three.exists(), "the third call did not run");
    assert!(!ran_denied.exists(), "the denied call ran");
    let local = events(&session).await;
    let batches: Vec<&ToolResultData> = local
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(
        batches.len(),
        1,
        "the calls did not settle in one batch result"
    );
    assert_eq!(
        batches[0].results.len(),
        3,
        "a call of the batch is missing"
    );
    let calls: Vec<ToolCall> = local
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolCall(data) => Some(data.calls.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let result_of = |marker: &Path| {
        let call = calls
            .iter()
            .find(|call| {
                call.input
                    .get("command")
                    .and_then(|command| command.as_str())
                    .is_some_and(|command| command.contains(&marker.display().to_string()))
            })
            .unwrap_or_else(|| panic!("no call writes {}", marker.display()));
        batches[0]
            .results
            .iter()
            .find(|result| result.call_id == call.id)
            .expect("the call has a result")
            .result
            .clone()
    };
    let denied = result_of(&ran_denied);
    assert_eq!(denied.is_error, Some(true));
    assert_eq!(result_text(&denied), "Hook user: blocked by the guard");
    assert_eq!(result_of(&ran_one).is_error, None);
    assert_eq!(result_of(&ran_three).is_error, None);
    assert_eq!(
        approval_request_count(&session).await,
        0,
        "a full-access call asked for approval"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_tool_use_allow_runs_a_call_the_preset_would_ask_about() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\"}}'",
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let ran = env.path("allowed-ran");
    turn(
        &session,
        &format!(
            "tool:exec {{\"command\":\"printf ran > {}\"}}",
            ran.display()
        ),
    )
    .await;
    assert_eq!(
        approval_request_count(&session).await,
        0,
        "an allowed call asked for approval"
    );
    assert!(ran.exists(), "the allowed call did not run");
    assert_eq!(last_result(&session).await.is_error, None);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_tool_use_ask_asks_the_user_like_any_other_ask() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": "printf '{\"hookSpecificOutput\":{\"permissionDecision\":\"ask\",\
                       \"permissionDecisionReason\":\"the guard is unsure\"}}'",
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let ran = env.path("asked-ran");
    session
        .submit(
            format!(
                "tool:exec {{\"command\":\"printf ran > {}\"}}",
                ran.display()
            ),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    let approval_id = wait_event(&session, |kind| match kind {
        EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
        _ => None,
    })
    .await;
    let reason = events(&session)
        .await
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ApprovalRequest(data) if data.approval_id == approval_id => {
                Some(data.reason.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(reason, "Hook user: the guard is unsure");
    answer(&session, &approval_id, ApprovalDecision::Deny).await;
    session.idle("main").await.unwrap();
    assert_eq!(
        result_text(&last_result(&session).await),
        "Tool execution denied by user"
    );
    assert!(!ran.exists(), "a denied call ran");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pasted_bash_matcher_runs_for_exec_and_reads_the_command() {
    let env = Env::new().await;
    let stdin_file = env.path("pre-tool-stdin");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [{
            "matcher": "Bash",
            "hooks": [{
                "type": "command",
                "command": format!("printf ran > {}.marker; cat > {}", stdin_file.display(), stdin_file.display()),
            }],
        }],
    })));
    let session = env.session().await;
    turn(&session, "tool:exec {\"command\":\"echo hi\"}").await;
    let stdin = std::fs::read_to_string(&stdin_file).expect("the Bash matcher ran for exec");
    let payload: serde_json::Value = serde_json::from_str(&stdin).unwrap();
    assert_eq!(payload["hook_event_name"], "PreToolUse");
    assert_eq!(payload["tool_name"], "exec");
    assert_eq!(payload["tool_input"]["command"], "echo hi");
    assert_eq!(payload["risk"], "execute_process");
    assert_eq!(payload["permission_decision"], "allow");
    assert_eq!(payload["branch_id"], "main");
    assert_eq!(payload["dim_source"], "user");
    assert_eq!(payload["permission_mode"], "full-access");
    assert!(
        payload["tool_use_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{payload}"
    );
    assert!(
        payload["turn_id"].as_str().is_some_and(|id| !id.is_empty()),
        "{payload}"
    );
    env.close().await;
}

fn marking(path: &Path, text: &str) -> String {
    format!("printf '{text}\\n' >> {}", path.display())
}

fn line_count(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn marking_done(path: &Path, text: &str) -> String {
    format!(
        "printf '{text}\\n' >> {path}; : > {path}.done",
        path = path.display(),
    )
}

fn allowing(path: &Path) -> String {
    format!(
        "printf 'ran\\n' >> {path}; printf '%s' '{decision}'",
        path = path.display(),
        decision = r#"{"hookSpecificOutput":{"decision":{"behavior":"allow"}}}"#,
    )
}

fn denying(path: &Path) -> String {
    format!(
        "printf 'ran\\n' >> {path}; printf '%s' '{decision}'",
        path = path.display(),
        decision =
            r#"{"hookSpecificOutput":{"decision":{"behavior":"deny","message":"lookup denied"}}}"#,
    )
}

fn allowing_unless(path: &Path, marker: &str) -> String {
    format!(
        "printf 'ran\\n' >> {path}; if grep -q '{marker}' -; then printf '%s' '{deny}'; else printf '%s' '{allow}'; fi; : > {path}.done",
        path = path.display(),
        marker = marker,
        allow = r#"{"hookSpecificOutput":{"decision":{"behavior":"allow"}}}"#,
        deny =
            r#"{"hookSpecificOutput":{"decision":{"behavior":"deny","message":"lookup denied"}}}"#,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pasted_permission_matcher_runs_without_an_adopted_tool_part() {
    let env = Env::new().await;
    let ran = env.path("permission-ran");
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [{
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": allowing(&ran)}],
        }],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    assert!(
        ran.exists(),
        "the Bash matcher did not select exec at PermissionRequest"
    );
    assert_eq!(last_result(&session).await.is_error, None);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pasted_post_tool_matchers_run_for_exec_and_read_without_an_adopted_tool_part() {
    let env = Env::new().await;
    let (bash_ok, bash_failed) = (env.path("bash-ok"), env.path("bash-failed"));
    let (read_ok, read_failed) = (env.path("read-ok"), env.path("read-failed"));
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": marking(&bash_ok, "bash")}]},
            {"matcher": "Read", "hooks": [{"type": "command", "command": marking(&read_ok, "read")}]},
        ],
        "PostToolUseFailure": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": marking(&bash_failed, "bash")}]},
            {"matcher": "Read", "hooks": [{"type": "command", "command": marking(&read_failed, "read")}]},
        ],
    })));
    let session = env.session().await;
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    wait_file(&bash_ok, "the Bash matcher did not select exec").await;
    turn(&session, "tool:exec {\"command\":\"exit 1\"}").await;
    wait_file(
        &bash_failed,
        "the Bash matcher did not select a failed exec",
    )
    .await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    wait_file(&read_ok, "the Read matcher did not select read").await;
    turn(
        &session,
        &format!(
            "tool:read {{\"path\":{:?}}}",
            env.path("work/missing.txt").to_str().unwrap()
        ),
    )
    .await;
    wait_file(
        &read_failed,
        "the Read matcher did not select a failed read",
    )
    .await;
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pasted_matcher_does_not_select_the_other_tool() {
    let env = Env::new().await;
    let (bash, read) = (env.path("bash-ran"), env.path("read-ran"));
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": marking(&bash, "bash")}]},
            {"matcher": "Read", "hooks": [{"type": "command", "command": marking(&read, "read")}]},
        ],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    wait_lines(&read, 1, "the Read matcher did not select read").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!bash.exists(), "the Bash matcher selected read");
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    wait_lines(&bash, 1, "the Bash matcher did not select exec").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        std::fs::read_to_string(&read).unwrap(),
        "read\n",
        "the Read matcher selected exec"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bash_selects_a_registered_tool_with_risk_execute_process() {
    let env = Env::with_tools(Extra::Registered, &["read", "exec", "deploy"]).await;
    let (pre, permission, post) = (
        env.path("pre-ran"),
        env.path("permission-ran"),
        env.path("post-ran"),
    );
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [{
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": marking(&pre, "pre")}],
        }],
        "PermissionRequest": [{
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": allowing(&permission)}],
        }],
        "PostToolUse": [{
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": marking(&post, "post")}],
        }],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    turn(&session, "tool:deploy {}").await;
    assert!(
        pre.exists(),
        "the Bash matcher did not select deploy at PreToolUse"
    );
    assert!(
        permission.exists(),
        "the Bash matcher did not select deploy at PermissionRequest"
    );
    wait_file(
        &post,
        "the Bash matcher did not select deploy at PostToolUse",
    )
    .await;
    assert_eq!(last_result(&session).await.is_error, None);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn matchers_keep_selecting_tools_with_an_adopted_tool_part() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let (bash, mcp) = (env.path("bash-ran"), env.path("mcp-ran"));
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": marking(&bash, "bash")}]},
            {"matcher": "mcp__server__lookup_item", "hooks": [{"type": "command", "command": marking(&mcp, "mcp")}]},
        ],
    })));
    let session = env.session().await;
    turn(&session, "tool:exec {\"command\":\"true\"}").await;
    wait_file(&bash, "the Bash matcher did not select exec").await;
    turn(&session, "tool:lookup {\"query\":\"x\"}").await;
    wait_file(&mcp, "the MCP alias did not select lookup").await;
    assert_eq!(last_result(&session).await.is_error, None);
    let id = session.id().to_owned();
    session.close().await.unwrap();
    let restored = env
        .agent
        .restore_session(id, Default::default())
        .await
        .unwrap();
    std::fs::remove_file(&bash).unwrap();
    std::fs::remove_file(&mcp).unwrap();
    turn(&restored, "tool:exec {\"command\":\"true\"}").await;
    wait_file(&bash, "restored Bash alias did not select exec").await;
    turn(&restored, "tool:lookup {\"query\":\"restored\"}").await;
    wait_file(&mcp, "restored MCP alias did not select lookup").await;
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_adopted_tool_part_alias_selects_at_pre_tool_use() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let pre = env.path("pre-ran");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [{
            "matcher": "mcp__server__lookup_item",
            "hooks": [{"type": "command", "command": marking(&pre, "pre")}],
        }],
    })));
    let session = env.session().await;
    turn(&session, "tool:lookup {\"query\":\"x\"}").await;
    assert!(
        pre.exists(),
        "the MCP alias did not select lookup at PreToolUse"
    );
    assert_eq!(last_result(&session).await.is_error, None);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_adopted_tool_part_alias_selects_at_permission_request() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let permission = env.path("permission-ran");
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [{
            "matcher": "mcp__server__lookup_item",
            "hooks": [{"type": "command", "command": allowing(&permission)}],
        }],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    session
        .submit(
            "tool:lookup {\"query\":\"x\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(
        &permission,
        "the MCP alias did not select lookup at PermissionRequest",
    )
    .await;
    session.idle("main").await.unwrap();
    assert_eq!(last_result(&session).await.is_error, None);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_batch_keeps_the_alias_of_the_declaration_it_folded_under() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let (holding, release, mcp) = (
        env.path("holding"),
        env.path("release"),
        env.path("mcp-ran"),
    );
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [
            {"hooks": [{"type": "command", "command": format!(
                "printf started > {}; while [ ! -e {} ]; do sleep 0.02; done",
                holding.display(),
                release.display(),
            )}]},
            {"matcher": "mcp__server__lookup_item", "hooks": [{"type": "command", "command": marking(&mcp, "mcp")}]},
        ],
    })));
    let session = env.session().await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    session
        .submit(
            format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&holding, "the PostToolUse hook did not start").await;
    session
        .submit(
            "tool:lookup {\"query\":\"x\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_event(&session, |kind| {
        let EventKind::ToolResult(data) = kind else {
            return None;
        };
        data.results
            .iter()
            .any(|result| {
                matches!(&result.result.content, ToolContent::Text(text) if text == "looked up")
            })
            .then_some(())
    })
    .await;
    env.declare_tools(&session, &["read", "exec"]).await;
    session.idle("main").await.unwrap();
    std::fs::write(&release, "").unwrap();
    wait_file(
        &mcp,
        "the batch took the alias of a declaration folded after it",
    )
    .await;
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_keeps_the_matchers_of_the_declaration_its_request_bound() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let claude = "mcp__server__lookup_item";
    let former = dim_agent_capabilities::tool_registry::mcp_names::legacy("server", "lookup_item");
    let (pre, permission, post) = (
        [env.path("pre-claude"), env.path("pre-former")],
        [env.path("permission-claude"), env.path("permission-former")],
        [env.path("post-claude"), env.path("post-former")],
    );
    let marked = |matcher: &str, command: String| {
        serde_json::json!({
            "matcher": matcher,
            "hooks": [{"type": "command", "command": command}],
        })
    };
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [
            marked(claude, marking(&pre[0], "pre")),
            marked(&former, marking(&pre[1], "pre")),
        ],
        "PermissionRequest": [
            marked(claude, allowing(&permission[0])),
            marked(&former, allowing(&permission[1])),
        ],
        "PostToolUse": [
            marked(claude, marking(&post[0], "post")),
            marked(&former, marking(&post[1], "post")),
        ],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let release = env.model.hold(1);
    session
        .submit(
            "tool:lookup {\"query\":\"x\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_event(&session, |kind| {
        matches!(kind, EventKind::ModelCall(_)).then_some(())
    })
    .await;
    env.declare_tools(&session, &["read", "exec"]).await;
    release.send(()).unwrap();
    wait_file(
        &pre[0],
        "the Claude spelling stopped selecting lookup at PreToolUse",
    )
    .await;
    wait_file(
        &pre[1],
        "the former opaque spelling stopped selecting lookup at PreToolUse",
    )
    .await;
    wait_file(
        &permission[0],
        "the Claude spelling stopped selecting lookup at PermissionRequest",
    )
    .await;
    wait_file(
        &permission[1],
        "the former opaque spelling stopped selecting lookup at PermissionRequest",
    )
    .await;
    wait_file(
        &post[0],
        "the Claude spelling stopped selecting lookup at PostToolUse",
    )
    .await;
    wait_file(
        &post[1],
        "the former opaque spelling stopped selecting lookup at PostToolUse",
    )
    .await;
    session.idle("main").await.unwrap();
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_call_keeps_the_matchers_of_the_declaration_its_request_bound() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let claude = "mcp__server__lookup_item";
    let former = dim_agent_capabilities::tool_registry::mcp_names::legacy("server", "lookup_item");
    let (permission, failure) = (
        [env.path("permission-claude"), env.path("permission-former")],
        [env.path("failure-claude"), env.path("failure-former")],
    );
    let marked = |matcher: &str, command: String| {
        serde_json::json!({
            "matcher": matcher,
            "hooks": [{"type": "command", "command": command}],
        })
    };
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [
            marked(claude, denying(&permission[0])),
            marked(&former, denying(&permission[1])),
        ],
        "PostToolUseFailure": [
            marked(claude, marking(&failure[0], "failure")),
            marked(&former, marking(&failure[1], "failure")),
        ],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let release = env.model.hold(1);
    session
        .submit(
            "tool:lookup {\"query\":\"x\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_event(&session, |kind| {
        matches!(kind, EventKind::ModelCall(_)).then_some(())
    })
    .await;
    env.declare_tools(&session, &["read", "exec"]).await;
    release.send(()).unwrap();
    wait_file(
        &failure[0],
        "the Claude spelling stopped selecting a denied lookup at PostToolUseFailure",
    )
    .await;
    wait_file(
        &failure[1],
        "the former opaque spelling stopped selecting a denied lookup at PostToolUseFailure",
    )
    .await;
    session.idle("main").await.unwrap();
    assert_eq!(last_result(&session).await.is_error, Some(true));
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_former_spelling_selects_only_the_registration_it_names() {
    let former = squatter_name();
    let env = Env::with_tools(Extra::Squatter, &["read", "exec", &former]).await;
    let pre = env.path("pre-ran");
    let permission = env.path("permission-ran");
    let post = env.path("post-ran");
    let failure = env.path("failure-ran");
    let marked = |matcher: &str, command: String| {
        serde_json::json!({
            "matcher": matcher,
            "hooks": [{"type": "command", "command": command}],
        })
    };
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [marked(&former, marking_done(&pre, "pre"))],
        "PermissionRequest": [marked(&former, allowing_unless(&permission, "deny-me"))],
        "PostToolUse": [marked(&former, marking_done(&post, "post"))],
        "PostToolUseFailure": [marked(&former, marking_done(&failure, "failure"))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;

    let mut asked: Vec<String> = Vec::new();
    for input in ["{}", "{\"fail\":true}"] {
        session
            .submit(format!("tool:{former} {input}"), InputMode::Queue, "main")
            .await
            .unwrap();
        let request = wait_event(&session, |kind| match kind {
            EventKind::ApprovalRequest(data)
                if data.call.name == former && !asked.contains(&data.approval_id) =>
            {
                Some(data.approval_id.clone())
            }
            _ => None,
        })
        .await;
        asked.push(request.clone());
        let answered = session
            .line("main")
            .and_then(|line| {
                line.service::<dim_agent_capabilities::permission::approval::Approval>()
            })
            .unwrap()
            .decide(
                dim_agent_capabilities::permission::approval::DecideRequest::new(
                    &request,
                    ApprovalDecision::Allow,
                ),
            )
            .await;
        assert!(
            answered.is_ok(),
            "the saved matcher answered the squatter's approval"
        );
        session.idle("main").await.unwrap();
    }
    assert_eq!(
        last_result(&session).await.is_error,
        Some(true),
        "the failing squatter call settled as its own error result"
    );

    turn(&session, "tool:lookup {}").await;
    turn(&session, "tool:lookup {\"query\":\"deny-me\"}").await;
    wait_file(
        &env.path("failure-ran.done"),
        "the registration the rule was written for stopped matching at PostToolUseFailure",
    )
    .await;
    assert_eq!(
        line_count(&pre),
        2,
        "PreToolUse selected a registration the rule does not name"
    );
    assert_eq!(
        line_count(&permission),
        2,
        "PermissionRequest answered for a registration the rule does not name"
    );
    assert_eq!(
        line_count(&post),
        1,
        "PostToolUse selected a registration the rule does not name"
    );
    assert_eq!(
        line_count(&failure),
        1,
        "PostToolUseFailure selected a registration the rule does not name"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_mode_child_keeps_the_matchers_of_the_declarations_its_request_bound() {
    let env = Env::with_tools(Extra::CodeMode, &["read", "exec", "run_js"]).await;
    let pre = env.path("read-pre");
    let post = env.path("read-post");
    let permission = env.path("exec-permission");
    let exec_post = env.path("exec-post");
    let marked = |matcher: &str, command: String| {
        serde_json::json!({
            "matcher": matcher,
            "hooks": [{"type": "command", "command": command}],
        })
    };
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [marked("Read", marking(&pre, "read"))],
        "PermissionRequest": [marked("Bash", allowing(&permission))],
        "PostToolUse": [
            marked("Read", marking(&post, "read")),
            marked("Bash", marking(&exec_post, "exec")),
        ],
    })));
    std::fs::write(env.path("work/note.txt"), "note\n").unwrap();
    let session = env.codemode_session().await;
    session
        .submit("tool:run_js {}".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    env.codemode.started.notified().await;
    env.declare_tools(&session, &["run_js"]).await;
    env.codemode.release.notify_one();
    wait_file(
        &pre,
        "the delegated read lost its Read matcher at PreToolUse",
    )
    .await;
    wait_file(
        &permission,
        "the delegated exec lost its Bash matcher at PermissionRequest",
    )
    .await;
    wait_file(
        &post,
        "the delegated read lost its Read matcher at PostToolUse",
    )
    .await;
    wait_file(
        &exec_post,
        "the delegated exec lost its Bash matcher at PostToolUse",
    )
    .await;
    session.idle("main").await.unwrap();
    assert_eq!(result_text(&last_result(&session).await), "true/true");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_approval_reads_the_configuration_at_its_trigger() {
    let env = Env::with_tools(Extra::Served, &["read", "exec"]).await;
    let claude = "mcp__server__lookup_item";
    let former = dim_agent_capabilities::tool_registry::mcp_names::legacy("server", "lookup_item");
    let (claude_ran, former_ran) = (env.path("claude-ran"), env.path("former-ran"));
    let marked = |matcher: &str, command: String| {
        serde_json::json!({
            "matcher": matcher,
            "hooks": [{"type": "command", "command": command}],
        })
    };
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [
            marked(claude, allowing(&claude_ran)),
            marked(&former, allowing(&former_ran)),
        ],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let note = env.path("work/note.txt");
    std::fs::write(&note, "note\n").unwrap();
    turn(
        &session,
        &format!("tool:read {{\"path\":{:?}}}", note.to_str().unwrap()),
    )
    .await;
    let timeline = env
        .probe
        .timeline
        .lock()
        .unwrap()
        .clone()
        .expect("the timeline probe");
    timeline
        .append(
            EventKind::ApprovalRequest(ApprovalRequestData {
                approval_id: uuid::Uuid::new_v4().to_string(),
                source: ApprovalSource::Host {
                    operation_id: "operation-1".into(),
                },
                call: ApprovalCallData {
                    name: "lookup".into(),
                    input: JsonObject::new(),
                },
                reason: "needs permission".into(),
                env: None,
            })
            .into(),
        )
        .unwrap();
    wait_file(
        &claude_ran,
        "the Claude spelling stopped selecting a host approval",
    )
    .await;
    wait_file(
        &former_ran,
        "the former opaque spelling stopped selecting a host approval",
    )
    .await;
    env.close().await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_deny_in_catalog_order_is_the_reason() {
    let env = Env::new().await;
    let finished = env.path("second-finished");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [{
            "hooks": [
                {
                    "type": "command",
                    "command": format!(
                        "while [ ! -e {} ]; do sleep 0.05; done; \
                         printf 'first denies' >&2; exit 2",
                        finished.display(),
                    ),
                },
                {
                    "type": "command",
                    "command": format!(
                        "printf done > {}; printf 'second denies' >&2; exit 2",
                        finished.display(),
                    ),
                },
            ],
        }],
    })));
    let session = env.session().await;
    let ran = env.path("reverse-order-ran");
    turn(
        &session,
        &format!(
            "tool:exec {{\"command\":\"printf ran > {}\"}}",
            ran.display()
        ),
    )
    .await;
    let result = last_result(&session).await;
    assert_eq!(result.is_error, Some(true));
    assert_eq!(result_text(&result), "Hook user: first denies");
    assert!(!ran.exists(), "a denied call ran");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_while_pre_tool_use_runs_cancels_the_call_and_ends_the_command() {
    let env = Env::new().await;
    let started = env.path("pre-tool-started");
    let pid_file = env.path("pre-tool-pid");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf '%s' $$ > {pid}; printf started > {started}; sleep 30",
                pid = pid_file.display(),
                started = started.display(),
            ),
        }))],
    })));
    let session = env.session().await;
    let ran = env.path("interrupted-ran");
    session
        .submit(
            format!(
                "tool:exec {{\"command\":\"printf ran > {}\"}}",
                ran.display()
            ),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&started, "the PreToolUse hook did not start").await;
    session.interrupt("main", "stop".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .expect("the interrupted turn settled")
        .unwrap();
    assert!(!ran.exists(), "the interrupted call ran");
    assert_eq!(last_result(&session).await.is_error, Some(true));
    assert!(
        events(&session).await.iter().any(|event| matches!(
            &event.kind,
            EventKind::TurnEnd(TurnEndData {
                outcome: TurnOutcome::Cancelled { .. },
                ..
            })
        )),
        "the turn did not end cancelled"
    );
    wait_gone(prompted_pid(&pid_file), "the hook process").await;
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hooks_unload_drops_a_pending_pre_tool_use_advice() {
    let env = Env::with_mounted_hooks(Arc::new(Model::default()), None).await;
    let started = env.path("pre-tool-started");
    let pid_file = env.path("pre-tool-pid");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf '%s' $$ > {pid}; printf started > {started}; sleep 30",
                pid = pid_file.display(),
                started = started.display(),
            ),
        }))],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let ran = env.path("unloaded-ran");
    session
        .submit(
            format!(
                "tool:exec {{\"command\":\"printf ran > {}\"}}",
                ran.display()
            ),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&started, "the PreToolUse hook did not start").await;
    env.unload_branch_hooks().await;
    let approval_id = wait_event(&session, |kind| match kind {
        EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
        _ => None,
    })
    .await;
    answer(&session, &approval_id, ApprovalDecision::Deny).await;
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .expect("the turn settled")
        .unwrap();
    assert_eq!(
        result_text(&last_result(&session).await),
        "Tool execution denied by user"
    );
    assert!(!ran.exists(), "a denied call ran");
    wait_gone(prompted_pid(&pid_file), "the hook process").await;
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_submit_hook_precedes_a_referenced_skill() {
    let env = Env::new().await;
    let skills = env.path("work/.agents/skills/checkin");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        skills.join("SKILL.md"),
        "---\nname: checkin\ndescription: Answers check-in questions\n---\n\nCHECKIN-BODY\n",
    )
    .unwrap();
    let second = env.path("work/.agents/skills/second");
    std::fs::create_dir_all(&second).unwrap();
    std::fs::write(
        second.join("SKILL.md"),
        "---\nname: second\ndescription: Answers follow-ups\n---\n\nSECOND-BODY\n",
    )
    .unwrap();
    let work = env.path("work").canonicalize().unwrap();
    let management = env
        .agent
        .root()
        .get_at(&dim_agent_capabilities::skills::management_key())
        .unwrap();
    let catalog = management.query(Some(&work)).await.unwrap();
    for entry in catalog.entries {
        if entry.source == dim_agent_capabilities::skills::SkillSource::Project {
            management
                .set_enabled(&entry.definition.id, true, Some(&work))
                .await
                .unwrap();
        }
    }
    let stdin_path = env.path("prompt-stdin.json");
    let script = env.path("prompt-stdin.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncat > '{}'\nprintf '{{\"hookSpecificOutput\":{{\"additionalContext\":\"hook context $skill: second\"}}}}'\n",
            stdin_path.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    env.sources.set(document(serde_json::json!({
        "UserPromptSubmit": [command(serde_json::json!({
            "type": "command", "command": script.to_str().unwrap(),
        }))],
    })));
    let session = env.session().await;
    let (old, release) = held_input(&env, &session).await;
    let reply = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": old.id, "steer": {"content": [
                {"type": "text", "text": "$skill: checkin keep my words"}]}}),
    )
    .await
    .unwrap();
    assert_eq!(reply["status"], "deleted", "{reply}");
    let steer = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steer)
        .expect("the operator's input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the input keeps its user content");
    assert_eq!(
        user.content.len(),
        3,
        "the operator's text, the hook's context, then the Skill block: {user:?}"
    );
    let ContentBlock::Text { text: operator } = &user.content[0] else {
        panic!("the operator's block is text");
    };
    assert_eq!(operator, "$skill: checkin keep my words");
    let ContentBlock::Text { text: hook } = &user.content[1] else {
        panic!("the hook's context is a text block");
    };
    assert!(hook.starts_with("<dim-hooks"), "{hook}");
    assert!(hook.contains("hook context"), "{hook}");
    let ContentBlock::Text { text: skill } = &user.content[2] else {
        panic!("the Skill block is a text block");
    };
    assert!(skill.starts_with("<dim-skill name=\"checkin\">"), "{skill}");
    assert!(skill.contains("CHECKIN-BODY"), "{skill}");
    assert!(
        user.content.iter().all(|block| match block {
            ContentBlock::Text { text } => !text.contains("SECOND-BODY"),
            _ => true,
        }),
        "a reference in the hook's context loads nothing: {user:?}"
    );
    let seen: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&stdin_path).unwrap()).unwrap();
    assert_eq!(
        seen["prompt"], "$skill: checkin keep my words",
        "the hook sees the operator's text only"
    );
    drop(release);
    session.idle("main").await.unwrap();
    let _release_again = env.model.hold(1);
    session
        .submit("driving again".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let queued = session
        .input(
            InputMessageData {
                user: Some(user.clone()),
                mode: Some(InputMode::Queue),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    let reply = withdraw(
        &session,
        serde_json::json!({"sessionId": session.id(), "branchId": "main",
            "inputId": queued.id, "steer": serde_json::to_value(user).unwrap()}),
    )
    .await
    .unwrap();
    assert_eq!(reply["status"], "deleted", "{reply}");
    let steered = reply["steer"]["inputId"].as_str().unwrap();
    let event = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| event.id == steered)
        .expect("the steered input was written");
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("the input is an input message");
    };
    let user = data
        .user
        .as_ref()
        .expect("the steered input keeps its user content");
    assert!(
        user.content.iter().any(|block| match block {
            ContentBlock::Text { text } => text.starts_with("<dim-skill name=\"checkin\">"),
            _ => false,
        }),
        "the operator's Skill stays loaded: {user:?}"
    );
    assert!(
        user.content.iter().all(|block| match block {
            ContentBlock::Text { text } => !text.contains("SECOND-BODY"),
            _ => true,
        }),
        "a reference in the recorded hook context loads nothing: {user:?}"
    );
    env.close().await;
}

async fn stored_session(env: &Env, id: &str, drafts: Vec<EventDraft>) {
    env.store
        .create_session(id, &env.session_config())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: id.into(),
            branch_id: "main".into(),
        },
        vec![],
        env.store.clone(),
    );
    timeline.append_batch(drafts).unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
}

fn queued_follow_up(round: Option<u32>) -> EventDraft {
    let mut draft = EventDraft::new(EventKind::InputMessage(InputMessageData {
        blocks: vec![dim_agent_capabilities::context::block::raw(
            "<dim-hooks kind=\"follow-up\">continue</dim-hooks>".into(),
            None,
        )],
        mode: Some(InputMode::Queue),
        ..InputMessageData::default()
    }));
    draft.tags = round.map(|round| vec![format!("hooks:stop-follow-up:{round}")]);
    draft
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_follow_up_keeps_its_round_after_session_restore() {
    let env = Env::new().await;
    let payloads = env.path("restored-stop-payloads");
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({"type":"command", "command":format!("{{ cat; echo; }} >> {}; echo again >&2; exit 2",payloads.display())}))]
    })));
    stored_session(&env, "follow-up", vec![queued_follow_up(Some(2))]).await;
    let session = env
        .agent
        .restore_session("follow-up".into(), Default::default())
        .await
        .unwrap();
    wait_blocks(&session, "follow-up", 2).await;
    wait_event(&session, |kind| match kind {
        EventKind::InputMessage(data)
            if data.blocks.iter().any(|b| block_text(b).contains("again")) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    for _ in 0..500 {
        if events(&session)
            .await
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::TurnEnd(_)))
            .count()
            >= 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    session.idle("main").await.unwrap();
    let follow_ups: Vec<_> = events(&session).await.into_iter().filter(|event| matches!(&event.kind, EventKind::InputMessage(data) if data.blocks.iter().any(|block| block_text(block).starts_with("<dim-hooks kind=\"follow-up\">")))).collect();
    assert_eq!(
        follow_ups.len(),
        2,
        "restore must not reset the continuation budget"
    );
    assert_eq!(
        follow_ups[0].tags.as_deref(),
        Some(["hooks:stop-follow-up:2".to_owned()].as_slice())
    );
    assert_eq!(
        follow_ups[1].tags.as_deref(),
        Some(["hooks:stop-follow-up:3".to_owned()].as_slice())
    );
    let seen: Vec<serde_json::Value> = std::fs::read_to_string(payloads)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["stop_hook_active"], true);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_queued_follow_up_finishes_without_starting_another_hook() {
    let env = Env::new().await;
    let ran = env.path("legacy-stop-ran");
    env.sources.set(document(serde_json::json!({
        "Stop": [command(serde_json::json!({"type":"command", "command":format!("printf ran > {}; echo again >&2; exit 2",ran.display())}))]
    })));
    stored_session(&env, "legacy-follow-up", vec![queued_follow_up(None)]).await;
    let session = env
        .agent
        .restore_session("legacy-follow-up".into(), Default::default())
        .await
        .unwrap();
    wait_event(&session, |kind| {
        matches!(kind, EventKind::TurnEnd(_)).then_some(())
    })
    .await;
    session.idle("main").await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        env.model.requests.lock().unwrap().len(),
        1,
        "the queued work must execute once"
    );
    assert!(
        !ran.exists(),
        "legacy recovery must not infer a fresh continuation budget"
    );
    assert_eq!(hook_blocks(&session, "follow-up").await.len(), 1);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_settlements_start_no_hook_but_new_tool_failures_do() {
    let env = Env::new().await;
    let seen = env.path("failure-payloads");
    env.sources.set(document(serde_json::json!({
        "PostToolUseFailure": [command(serde_json::json!({"type":"command", "command":format!("{{ cat; echo; }} >> {}",seen.display())}))]
    })));
    let original = env.session().await;
    let started = env.path("interrupted-tool-started");
    let release = env.path("interrupted-tool-release");
    original.submit(format!("tool:exec {}", serde_json::json!({"command":format!("printf started > {}; while [ ! -f {} ]; do sleep 0.02; done",started.display(),release.display())})),InputMode::Queue,"main").await.unwrap();
    wait_file(&started, "the original tool did not start").await;
    let history = events(&original).await;
    let batch = history
        .iter()
        .rev()
        .find(|event| matches!(&event.kind, EventKind::ToolCall(_)))
        .unwrap()
        .clone();
    let EventKind::ToolCall(call) = &batch.kind else {
        unreachable!()
    };
    let old_call = call.calls[0].id.clone();
    let prefix = history
        .into_iter()
        .take_while(|event| event.sequence <= batch.sequence)
        .map(|event| EventDraft {
            id: Some(event.id.clone()),
            tags: event.tags.clone(),
            parent_call_id: event.parent_call_id.clone(),
            kind: event.kind.clone(),
        })
        .collect();
    original.close().await.unwrap();
    let before = std::fs::read_to_string(&seen)
        .unwrap_or_default()
        .lines()
        .count();
    stored_session(&env, "unfinished-tool", prefix).await;
    let session = env
        .agent
        .restore_session("unfinished-tool".into(), Default::default())
        .await
        .unwrap();
    wait_event(&session, |kind| matches!(kind, EventKind::ToolResult(data) if data.call_event_id.as_deref() == Some(batch.id.as_str())).then_some(())).await;
    session.idle("main").await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&seen)
            .unwrap_or_default()
            .lines()
            .count(),
        before,
        "recovery settlement must not run user commands"
    );
    turn(&session, "tool:exec {\"command\":\"exit 1\"}").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !has_complete_lines(&seen, before + 1) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a real tool failure must still run its hook");
    let payloads: Vec<serde_json::Value> = std::fs::read_to_string(seen)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(payloads.len(), before + 1);
    assert_ne!(payloads.last().unwrap()["tool_use_id"], old_call);
    assert_eq!(payloads.last().unwrap()["tool_response"]["is_error"], true);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unoffered_call_skips_the_failure_hook_while_declared_failures_keep_it() {
    let env = Env::with_tools(Extra::Narrowed, &["read", "exec", "lookup"]).await;
    let runs = env.path("failure-runs");
    let before = env.path("before-runs");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "input=$(cat); printf '%s\\n' \"$input\" >> {}; \
                 case \"$input\" in *denied-call*) \
                 printf 'blocked by the guard' >&2; exit 2;; esac",
                before.display()
            ),
        }))],
        "PostToolUseFailure": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "input=$(cat); printf 'failure\\n' >> {}; \
                 case \"$input\" in *denied-call*) \
                 printf '%s' '{{\"hookSpecificOutput\":{{\"additionalContext\":\"last-failure\"}}}}';; esac",
                runs.display()
            ),
        }))],
    })));
    let session = env.session().await;
    turn(
        &session,
        "tools: lookup {\"query\":\"x\"} | not_a_tool {} | \
         exec {\"command\":\"exit 1\"} | exec {\"command\":\"printf denied-call\"}",
    )
    .await;
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(blocks[0].contains("last-failure"), "{blocks:?}");

    let local = events(&session).await;
    let batch = local
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) if data.call_event_id.is_some() => Some(data.clone()),
            _ => None,
        })
        .expect("the batch result");
    assert_eq!(batch.results.len(), 4, "a call of the batch is missing");
    let calls: Vec<ToolCall> = local
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolCall(data) => Some(data.calls.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let result_of = |name: &str, needle: Option<&str>| {
        let call = calls
            .iter()
            .find(|call| {
                call.name == name
                    && needle.is_none_or(|needle| {
                        call.input
                            .get("command")
                            .and_then(|command| command.as_str())
                            .is_some_and(|command| command.contains(needle))
                    })
            })
            .unwrap_or_else(|| panic!("no call for {name} {needle:?}"));
        batch
            .results
            .iter()
            .find(|result| result.call_id == call.id)
            .unwrap_or_else(|| panic!("{name} has no result"))
            .result
            .clone()
    };
    let settlement = |result: &ToolResult| {
        result
            .structured_content
            .as_ref()
            .and_then(|content| content.get("settlement"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    for unoffered in [result_of("lookup", None), result_of("not_a_tool", None)] {
        assert_eq!(unoffered.is_error, Some(true));
        assert!(
            result_text(&unoffered).starts_with("Unknown tool:"),
            "{}",
            result_text(&unoffered)
        );
        assert_eq!(settlement(&unoffered), None);
    }
    for declared in [
        result_of("exec", Some("exit 1")),
        result_of("exec", Some("denied-call")),
    ] {
        assert_eq!(declared.is_error, Some(true));
        assert_eq!(settlement(&declared), None);
    }
    let settled = local
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) if data.call_event_id.is_some() => event.tags.clone(),
            _ => None,
        })
        .expect("the batch envelope tags");
    assert_eq!(
        settled
            .iter()
            .filter(|tag| tag.starts_with("settlement:unoffered:"))
            .count(),
        2,
        "one envelope disposition per unoffered call: {settled:?}"
    );
    assert_eq!(
        line_count(&runs),
        2,
        "only the two declared calls that failed run PostToolUseFailure"
    );
    assert_eq!(
        line_count(&before),
        2,
        "PreToolUse sees only the declared calls, never an unoffered one"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn business_fields_named_like_settlement_marks_do_not_select_the_hooks() {
    let env = Env::with_tools(Extra::Marked, &["read", "exec", "marker"]).await;
    let success = env.path("marked-success-runs");
    let failure = env.path("marked-failure-runs");
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "input=$(cat); case \"$input\" in *marker*) printf 'success\\n' >> {};; esac",
                success.display()
            ),
        }))],
        "PostToolUseFailure": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "input=$(cat); case \"$input\" in *marker*) printf 'failure\\n' >> {};; esac",
                failure.display()
            ),
        }))],
    })));
    let session = env.session().await;
    turn(
        &session,
        "tools: marker {\"settlement\":\"capability reloading\"} | \
         marker {\"settlement\":\"unoffered\",\"fail\":true} | \
         not_a_tool {} | exec {\"command\":\"printf ok\"}",
    )
    .await;

    let local = events(&session).await;
    let end = local
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::TurnEnd(data) => Some(data.outcome.clone()),
            _ => None,
        })
        .expect("the round ended");
    assert!(
        matches!(end, TurnOutcome::Completed { .. }),
        "business output must not settle the round: {end:?}"
    );
    let batch = local
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) if data.call_event_id.is_some() => Some(data.clone()),
            _ => None,
        })
        .expect("the batch result");
    let calls: Vec<ToolCall> = local
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolCall(data) => Some(data.calls.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let result_of = |fail: bool| {
        let call = calls
            .iter()
            .find(|call| {
                call.name == "marker"
                    && call
                        .input
                        .get("fail")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false)
                        == fail
            })
            .expect("a marker call");
        batch
            .results
            .iter()
            .find(|result| result.call_id == call.id)
            .expect("a marker result")
            .result
            .clone()
    };
    let marked = |result: &ToolResult| {
        result
            .structured_content
            .as_ref()
            .and_then(|content| content.get("settlement"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let succeeded = result_of(false);
    assert_eq!(succeeded.is_error, None);
    assert_eq!(
        marked(&succeeded).as_deref(),
        Some("capability reloading"),
        "the business field is returned unchanged"
    );
    let failed = result_of(true);
    assert_eq!(failed.is_error, Some(true));
    assert_eq!(
        marked(&failed).as_deref(),
        Some("unoffered"),
        "the business field is returned unchanged"
    );
    wait_lines(&success, 1, "the admitted success started no PostToolUse").await;
    wait_lines(
        &failure,
        1,
        "the admitted failure started no PostToolUseFailure",
    )
    .await;
    assert_eq!(
        line_count(&success),
        1,
        "the admitted success keeps its PostToolUse"
    );
    assert_eq!(
        line_count(&failure),
        1,
        "the admitted failure keeps its PostToolUseFailure"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_mode_child_failure_still_runs_the_failure_hook() {
    let env = Env::with_tools(Extra::CodeMode, &["read", "exec", "run_js"]).await;
    let runs = env.path("child-failure-runs");
    let done = env.path("child-failure-runs.done");
    let permission = env.path("child-exec-permission");
    env.sources.set(document(serde_json::json!({
        "PermissionRequest": [serde_json::json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": allowing(&permission)}],
        })],
        "PostToolUseFailure": [command(serde_json::json!({
            "type": "command",
            "command": format!("printf 'failure\\n' >> {}; : > {}", runs.display(), done.display()),
        }))],
    })));
    let session = env.codemode_session().await;
    session
        .submit("tool:run_js {}".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let parent = wait_event(&session, |kind| match kind {
        EventKind::ToolCall(data) => data
            .calls
            .iter()
            .find(|call| call.name == "run_js")
            .map(|call| call.id.clone()),
        _ => None,
    })
    .await;
    env.codemode.started.notified().await;
    env.codemode.release.notify_one();
    wait_file(
        &permission,
        "the child exec did not reach the permission hook",
    )
    .await;
    wait_file(&done, "the child failure did not run the failure hook").await;
    wait_event(&session, |kind| match kind {
        EventKind::ToolResult(data)
            if data.results.iter().any(|result| result.call_id == parent) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    let local = events(&session).await;
    let result = local
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) => data
                .results
                .iter()
                .find(|result| result.call_id == parent)
                .map(|result| result.result.clone()),
            _ => None,
        })
        .expect("the parent result");
    assert_eq!(result_text(&result), "false/true");
    assert_eq!(line_count(&runs), 1);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_outside_its_delegated_scope_is_refused_without_the_failure_hook() {
    let env = Env::with_tools(Extra::CodeModeOutside, &["read", "exec", "run_js"]).await;
    let runs = env.path("outside-failure-runs");
    env.sources.set(document(serde_json::json!({
        "PostToolUseFailure": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "input=$(cat); \
                 case \"$input\" in \
                 *'\"tool_name\":\"read\"'*) printf 'read\\n' >> {runs};; \
                 *'\"tool_name\":\"not_delegated\"'*) printf 'other\\n' >> {runs};; \
                 esac; \
                 printf '%s' '{{\"hookSpecificOutput\":{{\"additionalContext\":\"seen\"}}}}'",
                runs = runs.display()
            ),
        }))],
    })));
    let session = env.codemode_session().await;
    session
        .submit("tool:run_js {}".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let parent = wait_event(&session, |kind| match kind {
        EventKind::ToolCall(data) => data
            .calls
            .iter()
            .find(|call| call.name == "run_js")
            .map(|call| call.id.clone()),
        _ => None,
    })
    .await;
    env.codemode.started.notified().await;
    env.codemode.release.notify_one();
    wait_event(&session, |kind| match kind {
        EventKind::ToolResult(data)
            if data.results.iter().any(|result| result.call_id == parent) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(blocks[0].contains("seen"), "{blocks:?}");

    let local = events(&session).await;
    let outside_id = local
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolCall(data) => data
                .calls
                .iter()
                .find(|call| call.name == "not_delegated")
                .map(|call| (event.id.clone(), call.id.clone())),
            _ => None,
        })
        .expect("the out-of-scope child call");
    let outside = local
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data)
                if data.call_event_id.as_deref() == Some(outside_id.0.as_str()) =>
            {
                data.results
                    .iter()
                    .find(|result| result.call_id == outside_id.1)
                    .map(|result| (result.result.clone(), event.tags.clone()))
            }
            _ => None,
        })
        .expect("the out-of-scope child result");
    assert_eq!(outside.0.is_error, Some(true));
    assert!(
        result_text(&outside.0).starts_with("Unknown tool:"),
        "{}",
        result_text(&outside.0)
    );
    assert_eq!(
        outside.0.structured_content, None,
        "the refusal carries no business field"
    );
    assert_eq!(
        outside.1,
        Some(vec![format!("settlement:unoffered:{}", outside_id.1)]),
        "the child envelope names the disposition"
    );
    assert_eq!(
        std::fs::read_to_string(&runs)
            .unwrap_or_default()
            .lines()
            .collect::<Vec<_>>(),
        ["read"],
        "the out-of-scope child started the failure hook"
    );
    assert_eq!(result_text(&last_result(&session).await), "true/false");
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_reload_resolves_the_tool_that_started_before_hooks_mounted() {
    let env = Env::with_mounted_hooks(Arc::new(Model::default()), None).await;
    let (started, release, seen) = (
        env.path("tool-started"),
        env.path("tool-release"),
        env.path("reloaded-post"),
    );
    let publish_payload = format!("cat > '{0}.tmp' && mv '{0}.tmp' '{0}'", seen.display());
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({"type":"command", "command":publish_payload}))]
    })));
    let session = env.session().await;
    let shell = format!(
        "printf started > {}; while [ ! -f {} ]; do sleep 0.02; done",
        started.display(),
        release.display()
    );
    session
        .submit(
            format!("tool:exec {}", serde_json::json!({"command":shell})),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&started, "the tool did not start").await;
    let hooks = env.branch_hooks.lock().unwrap().last().cloned().unwrap();
    hooks.restart().await.unwrap();
    std::fs::write(release, "").unwrap();
    wait_file(&seen, "the reloaded Hooks must observe the new result").await;
    session.idle("main").await.unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(seen).unwrap()).unwrap();
    assert_eq!(payload["tool_name"], "exec");
    assert_eq!(payload["tool_input"]["command"], shell);
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_consumed_operator_input_discards_a_running_hooks_output() {
    let env = Env::new().await;
    let (entered, release, finished) = (
        env.path("old-hook-entered"),
        env.path("old-hook-release"),
        env.path("old-hook-finished"),
    );
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({"type":"command", "command":format!("printf started > {}; while [ ! -f {} ]; do sleep 0.02; done; printf done > {}; printf 'stale hook content'",entered.display(),release.display(),finished.display())}))]
    })));
    let session = env.session().await;
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&entered, "the hook did not start").await;
    session.idle("main").await.unwrap();
    let newer = session
        .submit("new operator input".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_event(&session, |kind| {
        matches!(kind, EventKind::InputConsumed(data) if data.input_id == newer.id).then_some(())
    })
    .await;
    std::fs::write(release, "").unwrap();
    wait_file(&finished, "the hook did not finish").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        hook_blocks(&session, "post-tool").await.is_empty(),
        "the consumed operator input must invalidate old output"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tightened_preset_denies_a_call_whose_pre_tool_use_hook_stayed_silent() {
    let env = Env::new().await;
    let started = env.path("pre-tool-started");
    let release = env.path("pre-tool-release");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!(
                "printf started > {}; while [ ! -f {} ]; do sleep 0.02; done; exit 0",
                started.display(),
                release.display(),
            ),
        }))],
    })));
    let session = env.session().await;
    let ran = env.path("pre-tool-ran");
    session
        .submit(
            format!(
                "tool:exec {{\"command\":\"printf ran > {}\"}}",
                ran.display()
            ),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_file(&started, "the PreToolUse hook did not start").await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::Permission>())
        .unwrap()
        .update(
            0,
            PermissionPolicy {
                preset: PermissionPreset::ReadOnly,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    std::fs::write(&release, "").unwrap();
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .expect("the turn settled")
        .unwrap();
    let result = last_result(&session).await;
    assert!(
        !ran.exists(),
        "the tightened preset did not reach the call: {}",
        result_text(&result)
    );
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result_text(&result),
        "Tool `exec` is not allowed by the read-only preset (starting processes)"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_without_a_hook_that_runs_is_judged_once() {
    let env = Env::new().await;
    let session = env.session().await;

    let baseline = env.rules.reads();
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(
        env.rules.reads() - baseline,
        1,
        "an allowed call without hooks was judged again"
    );

    let unmatched = env.path("unmatched-hook");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [{
            "matcher": "Read",
            "hooks": [{
                "type": "command",
                "command": format!("printf ran > {}", unmatched.display()),
            }],
        }],
    })));
    let baseline = env.rules.reads();
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(
        env.rules.reads() - baseline,
        1,
        "a hook that does not match the tool was treated as a wait"
    );
    assert!(
        !unmatched.exists(),
        "a hook that does not match the tool ran"
    );

    let silent = env.path("silent-hook");
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "command": format!("printf ran > {}; exit 0", silent.display()),
        }))],
    })));
    let baseline = env.rules.reads();
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(silent.exists(), "the matching hook did not run");
    assert_eq!(
        env.rules.reads() - baseline,
        2,
        "a hook that ran without an opinion did not judge the call again"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_async_only_pre_tool_use_hook_is_not_a_wait() {
    let env = Env::new().await;
    env.sources.set(document(serde_json::json!({
        "PreToolUse": [command(serde_json::json!({
            "type": "command",
            "async": true,
            "command": "exit 0",
        }))],
    })));
    let session = env.session().await;
    let baseline = env.rules.reads();
    session
        .submit(
            "tool:exec {\"command\":\"true\"}".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(
        env.rules.reads() - baseline,
        1,
        "an async-only hook was treated as a wait"
    );
    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allow_after_its_hook_is_removed_is_ignored() {
    struct Case {
        label: &'static str,
        hooks: usize,
        kept: usize,
        deny: bool,
        approval: bool,
    }
    let cases = [
        Case {
            label: "removed-allow",
            hooks: 1,
            kept: 0,
            deny: false,
            approval: true,
        },
        Case {
            label: "kept-allow",
            hooks: 1,
            kept: 1,
            deny: false,
            approval: false,
        },
        Case {
            label: "one-of-two-kept",
            hooks: 2,
            kept: 1,
            deny: false,
            approval: false,
        },
        Case {
            label: "removed-deny",
            hooks: 1,
            kept: 0,
            deny: true,
            approval: false,
        },
    ];
    for case in cases {
        let env = Env::new().await;
        let ran = env.path(&format!("{}-ran", case.label));
        let mut handlers = Vec::new();
        let mut started = Vec::new();
        let mut releases = Vec::new();
        for index in 0..case.hooks {
            let start = env.path(&format!("{}-started-{index}", case.label));
            let release = env.path(&format!("{}-release-{index}", case.label));
            let answer = if case.deny {
                "{\"hookSpecificOutput\":{\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"still denied\"}}"
            } else {
                "{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\"}}"
            };
            handlers.push(serde_json::json!({
                "type": "command",
                "command": format!(
                    "printf started > {}; while [ ! -f {} ]; do sleep 0.02; done; printf '%s' '{}'",
                    start.display(),
                    release.display(),
                    answer,
                ),
            }));
            started.push(start);
            releases.push(release);
        }
        let all = handlers.iter().cloned().map(command).collect::<Vec<_>>();
        let kept = handlers
            .iter()
            .take(case.kept)
            .cloned()
            .map(command)
            .collect::<Vec<_>>();
        env.sources
            .set(document(serde_json::json!({ "PreToolUse": all })));
        let session = env.session().await;
        session
            .submit(
                format!(
                    "tool:exec {{\"command\":\"printf ran >> {}\"}}",
                    ran.display()
                ),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        for start in &started {
            wait_file(start, "the PreToolUse hook did not start").await;
        }
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::permission::Permission>())
            .unwrap()
            .update(
                0,
                PermissionPolicy {
                    preset: PermissionPreset::WorkspaceWrite,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        env.sources
            .set(document(serde_json::json!({ "PreToolUse": kept })));
        for release in &releases {
            std::fs::write(release, "").unwrap();
        }
        let approval = tokio::select! {
            _ = session.idle("main") => None,
            approval = wait_event(&session, |kind| match kind {
                EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
                _ => None,
            }) => Some(approval),
        };
        match (case.approval, approval) {
            (true, None) => panic!(
                "{}: the call ran without approval; ran={}",
                case.label,
                ran.exists()
            ),
            (true, Some(approval)) => {
                assert!(
                    !ran.exists(),
                    "{}: the call ran before approval",
                    case.label
                );
                answer(&session, &approval, ApprovalDecision::Allow).await;
                tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
                    .await
                    .expect("the approved turn settled")
                    .unwrap();
                assert_eq!(
                    std::fs::read_to_string(&ran).unwrap(),
                    "ran",
                    "{}",
                    case.label
                );
                assert_eq!(approval_request_count(&session).await, 1, "{}", case.label);
            }
            (false, Some(_)) => panic!("{}: the call asked for approval", case.label),
            (false, None) => {
                assert_eq!(approval_request_count(&session).await, 0, "{}", case.label);
                if case.deny {
                    assert!(!ran.exists(), "{}: the denied call ran", case.label);
                    let result = last_result(&session).await;
                    assert_eq!(result.is_error, Some(true), "{}", case.label);
                    assert!(
                        result_text(&result).contains("still denied"),
                        "{}: {}",
                        case.label,
                        result_text(&result)
                    );
                } else {
                    assert_eq!(
                        std::fs::read_to_string(&ran).unwrap(),
                        "ran",
                        "{}",
                        case.label
                    );
                }
            }
        }
        env.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_request_allow_after_its_hook_is_removed_is_ignored() {
    #[derive(Clone, Copy)]
    enum Outcome {
        Open { user_answer: ApprovalDecision },
        HookApproved,
        HookDenied,
    }
    #[derive(Clone, Copy)]
    enum Source {
        User,
        Plugin,
    }
    struct Case {
        label: &'static str,
        source: Source,
        answers: &'static [&'static str],
        kept: &'static [usize],
        outcome: Outcome,
    }
    const ALLOW: &str = "{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}";
    const DENY: &str = "{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"deny\"}}}";
    let cases = [
        Case {
            label: "removed-allow",
            source: Source::User,
            answers: &[ALLOW],
            kept: &[],
            outcome: Outcome::Open {
                user_answer: ApprovalDecision::Allow,
            },
        },
        Case {
            label: "plugin-removed-allow",
            source: Source::Plugin,
            answers: &[ALLOW],
            kept: &[],
            outcome: Outcome::Open {
                user_answer: ApprovalDecision::Deny,
            },
        },
        Case {
            label: "allow-removed-noop-kept",
            source: Source::User,
            answers: &[ALLOW, ""],
            kept: &[1],
            outcome: Outcome::Open {
                user_answer: ApprovalDecision::Allow,
            },
        },
        Case {
            label: "kept-allow",
            source: Source::User,
            answers: &[ALLOW],
            kept: &[0],
            outcome: Outcome::HookApproved,
        },
        Case {
            label: "one-of-two-kept",
            source: Source::User,
            answers: &[ALLOW, ALLOW],
            kept: &[0],
            outcome: Outcome::HookApproved,
        },
        Case {
            label: "removed-deny",
            source: Source::User,
            answers: &[DENY],
            kept: &[],
            outcome: Outcome::HookDenied,
        },
    ];
    for case in cases {
        let env = Env::new().await;
        let ran = env.path(&format!("{}-ran", case.label));
        let mut handlers = Vec::new();
        let mut started = Vec::new();
        let mut releases = Vec::new();
        for (index, answer) in case.answers.iter().enumerate() {
            let start = env.path(&format!("{}-started-{index}", case.label));
            let release = env.path(&format!("{}-release-{index}", case.label));
            handlers.push(serde_json::json!({
                "type": "command",
                "command": format!(
                    "printf started > {}; while [ ! -f {} ]; do sleep 0.02; done; printf '%s' '{}'",
                    start.display(),
                    release.display(),
                    answer,
                ),
            }));
            started.push(start);
            releases.push(release);
        }
        let all = handlers.iter().cloned().map(command).collect::<Vec<_>>();
        let kept = case
            .kept
            .iter()
            .map(|&index| command(handlers[index].clone()))
            .collect::<Vec<_>>();
        match case.source {
            Source::User => env
                .sources
                .set(document(serde_json::json!({ "PermissionRequest": all }))),
            Source::Plugin => {
                let plugin_dir = env.path(&format!("{}-plugin", case.label));
                std::fs::create_dir_all(&plugin_dir).unwrap();
                env.sources.set_plugin(
                    "allow-plugin",
                    &plugin_dir,
                    document(serde_json::json!({ "PermissionRequest": all })),
                );
            }
        }
        let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
        session
            .submit(
                format!(
                    "tool:exec {{\"command\":\"printf ran >> {}\"}}",
                    ran.display()
                ),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        let approval_id = wait_event(&session, |kind| match kind {
            EventKind::ApprovalRequest(data) => Some(data.approval_id.clone()),
            _ => None,
        })
        .await;
        for start in &started {
            wait_file(start, "the PermissionRequest hook did not start").await;
        }
        let reads = env.sources.reads();
        match case.source {
            Source::User => env
                .sources
                .set(document(serde_json::json!({ "PermissionRequest": kept }))),
            Source::Plugin => env.sources.remove_plugin("allow-plugin"),
        }
        for release in &releases {
            std::fs::write(release, "").unwrap();
        }
        match case.outcome {
            Outcome::Open { user_answer } => {
                tokio::time::timeout(Duration::from_secs(10), async {
                    tokio::select! {
                        decision = wait_event(&session, |kind| match kind {
                            EventKind::ApprovalRespond(data) => Some(data.decision),
                            _ => None,
                        }) => panic!("{}: the removed hook answered {:?}", case.label, decision),
                        _ = env.sources.wait_reads(reads + 1) => {}
                    }
                })
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{}: the runner did not re-read hook sources after the hook settled",
                        case.label
                    )
                });
                let late = tokio::time::timeout(
                    Duration::from_millis(100),
                    wait_event(&session, |kind| match kind {
                        EventKind::ApprovalRespond(data) => Some(data.decision),
                        _ => None,
                    }),
                )
                .await;
                assert!(
                    late.is_err(),
                    "{}: the removed hook answered {:?}",
                    case.label,
                    late.ok()
                );
                assert!(
                    !ran.exists(),
                    "{}: the call ran before the user answered",
                    case.label
                );
                answer(&session, &approval_id, user_answer).await;
                tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
                    .await
                    .expect("the user-answered turn settled")
                    .unwrap();
                match user_answer {
                    ApprovalDecision::Allow => {
                        assert_eq!(
                            std::fs::read_to_string(&ran).unwrap(),
                            "ran",
                            "{}",
                            case.label
                        );
                        assert_eq!(last_result(&session).await.is_error, None, "{}", case.label);
                    }
                    ApprovalDecision::Deny => {
                        assert!(!ran.exists(), "{}: the user-denied call ran", case.label);
                        assert_eq!(
                            last_result(&session).await.is_error,
                            Some(true),
                            "{}",
                            case.label
                        );
                    }
                }
                assert_eq!(approval_request_count(&session).await, 1, "{}", case.label);
            }
            Outcome::HookApproved => {
                tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
                    .await
                    .expect("the hook-approved turn settled")
                    .unwrap();
                assert_eq!(
                    wait_event(&session, |kind| match kind {
                        EventKind::ApprovalRespond(data) => Some(data.decision),
                        _ => None,
                    })
                    .await,
                    ApprovalDecision::Allow,
                    "{}",
                    case.label
                );
                assert_eq!(
                    std::fs::read_to_string(&ran).unwrap(),
                    "ran",
                    "{}",
                    case.label
                );
                assert_eq!(approval_request_count(&session).await, 1, "{}", case.label);
            }
            Outcome::HookDenied => {
                tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
                    .await
                    .expect("the hook-denied turn settled")
                    .unwrap();
                assert_eq!(
                    wait_event(&session, |kind| match kind {
                        EventKind::ApprovalRespond(data) => Some(data.decision),
                        _ => None,
                    })
                    .await,
                    ApprovalDecision::Deny,
                    "{}",
                    case.label
                );
                assert!(!ran.exists(), "{}: the denied call ran", case.label);
                assert_eq!(
                    last_result(&session).await.is_error,
                    Some(true),
                    "{}",
                    case.label
                );
                assert_eq!(approval_request_count(&session).await, 1, "{}", case.label);
            }
        }
        env.close().await;
    }
}

#[tokio::test]
async fn callback_hooks_cover_all_four_events_without_mutating_tool_results() {
    let env = Env::with_tools(Extra::Marked, &["marker"]).await;
    let seen_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let start_seen = seen_events.clone();
    env.sources.add_callback(
        "dim-lsp-bridge",
        CallbackHookEvent::SessionStart,
        None,
        Some(3_000),
        OnFailure::Continue,
        Arc::new(move |event, _cancelled| {
            let start_seen = start_seen.clone();
            Box::pin(async move {
                assert_eq!(event.event, CallbackHookEvent::SessionStart);
                assert_eq!(event.source.as_deref(), Some("startup"));
                start_seen.lock().unwrap().push("SessionStart".into());
                Ok(HookCallbackReply {
                    additional_context: Some("startup callback note".into()),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );

    let pre_seen = seen_events.clone();
    env.sources.add_callback(
        "security-guard",
        CallbackHookEvent::PreToolUse,
        Some("marker"),
        Some(3_000),
        OnFailure::Block,
        Arc::new(move |event, _cancelled| {
            let pre_seen = pre_seen.clone();
            Box::pin(async move {
                assert_eq!(event.event, CallbackHookEvent::PreToolUse);
                assert_eq!(event.tool_name.as_deref(), Some("marker"));
                let blocked = event
                    .tool_input
                    .as_ref()
                    .and_then(|input| input.get("deny"))
                    .and_then(serde_json::Value::as_bool)
                    == Some(true);
                pre_seen
                    .lock()
                    .unwrap()
                    .push(format!("PreToolUse:{blocked}"));
                if blocked {
                    Ok(HookCallbackReply {
                        decision: Some(HookCallbackDecision::Deny),
                        reason: Some("blocked by callback".into()),
                        ..HookCallbackReply::default()
                    })
                } else {
                    Ok(HookCallbackReply {
                        decision: Some(HookCallbackDecision::Allow),
                        ..HookCallbackReply::default()
                    })
                }
            })
        }),
    );

    let post_seen = seen_events.clone();
    let post_id = env.sources.add_callback(
        "dim-lsp-bridge",
        CallbackHookEvent::PostToolUse,
        Some("marker"),
        Some(3_000),
        OnFailure::Continue,
        Arc::new(move |event, _cancelled| {
            let post_seen = post_seen.clone();
            Box::pin(async move {
                assert_eq!(event.event, CallbackHookEvent::PostToolUse);
                assert_eq!(event.tool_name.as_deref(), Some("marker"));
                let path = event
                    .tool_input
                    .as_ref()
                    .and_then(|input| input.get("path"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown");
                post_seen
                    .lock()
                    .unwrap()
                    .push(format!("PostToolUse:{path}"));
                Ok(HookCallbackReply {
                    additional_context: Some(format!("LSP diagnostics for {path}: clean")),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );

    let stop_calls = Arc::new(AtomicUsize::new(0));
    let stop_counter = stop_calls.clone();
    let stop_id = env.sources.add_callback(
        "quality-gate",
        CallbackHookEvent::Stop,
        None,
        Some(3_000),
        OnFailure::Continue,
        Arc::new(move |event, _cancelled| {
            let stop_counter = stop_counter.clone();
            Box::pin(async move {
                assert_eq!(event.event, CallbackHookEvent::Stop);
                let count = stop_counter.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    assert_eq!(event.stop_hook_active, Some(false));
                    Ok(HookCallbackReply {
                        decision: Some(HookCallbackDecision::Block),
                        reason: Some("callback follow-up required".into()),
                        ..HookCallbackReply::default()
                    })
                } else {
                    assert_eq!(event.stop_hook_active, Some(true));
                    Ok(HookCallbackReply::default())
                }
            })
        }),
    );

    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let start_blocks = wait_blocks(&session, "session-start", 1).await;
    assert!(
        start_blocks[0].contains("startup callback note"),
        "{start_blocks:?}"
    );

    turn(&session, "tools:marker {\"path\":\"src/lib.rs\"}").await;
    let post_blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(
        post_blocks[0].contains("LSP diagnostics for src/lib.rs: clean"),
        "{post_blocks:?}"
    );
    let follow_ups = wait_blocks(&session, "follow-up", 1).await;
    assert!(
        follow_ups[0].contains("callback follow-up required"),
        "{follow_ups:?}"
    );
    wait_until(
        || stop_calls.load(Ordering::SeqCst) >= 2,
        "second Stop callback did not run after follow-up turn",
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();

    let tool_results: Vec<ToolResult> = events(&session)
        .await
        .into_iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(data.results.clone()),
            _ => None,
        })
        .flatten()
        .map(|entry| entry.result)
        .collect();
    assert_eq!(tool_results.len(), 1);
    assert_eq!(
        tool_results[0].content,
        ToolContent::Text("marked".into()),
        "PostToolUse callback must never mutate persisted ToolResult"
    );
    let post_input_modes: Vec<InputMode> = events(&session)
        .await
        .into_iter()
        .filter_map(|event| match &event.kind {
            EventKind::InputMessage(data)
                if data
                    .blocks
                    .iter()
                    .any(|block| block_text(block).contains("kind=\"post-tool\"")) =>
            {
                Some(data.effective_mode())
            }
            _ => None,
        })
        .collect();
    assert_eq!(post_input_modes, vec![InputMode::Append]);

    let final_request = last_request(&env.model);
    assert!(
        final_request.contains("LSP diagnostics for src/lib.rs: clean"),
        "next model turn did not receive PostToolUse additionalContext: {final_request}"
    );

    env.sources.remove_callback(post_id);
    env.sources.remove_callback(stop_id);

    turn(&session, "tools:marker {\"deny\":true}").await;
    let denied = last_result(&session).await;
    assert_eq!(denied.is_error, Some(true));
    let ToolContent::Text(denied_text) = &denied.content else {
        panic!("expected denied text tool result");
    };
    assert!(
        denied_text.contains("blocked by callback"),
        "expected PreToolUse deny reason: {denied_text}"
    );

    let recorded = seen_events.lock().unwrap().clone();
    assert!(
        recorded.contains(&"SessionStart".to_owned()),
        "{recorded:?}"
    );
    assert!(
        recorded.contains(&"PreToolUse:false".to_owned()),
        "{recorded:?}"
    );
    assert!(
        recorded.contains(&"PostToolUse:src/lib.rs".to_owned()),
        "{recorded:?}"
    );
    assert!(
        recorded.contains(&"PreToolUse:true".to_owned()),
        "{recorded:?}"
    );
    assert!(stop_calls.load(Ordering::SeqCst) >= 2);

    env.close().await;
}

#[tokio::test]
async fn callback_hooks_respect_disable_all_hooks_and_timeout_on_failure() {
    let env = Env::with_tools(Extra::Marked, &["marker"]).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let timeout_calls = calls.clone();
    env.sources.add_callback(
        "slow-guard",
        CallbackHookEvent::PreToolUse,
        Some("marker"),
        Some(50),
        OnFailure::Block,
        Arc::new(move |_event, cancelled| {
            let timeout_calls = timeout_calls.clone();
            Box::pin(async move {
                timeout_calls.fetch_add(1, Ordering::SeqCst);
                cancelled.cancelled().await;
                Ok(HookCallbackReply::default())
            })
        }),
    );

    let session = env.session().await;
    turn(&session, "tools:marker {}").await;
    let timed_out = last_result(&session).await;
    assert_eq!(timed_out.is_error, Some(true));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    env.sources.set(
        serde_json::from_value(serde_json::json!({
            "disableAllHooks": true,
            "hooks": {}
        }))
        .unwrap(),
    );
    turn(&session, "tools:marker {}").await;
    let allowed = last_result(&session).await;
    assert_eq!(allowed.is_error, None);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "disableAllHooks must disable callbacks too"
    );

    env.close().await;
}

#[tokio::test]
async fn oversized_session_start_and_post_tool_use_outputs_truncate_at_utf8_boundary_with_marker() {
    let env = Env::with_tools(Extra::Marked, &["marker"]).await;
    let session_payload = "汉".repeat(6_000) + &"🚀".repeat(620);
    assert_eq!(session_payload.len(), 20_480);
    let post_payload = "界".repeat(6_500);
    let post_bytes = post_payload.len();
    assert_eq!(post_bytes, 19_500);

    let start_text = session_payload.clone();
    env.sources.add_callback(
        "superpowers",
        CallbackHookEvent::SessionStart,
        None,
        Some(3_000),
        OnFailure::Continue,
        Arc::new(move |_event, _cancelled| {
            let start_text = start_text.clone();
            Box::pin(async move {
                Ok(HookCallbackReply {
                    additional_context: Some(start_text),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );
    let post_text = post_payload.clone();
    env.sources.add_callback(
        "dim-lsp-bridge",
        CallbackHookEvent::PostToolUse,
        Some("marker"),
        Some(3_000),
        OnFailure::Continue,
        Arc::new(move |_event, _cancelled| {
            let post_text = post_text.clone();
            Box::pin(async move {
                Ok(HookCallbackReply {
                    additional_context: Some(post_text),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );

    let session = env.session().await;
    let start_blocks = wait_blocks(&session, "session-start", 1).await;
    let expected_start_marker =
        "\n[truncated by Dim: hook output was 20480 bytes, limit is 16384 bytes]";
    assert!(
        start_blocks[0].contains(expected_start_marker),
        "SessionStart block missing truncation marker: {}",
        &start_blocks[0][start_blocks[0].len().saturating_sub(200)..]
    );
    let start_inner = start_blocks[0]
        .strip_prefix("<dim-hooks kind=\"session-start\">\n")
        .and_then(|s| s.strip_suffix("\n</dim-hooks>"))
        .expect("wrapped SessionStart block");
    assert!(start_inner.len() <= 16_384, "{}", start_inner.len());

    turn(&session, "tools:marker {}").await;
    let post_blocks = wait_blocks(&session, "post-tool", 1).await;
    let expected_post_marker =
        format!("\n[truncated by Dim: hook output was {post_bytes} bytes, limit is 16384 bytes]");
    assert!(
        post_blocks[0].contains(&expected_post_marker),
        "PostToolUse block missing truncation marker: {}",
        &post_blocks[0][post_blocks[0].len().saturating_sub(200)..]
    );
    let post_start = post_blocks[0].find(">\n").expect("open tag") + 2;
    let post_end = post_blocks[0].rfind("\n</dim-hooks>").expect("close tag");
    let post_inner = &post_blocks[0][post_start..post_end];
    assert!(post_inner.len() <= 16_384, "{}", post_inner.len());

    let truncations = env.sources.truncations();
    assert_eq!(truncations.len(), 2, "{truncations:?}");
    assert_eq!(
        truncations[0].source,
        HookSourceId::Plugin("superpowers".into())
    );
    assert_eq!(truncations[0].event, "SessionStart");
    assert_eq!(truncations[0].bytes, 20_480);
    assert_eq!(truncations[0].limit_bytes, 16_384);
    assert_eq!(
        truncations[1].source,
        HookSourceId::Plugin("dim-lsp-bridge".into())
    );
    assert_eq!(truncations[1].event, "PostToolUse");
    assert_eq!(truncations[1].bytes, post_bytes);
    assert_eq!(truncations[1].limit_bytes, 16_384);

    env.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn callback_hooks_retire_stale_reply_when_plugin_reloads_during_slow_sibling_hook() {
    let env = Env::with_tools(Extra::Marked, &["marker"]).await;
    let started = env.dir.join("slow-command-started");
    let release = env.dir.join("slow-command-release");
    let script = format!(
        "touch '{}'; while [ ! -f '{}' ]; do sleep 0.02; done; printf '%s' '{{\"hookSpecificOutput\":{{\"additionalContext\":\"fresh-command-note\"}}}}'",
        started.display(),
        release.display(),
    );
    env.sources.set(document(serde_json::json!({
        "PostToolUse": [command(serde_json::json!({
            "type": "command",
            "command": script,
            "timeout": 10,
        }))],
    })));
    let callback_returned = Arc::new(tokio::sync::Notify::new());
    let returned_signal = callback_returned.clone();
    let callback_id = env.sources.add_callback(
        "reloading-lsp",
        CallbackHookEvent::PostToolUse,
        Some("marker"),
        Some(5_000),
        OnFailure::Continue,
        Arc::new(move |_event, _cancelled| {
            let returned_signal = returned_signal.clone();
            Box::pin(async move {
                returned_signal.notify_one();
                Ok(HookCallbackReply {
                    additional_context: Some("stale-v1-diagnostics".into()),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );

    let session = env.session().await;
    turn(&session, "tools:marker {}").await;

    tokio::time::timeout(Duration::from_secs(5), callback_returned.notified())
        .await
        .expect("fast callback finished");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("slow sibling command started");

    env.sources.remove_callback(callback_id);
    std::fs::write(&release, "go").unwrap();

    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(
        blocks[0].contains("fresh-command-note"),
        "expected sibling command output: {}",
        blocks[0]
    );
    assert!(
        !blocks[0].contains("stale-v1-diagnostics"),
        "retired callback output leaked into model context: {}",
        blocks[0]
    );

    env.close().await;
}

#[tokio::test]
async fn callback_hooks_retire_stale_reply_when_unloaded_during_operator_consumed_check() {
    let env = Env::with_tools(Extra::Marked, &["marker"]).await;
    let mut pause =
        dim_agent_capabilities::hooks::testing::pause_operator_consumed(&env.dir.join("work"));
    let callback_entered = Arc::new(tokio::sync::Notify::new());
    let callback_release = Arc::new(tokio::sync::Notify::new());
    let entered_signal = callback_entered.clone();
    let release_signal = callback_release.clone();
    let retired_id = env.sources.add_callback(
        "reloading-during-check",
        CallbackHookEvent::PostToolUse,
        Some("marker"),
        Some(5_000),
        OnFailure::Continue,
        Arc::new(move |_event, _cancelled| {
            let entered_signal = entered_signal.clone();
            let release_signal = release_signal.clone();
            Box::pin(async move {
                entered_signal.notify_one();
                release_signal.notified().await;
                Ok(HookCallbackReply {
                    additional_context: Some("stale-during-check".into()),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );
    env.sources.add_callback(
        "surviving-during-check",
        CallbackHookEvent::PostToolUse,
        Some("marker"),
        Some(5_000),
        OnFailure::Continue,
        Arc::new(|_event, _cancelled| {
            Box::pin(async {
                Ok(HookCallbackReply {
                    additional_context: Some("surviving-during-check".into()),
                    ..HookCallbackReply::default()
                })
            })
        }),
    );

    let session = env.session().await;
    turn(&session, "tools:marker {}").await;

    tokio::time::timeout(Duration::from_secs(5), callback_entered.notified())
        .await
        .expect("PostToolUse callback entered");

    let root = session.line(ROOT_BRANCH_ID).unwrap();
    let source_input = root
        .timeline()
        .append(
            EventKind::InputMessage(InputMessageData {
                blocks: vec![InputBlock::Raw {
                    text: "<dim-scheduler kind=\"wake\">background-notice</dim-scheduler>".into(),
                    key: None,
                    retire: false,
                }],
                mode: Some(InputMode::Append),
                ..InputMessageData::default()
            })
            .into(),
        )
        .unwrap();
    root.reached(source_input.sequence).await.unwrap();
    let consumed = root
        .timeline()
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: source_input.id.clone(),
            })
            .into(),
        )
        .unwrap();
    root.reached(consumed.sequence).await.unwrap();

    callback_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), pause.entered())
        .await
        .expect("write entered operator_consumed check");

    env.sources.remove_callback(retired_id);
    pause.release();

    let blocks = wait_blocks(&session, "post-tool", 1).await;
    assert!(
        blocks[0].contains("surviving-during-check"),
        "expected surviving callback output: {}",
        blocks[0]
    );
    assert!(
        !blocks[0].contains("stale-during-check"),
        "retired callback output leaked after operator_consumed check: {}",
        blocks[0]
    );

    env.close().await;
}

#[tokio::test]
async fn callback_hooks_stop_timeout_with_on_failure_block_queues_bounded_follow_up() {
    let env = Env::with_tools(Extra::Marked, &["marker"]).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let stop_calls = calls.clone();
    env.sources.add_callback(
        "stop-quality-gate",
        CallbackHookEvent::Stop,
        None,
        Some(50),
        OnFailure::Block,
        Arc::new(move |_event, cancelled| {
            let stop_calls = stop_calls.clone();
            Box::pin(async move {
                let count = stop_calls.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    cancelled.cancelled().await;
                }
                Ok(HookCallbackReply::default())
            })
        }),
    );

    let session = env.session().await;
    turn(&session, "final answer").await;
    let follow_ups = wait_blocks(&session, "follow-up", 1).await;
    assert!(
        follow_ups[0].contains("Hook plugin:stop-quality-gate did not finish"),
        "Stop timeout with onFailure=block must queue a bounded follow-up: {}",
        follow_ups[0]
    );
    assert!(calls.load(Ordering::SeqCst) >= 1);

    env.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_approval_hooks_receive_only_the_turn_identity() {
    let env = Env::new().await;
    let capture = |name: &str| {
        let path = env.path(name);
        command(serde_json::json!({
            "type": "command",
            "command": format!("cat > {0}.tmp && mv {0}.tmp {0}", path.display()),
        }))
    };
    env.sources.set(document(serde_json::json!({
        "Notification": [capture("notice")],
        "PermissionRequest": [capture("request")],
    })));
    let session = env.session_with(PermissionPreset::WorkspaceWrite).await;
    let timeline = env.probe.timeline.lock().unwrap().clone().unwrap();
    timeline
        .append(
            EventKind::ApprovalRequest(ApprovalRequestData {
                approval_id: "external".into(),
                source: ApprovalSource::Turn {
                    turn_id: "t1".into(),
                },
                call: ApprovalCallData {
                    name: "shell".into(),
                    input: JsonObject::new(),
                },
                reason: "needs permission".into(),
                env: None,
            })
            .into(),
        )
        .unwrap();
    for (name, event) in [("notice", "Notification"), ("request", "PermissionRequest")] {
        let path = env.path(name);
        wait_file(&path, event).await;
        let payload: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(payload["hook_event_name"], event);
        assert_eq!(payload["turn_id"], "t1");
        assert!(payload.get("tool_use_id").is_none(), "{payload}");
    }
    session.idle("main").await.unwrap();
    env.close().await;
}
