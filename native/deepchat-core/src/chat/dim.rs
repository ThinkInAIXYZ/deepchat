//! One Rutis root and Dim agent per desktop database. Only the desktop binding
//! changes between turns. Session history and execution belong to Dim.
use super::*;
use crate::llm::ToolCallPayload;
use crate::providers::{EffectiveGenerationParams, ModelCapabilities};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use capabilities::{
    agent_loop::input_queue::{SubmitCheckError, SubmitCheckRequest, SubmitChecks, SubmitEntry},
    agent_loop::narrative::recall,
    defaults::{self, adapters::DefaultPrepareModelPlugin},
    history::HistoryRenderer,
    host::*,
    methods::{RpcError, SessionMethods},
    model_provider::ModelProviderPlugin,
    permission::PermissionRules,
};
use dim_agent_capabilities as capabilities;
use dim_agent_runtime as runtime;
use dim_agent_types as types;
use dim_codemode::RUN_JS_TOOL;
use runtime::{Agent, AgentBuilder, AgentConfig, Feature, SessionConfig, TimelineStoreBinding};
use rutis::{
    Ctx,
    host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey},
};
use rutis_loader::{Layer, LoaderOptions, LoaderPlugin};
use std::sync::Weak;
use tokio::sync::{OnceCell, mpsc};
use types::{EventKind, InputMessageData, InputMode, TurnOutcome};

mod context;
mod history;
mod hooks;
mod model;
mod projection;
mod provider;
pub(crate) mod recovery;
mod timeline;
mod title;
mod tools;

#[cfg(test)]
mod tests;

pub(super) use projection::Question;

// Desktop preferences govern these tools, but their handlers belong to Dim.
const DIM_SESSION_TOOLS: [&str; 2] = ["ask_user", recall::RECALL_TOOL];

pub(super) struct Retry {
    input: Value,
    meta: Value,
    staged: std::sync::OnceLock<RetryPrefix>,
    receipt: Mutex<Option<RetryReceipt>>,
}

struct RetryPrefix {
    config: SessionConfig,
    history: crate::sessions::ConversationHistory,
    retained: usize,
}

impl Retry {
    pub(super) fn new(input: Value, meta: Value, receipt: RetryReceipt) -> Self {
        Self {
            input,
            meta,
            staged: Default::default(),
            receipt: Mutex::new(Some(receipt)),
        }
    }

    fn respond(&self, admission: Result<(), String>) {
        if let Some(receipt) = self.receipt.lock().unwrap().take() {
            let _ = receipt.send(admission);
        }
    }
}

impl ActiveTurn {
    pub(super) fn pending_retry(&self) -> Option<&Retry> {
        self.retry
            .as_ref()
            .filter(|retry| retry.receipt.lock().unwrap().is_some())
    }
}

async fn session_method(
    methods: &SessionMethods,
    name: &str,
    params: Value,
    cancel: CancellationToken,
) -> Result<Value, RpcError> {
    let call = SessionMethods::call(methods, name.into(), params, None, cancel, |_| {})?;
    call.reply.await.map_err(|_| RpcError::interrupted())?
}

#[derive(Default)]
struct Registry {
    plugins: std::sync::OnceLock<Weak<crate::plugins::PluginSupervisor>>,
    active: Mutex<HashMap<String, Weak<Product>>>,
    idle: Mutex<HashMap<String, std::time::Instant>>,
    gates: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl Registry {
    fn current(&self, id: &str) -> Result<Arc<Product>, String> {
        self.active
            .lock()
            .unwrap()
            .get(id)
            .and_then(Weak::upgrade)
            .ok_or_else(|| "Dim session has no active desktop request".into())
    }

    fn gate(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.gates.lock().unwrap();
        gates.retain(|_, g| g.strong_count() != 0);
        if let Some(g) = gates.get(id).and_then(Weak::upgrade) {
            return g;
        }
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        gates.insert(id.into(), Arc::downgrade(&gate));
        gate
    }
}

struct Binding<'a> {
    registry: &'a Registry,
    id: &'a str,
}

impl Drop for Binding<'_> {
    fn drop(&mut self) {
        self.registry.active.lock().unwrap().remove(self.id);
        self.registry
            .idle
            .lock()
            .unwrap()
            .insert(self.id.to_owned(), std::time::Instant::now());
    }
}

struct Host {
    platform: Arc<capabilities::host_platform::HostPlatform>,
    root: Ctx,
    agent: Agent,
    store: Arc<timeline::Store>,
}

pub(super) struct Runtime {
    providers: Arc<ProviderCatalogService>,
    llm: Arc<NativeLlmEngine>,
    sessions: Arc<SessionService>,
    registry: Arc<Registry>,
    host: OnceCell<Host>,
    stopping: CancellationToken,
    tasks: TaskTracker,
}

impl Runtime {
    pub fn new(
        sessions: Arc<SessionService>,
        providers: Arc<ProviderCatalogService>,
        llm: Arc<NativeLlmEngine>,
        tasks: TaskTracker,
    ) -> Arc<Self> {
        Arc::new(Self {
            providers,
            llm,
            sessions,
            registry: Default::default(),
            host: OnceCell::new(),
            stopping: CancellationToken::new(),
            tasks,
        })
    }

    pub fn start(self: &Arc<Self>) {
        let runtime = self.clone();
        self.tasks.spawn(async move {
            if let Err(e) = runtime.host().await {
                eprintln!("[deepchat-core] Could not start Dim: {e}");
            }
        });
    }

    pub fn stop(&self) {
        self.stopping.cancel();
    }

    pub async fn shutdown(&self) {
        if let Some(host) = self.host.get() {
            let _ = host.agent.close().await;
            let _ = host.root.shutdown().await;
        }
    }

    async fn host(&self) -> Result<&Host, String> {
        if self.stopping.is_cancelled() {
            return Err("Dim runtime is closing".into());
        }
        self.host
            .get_or_try_init(|| async {
                let root = Ctx::root_with_sink(
                    tokio::runtime::Handle::current(),
                    Arc::new(|_| eprintln!("[deepchat-core] Dim runtime reported a plugin error")),
                );
                let store = Arc::new(timeline::Store::new(
                    self.sessions.clone(),
                    self.registry.clone(),
                ));
                match self.assemble(&root, store.clone()).await {
                    Ok((agent, platform)) => {
                        self.reap_sessions(agent.clone());
                        Ok(Host {
                            root,
                            agent,
                            store,
                            platform,
                        })
                    }
                    Err(error) => {
                        let _ = root.shutdown().await;
                        Err(error)
                    }
                }
            })
            .await
    }

    async fn assemble(
        &self,
        root: &Ctx,
        store: Arc<timeline::Store>,
    ) -> Result<(Agent, Arc<capabilities::host_platform::HostPlatform>), String> {
        let mut builder = AgentBuilder::new(AgentConfig {
            name: "deepchat".into(),
            ..Default::default()
        });
        capabilities::register_names(&mut builder);
        title::install(&mut builder, root, self).await?;
        let catalog = provider::install(&mut builder, root, self).await?;
        builder
            .timeline_store(TimelineStoreBinding::new(store))
            .session_value(Arc::new(HistoryRenderer::default()))
            .session_value(Arc::new(PermissionRules::empty()))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        DeepChatPlugin::install(&mut builder, catalog, root).map_err(|e| e.to_string())?;
        capabilities::prompt::sources::install(&mut builder);
        defaults::install_with_prompt_capability_no_branch(
            &mut builder,
            ModelProviderPlugin::process,
        );
        context::install(&mut builder, self.registry.clone());
        let platform = hooks::install(&mut builder).await?;
        dim_agent_questions::install(&mut builder);
        recall::install(&mut builder);
        dim_codemode::install_required(&mut builder);
        // Load only in-process Rust parts. No external module resolver or shell tools.
        let mut modules = runtime::Modules::new();
        let anchor = Arc::new(std::sync::OnceLock::new());
        let slot = anchor.clone();
        let name = runtime::register_part(&mut modules, builder.catalog(), move |_| {
            Ok(Box::new(Anchor(slot.clone())))
        })
        .map_err(|e| e.to_string())?;
        let mut rows = builder
            .plugin_rows(&mut modules)
            .await
            .map_err(|e| e.to_string())?
            .rows;
        // Dim registers providerService as a language bridge. Its Rust
        // service has a different key and must be scoped alongside it.
        builder
            .catalog_mut()
            .register::<capabilities::model_provider::service::ProviderService>(
                "desktopTitleProvider",
            );
        let mut session = builder
            .install(&mut modules, [])
            .await
            .map_err(|e| e.to_string())?;
        // ProviderService is looked up directly by Dim's session-title part.
        // Rutis isolates that service per session, including concurrent titles.
        let scope = session["config"]
            .as_array_mut()
            .and_then(|rows| rows.iter_mut().find(|row| row["name"] == "SessionScope"))
            .ok_or("Missing Dim session scope")?;
        scope["isolate"] = json!({"providerService":true,"desktopTitleProvider":true});
        rows.push(builder.agent_row([json!({"id":name,"name":name}), session]));
        let plugin = LoaderPlugin::new(
            modules,
            LoaderOptions {
                catalog: builder.catalog().clone(),
                ..Default::default()
            },
        );
        let loader = plugin.handle();
        (&root.plugin(plugin)).await.map_err(|e| e.to_string())?;
        let layer = serde_json::from_value(json!([{"insert":rows}])).map_err(|e| e.to_string())?;
        let report = loader
            .reconcile(vec![Layer::new("deepchat", layer)], None)
            .await
            .map_err(|e| e.to_string())?;
        if !report.issues.is_empty() || !report.failures.is_empty() {
            return Err(format!(
                "Dim assembly failed: {:?} {:?}",
                report.issues, report.failures
            ));
        }
        loader
            .create_instance(root, runtime::AGENT_GROUP)
            .await
            .map_err(|e| e.to_string())?;
        Ok((
            builder.build(loader, anchor.get().ok_or("Dim agent did not load")?),
            platform,
        ))
    }
}

struct Anchor(Arc<std::sync::OnceLock<Ctx>>);

impl DynPlugin for Anchor {
    fn name(&self) -> &str {
        "DeepChatAgent"
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            self.0.get_or_init(|| ctx.clone());
            Ok(Effect::Done)
        })
    }
}

pub(super) struct Product {
    pub tasks: TaskTracker,
    pub skills: Arc<crate::skills::SkillService>,
    pub notifications: Option<mpsc::UnboundedSender<Value>>,
    pub sessions: Arc<SessionService>,
    pub events: CoreEventSink,
    pub turn: Arc<ActiveTurn>,
    pub revision: Arc<AtomicU64>,
    pub sid: String,
    pub provider_id: String,
    pub model_id: String,
    pub agent_id: String,
    pub parent: Option<String>,
    pub project_dir: Option<String>,
    pub permission_mode: String,
    pub pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    pub attention: tokio::sync::watch::Sender<()>,
    pub remembered_tools: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    pub tool_executor: Option<ToolExecutorCallback>,
    pub tool_lister: Option<ToolListerCallback>,
    pub tool_policy_checker: Option<ToolPolicy>,
    pub code_mode: bool,
    pub provided_tools: Vec<ToolDefinition>,
    pub task_input: Option<TaskInput>,
    pub effective_params: EffectiveGenerationParams,
    pub caps: ModelCapabilities,
    pub memory_recall: Option<MemoryRecallCallback>,
    pub session_system_prompt: Option<String>,
    pub ocr_extractor: Option<OcrExtractorCallback>,
    pub max_rounds: u64,
    pub input_order: i64,
    pub state: Mutex<Projection>,
    pub panels: std::sync::OnceLock<model::PanelCalls>,
    pub line: std::sync::OnceLock<runtime::Line>,
    pub fatal: std::sync::OnceLock<String>,
    pub title_ready: tokio::sync::watch::Sender<Option<bool>>,
}

enum PendingInput {
    Operator(String),
    Task,
    Context(history::SavedContext, InputMode),
}

#[derive(Default)]
pub(super) struct Projection {
    pub message_id: String,
    pub blocks: Vec<Value>,
    pub usage: crate::llm::TokenUsage,
    pub rounds: usize,
    pub calls: usize,
    steers: HashMap<String, SteeredInputEntry>,
    inputs: HashMap<String, PendingInput>,
    last_snapshot: Option<std::time::Instant>,
    operator_text: Option<String>,
    skills: crate::skills::RunSkills,
    outcome: Option<TurnOutcome>,
    allowed: HashSet<String>,
    pending: HashMap<String, PendingCall>,
    call_index: usize,
    step: usize,
    prepared_through: Option<u64>,
    request_seq: usize,
    attempts: Vec<(usize, usize)>,
    seen_calls: HashSet<String>,
    summary_boundaries: HashMap<String, i64>,
}

struct PendingCall {
    block_id: String,
    display: Value,
    call: types::ToolCall,
    parent: Option<String>,
}

impl Projection {
    pub fn new(
        message_id: String,
        operator_text: Option<String>,
        skills: crate::skills::RunSkills,
    ) -> Self {
        Self {
            message_id,
            operator_text,
            skills,
            ..Default::default()
        }
    }
}

impl Product {
    fn record(&self, name: &str, data: Value) -> Result<(), HostError> {
        let extension =
            types::ExtensionEvent::new("deepchat", name, data).map_err(HostError::failed)?;
        self.line
            .get()
            .ok_or_else(|| HostError::failed("Dim session is closed"))?
            .timeline()
            .append(EventKind::Extension(extension).into())
            .map_err(|e| self.fail(e.to_string()))?;
        Ok(())
    }

    fn snapshot(&self, message_id: &str, blocks: Vec<Value>) {
        emit_stream_snapshot(
            &self.events,
            &self.turn.request_id,
            &self.sid,
            message_id,
            &self.provider_id,
            &self.model_id,
            &self.revision,
            blocks,
        );
    }

    fn fail(&self, error: String) -> HostError {
        self.fatal.get_or_init(|| error.clone());
        self.turn.cancel.cancel();
        HostError::failed(error)
    }
}

struct DeepChatPlugin {
    catalog: Arc<provider::Catalog>,
    scope: Key<runtime::SessionScope>,
    tools: Key<ToolHost>,
    hooks: Key<capabilities::hooks::HookSources>,
    bridge: Key<Bridge>,
    context: Key<PrepareContextHost>,
    strategy: Key<CompactionStrategyHost>,
    driver: Key<ModelHost>,
    resolver: Key<ProviderConnectionResolver>,
    guide: Key<capabilities::prompt::guide::GuideEntries>,
}

impl DeepChatPlugin {
    fn install(
        builder: &mut AgentBuilder,
        catalog: Arc<provider::Catalog>,
        root: &Ctx,
    ) -> rutis::Result<()> {
        runtime::names::register::<Bridge>(builder.catalog_mut(), Some(runtime::SESSION_GROUP));
        let registry = catalog.registry.clone();
        root.on::<session_broadcast::AttentionChanged>(move |event, _| {
            if let Ok(product) = registry.current(&event.session_id) {
                product.attention.send_replace(());
            }
            async { Ok(None) }
        })?;
        let events = catalog.registry.clone();
        builder.require_feature(
            Feature::new("DeepChat")
                .session("DeepChatPlugin", move |names| {
                    Ok(Box::new(Self {
                        catalog: catalog.clone(),
                        scope: names.key()?,
                        tools: names.key()?,
                        hooks: names.key()?,
                        bridge: names.key()?,
                        context: names.key()?,
                        strategy: names.key()?,
                        driver: names.key()?,
                        resolver: names.key()?,
                        guide: names.key()?,
                    }))
                })
                .branch("DeepChatProjection", move |names| {
                    Ok(Box::new(projection::Subscriber {
                        registry: events.clone(),
                        dispatcher: names.key()?,
                        lifecycle: names.key()?,
                        permission: names.key()?,
                        approval: names.key()?,
                        methods: names.key()?,
                    }))
                }),
        );
        Ok(())
    }
}

impl DynPlugin for DeepChatPlugin {
    fn name(&self) -> &str {
        "DeepChatPlugin"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.scope.erase(),
            self.guide.erase(),
            self.driver.erase(),
            self.resolver.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let id = ctx.require_at(&self.scope)?.session_id();
            let registry = self.catalog.registry.clone();
            let product = registry
                .current(&id)
                .map_err(|e| rutis::Error::msg(e.to_string()))?;
            let bridge = Arc::new(Bridge {
                id,
                registry,
                started: Default::default(),
                child_access: Default::default(),
                panels: product.panel_calls().clone(),
            });
            ctx.provide(self.catalog.session(&product))?;
            self.provide_compaction(ctx, bridge.clone())?;
            ctx.provide_at(self.bridge.clone(), bridge.clone())?;
            ctx.provide_at(
                self.hooks.clone(),
                Arc::new(capabilities::hooks::HookSources::new(bridge.clone())),
            )?;
            ctx.provide_at(self.tools.clone(), Arc::new(ToolHost::new(bridge.clone())))?;
            ctx.provide_at(self.context.clone(), Arc::new(PrepareContextHost(bridge)))?;
            Ok(Effect::Done)
        })
    }
}

struct Bridge {
    id: String,
    registry: Arc<Registry>,
    started: std::sync::atomic::AtomicBool,
    child_access: tokio::sync::RwLock<()>,
    panels: model::PanelCalls,
}

impl runtime::PublicService for Bridge {}

impl Bridge {
    fn current(&self) -> Result<Arc<Product>, HostError> {
        self.registry
            .current(&self.id)
            .map_err(HostError::Cancelled)
    }
}

impl Product {
    fn config(&self, id: &str) -> SessionConfig {
        let mut config = SessionConfig {
            tools: None,
            cwd: self.project_dir.clone().unwrap_or_else(|| ".".into()),
            system_prompt: self.session_system_prompt.clone().unwrap_or_default(),
            ..Default::default()
        };
        // A chat without a workspace must not inherit AGENTS.md from the
        // directory that happened to launch the desktop process.
        if !std::path::Path::new(&config.cwd).is_absolute() {
            config.instructions.project_instructions = runtime::InstructionMode::Off;
        }
        config.model = provider::selection(
            &self.provider_id,
            &self.model_id,
            &self.caps,
            &self.effective_params,
        );
        config.model.metadata = Some(types::RequestMetadata {
            session_id: Some(id.into()),
            ..Default::default()
        });
        let allowed = &mut config.permission_policy.allowed_tools;
        *allowed = self.live_tools().into_iter().map(|t| t.name).collect();
        for name in DIM_SESSION_TOOLS {
            if !allowed.iter().any(|t| t == name) {
                config.excluded_tools.push(name.into());
            }
        }
        if self.code_mode && self.code_enabled() {
            config.tool_mode = types::ToolMode::Codemode;
            allowed.push(RUN_JS_TOOL.into());
        } else {
            config.excluded_tools.push(RUN_JS_TOOL.into());
        }
        allowed.sort();
        config
    }

    async fn checked_input(
        &self,
        checks: &SubmitChecks,
        payload: &Value,
        mode: InputMode,
        submission: String,
    ) -> Result<InputMessageData, SubmitCheckError> {
        let mut input = self.input(payload, mode);
        input.submission_id = Some(submission);
        if mode == InputMode::Queue
            && let Some(source) = &self.task_input
        {
            // Deliver the marker and saved task through Dim's input API.
            // An explicit retry still runs interactive submission checks.
            input.blocks.push(source.marker());
            if self.turn.retry.is_none() {
                return Ok(input);
            }
        }
        let answer = checks
            .check(
                SubmitCheckRequest {
                    entry: if mode == InputMode::Steer {
                        SubmitEntry::Steer
                    } else {
                        SubmitEntry::Submit
                    },
                    branch_id: types::ROOT_BRANCH_ID.into(),
                    user: input.user.take(),
                    mode,
                    references: std::mem::take(&mut input.references),
                },
                capabilities::host::cancelled_on(&self.turn.cancel),
            )
            .await?;
        input.user = answer.user;
        input.references = answer.references;
        Ok(input)
    }

    async fn deliver_reports(&self, line: &runtime::Line, mode: InputMode) -> Result<(), String> {
        let context = line.context();
        let waking = matches!(self.task_input, Some(TaskInput::Report { .. }));
        let replay = self
            .turn
            .pending_retry()
            .and(self.task_input.as_ref())
            .filter(|_| waking);
        while !self.turn.cancel.is_cancelled() {
            let next;
            let report = if let Some(retry) = replay {
                retry
            } else {
                next = self.sessions.next_report(&self.sid, waking)?;
                let Some(ref next) = next else { break };
                next
            };
            let written = context
                .input(InputMessageData {
                    mode: Some(mode),
                    submission_id: Some(report.submission_id()),
                    blocks: vec![report.marker()],
                    ..Default::default()
                })
                .await
                .map_err(|e| e.to_string())?;
            if !written.written {
                return Err("Conflicting delegation input identity".into());
            }
            if replay.is_some() {
                break;
            }
        }
        Ok(())
    }

    async fn submit(
        &self,
        line: &runtime::Line,
        checks: &SubmitChecks,
        startup: Vec<types::InputBlock>,
        input: Value,
        steers: &mut mpsc::UnboundedReceiver<LineCommand>,
    ) -> Result<TurnOutcome, String> {
        let context = line.context();
        self.line
            .set(line.clone())
            .map_err(|_| "Dim session already bound")?;
        if !startup.is_empty() {
            context
                .input(InputMessageData {
                    blocks: startup,
                    ..Default::default()
                })
                .await
                .map_err(|e| e.to_string())?;
        }
        if matches!(self.task_input, Some(TaskInput::Report { .. })) {
            self.deliver_reports(line, InputMode::Steer).await?;
        } else {
            let submission = self
                .turn
                .submission_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| self.turn.request_id.clone());
            let data = self
                .checked_input(checks, &input, InputMode::Queue, submission)
                .await
                .map_err(|e| e.to_string())?;
            if self.turn.retry.is_none() {
                self.deliver_reports(line, InputMode::Append).await?;
            }
            if !context
                .input(data)
                .await
                .map_err(|e| e.to_string())?
                .written
            {
                return Err("Conflicting Dim input identity".into());
            }
        }
        // The mailbox only bridges the synchronous desktop API. Dim chooses
        // when a steer is applied and consumed, including during run_js.
        loop {
            let entry = tokio::select! {
                biased;
                _ = self.turn.cancel.cancelled() => {
                    context.stop("Stopped".into()).await.map_err(|e| e.to_string())?;
                    let head = context.idle().await.map_err(|e| e.to_string())?;
                    context.wait_dispatched(head).await.map_err(|e| e.to_string())?;
                    break;
                }
                Some(entry) = steers.recv() => entry,
                head = context.idle() => {
                    let head = head.map_err(|e| e.to_string())?;
                    context.wait_dispatched(head).await.map_err(|e| e.to_string())?;
                    let mut sender = self.turn.line_inputs.lock().unwrap();
                    match steers.try_recv() {
                        Ok(entry) => entry,
                        Err(_) => {
                            *sender = None;
                            break;
                        }
                    }
                }
            };
            let entry = match entry {
                LineCommand::Submit(entry) => entry,
                LineCommand::DelegationResults => {
                    self.deliver_reports(line, InputMode::Steer).await?;
                    continue;
                }
                LineCommand::Flush(done) => {
                    let _ = done.send(());
                    continue;
                }
            };
            let data = match self
                .checked_input(
                    checks,
                    &entry.content,
                    InputMode::Steer,
                    entry.message_id.clone(),
                )
                .await
            {
                Ok(data) => data,
                Err(error) => {
                    self.reject_steer(&entry)?;
                    match error {
                        SubmitCheckError::Blocked { .. } => continue,
                        _ if self.turn.cancel.is_cancelled() => continue,
                        _ => return Err(error.to_string()),
                    }
                }
            };
            self.state
                .lock()
                .unwrap()
                .steers
                .insert(entry.message_id.clone(), entry);
            context.input(data).await.map_err(|e| e.to_string())?;
        }
        if let Some(error) = self.fatal.get() {
            return Err(error.clone());
        }
        if self.turn.cancel.is_cancelled() {
            return Ok(TurnOutcome::Cancelled {
                reason: "Stopped".into(),
            });
        }
        self.state
            .lock()
            .unwrap()
            .outcome
            .take()
            .ok_or_else(|| "Dim stopped without a turn outcome".into())
    }
}

impl Runtime {
    fn bind<'a>(&'a self, id: &'a str, product: &Arc<Product>) -> Binding<'a> {
        self.registry.idle.lock().unwrap().remove(id);
        self.registry
            .active
            .lock()
            .unwrap()
            .insert(id.to_owned(), Arc::downgrade(product));
        Binding {
            registry: &self.registry,
            id,
        }
    }

    fn reap_sessions(&self, agent: Agent) {
        let registry = self.registry.clone();
        let stopping = self.stopping.clone();
        self.tasks.spawn(async move {
            loop {
                tokio::select! {
                    _ = stopping.cancelled() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
                }
                let ids: Vec<_> = registry
                    .idle
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, last)| last.elapsed().as_secs() >= 600)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in ids {
                    let gate = registry.gate(&id);
                    let Ok(_guard) = gate.try_lock() else {
                        continue;
                    };
                    if !registry
                        .idle
                        .lock()
                        .unwrap()
                        .get(&id)
                        .is_some_and(|last| last.elapsed().as_secs() >= 600)
                    {
                        continue;
                    }
                    if let Some(session) = agent.get_session(&id)
                        && !matches!(session.unload_if_idle().await, Ok(true))
                    {
                        continue;
                    }
                    registry.idle.lock().unwrap().remove(&id);
                }
            }
        });
    }

    pub async fn run(
        self: &Arc<Self>,
        product: &Arc<Product>,
        input: Value,
        steers: &mut mpsc::UnboundedReceiver<LineCommand>,
    ) -> Result<TurnOutcome, String> {
        let host = self.host().await?;
        let id = sha256_hex(&product.sid);
        if product.turn.cancel.is_cancelled() || self.stopping.is_cancelled() {
            return Ok(TurnOutcome::Cancelled {
                reason: "Stopped".into(),
            });
        }
        let _binding = self.bind(&id, product);
        let result = async {
            let session = host.open(&id, product).await?;
            let line = session
                .line(types::ROOT_BRANCH_ID)
                .map_err(|e| e.to_string())?;
            let checks = session
                .session_service::<SubmitChecks>()
                .map_err(|e| e.to_string())?;
            // Loading a session for an estimate or compaction must not consume
            // its first input hook. The marker lives in the loaded Rutis scope.
            let startup = session
                .session_service::<Bridge>()
                .map_err(|e| e.to_string())?
                .startup(product, &host.platform)
                .await
                .map_err(|e| e.to_string())?;
            product.submit(&line, &checks, startup, input, steers).await
        }
        .await;
        product
            .title_ready
            .send_replace(Some(matches!(&result, Ok(TurnOutcome::Completed { .. }))));
        product
            .pending_interactions
            .lock()
            .unwrap()
            .retain(|_, p| p.session_id != product.sid || p.acp);
        product.attention.send_replace(());
        if result.is_err()
            && let Some(session) = host.agent.get_session(&id)
        {
            let _ = session.close().await;
        }
        if product.turn.pending_retry().is_some() {
            host.store.forget(&id);
        }
        result
    }

    pub async fn lock(&self, sid: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.registry.gate(&sha256_hex(sid)).lock_owned().await
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}
