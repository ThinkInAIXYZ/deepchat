//! One Rutis root and Dim agent per desktop database.
//!
//! DeepChat owns product domains (providers/OAuth, plugins, MCP, skills, memory,
//! KB, browser/CUA, SQLCipher storage) and feeds them into the embedded Dim
//! engine exclusively through the narrow host ports in `ports.rs`.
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
    permission::{
        PermissionRules, ReadCommandRules,
        file_access::{FileAccessFacts, FileFacts, ReadFileAccessFacts},
    },
    shell::session::ShellSessionPlugin,
    tool_registry::{ToolProviderChanged, ToolRegistry, tool_provider_changes},
    workspace_tools::{self, WorkspaceToolsConfig},
};
use dim_agent_capabilities as capabilities;
use dim_agent_runtime as runtime;
use dim_agent_types as types;
use dim_codemode::RUN_JS_TOOL;
use ports::{DimContextHost, DimPermissionHost, DimPorts, DimProjectionSink, DimToolSurface};
use runtime::{Agent, AgentBuilder, AgentConfig, Feature, SessionConfig, TimelineStoreBinding};
use rutis::{
    Ctx,
    host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey},
};
use rutis_loader::{Layer, LoaderOptions, LoaderPlugin};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use tokio::sync::{OnceCell, mpsc};
use types::{EventKind, InputMessageData, InputMode, PermissionPreset, TurnOutcome};

mod context;
mod history;
mod hooks;
pub(crate) mod jev;
pub(crate) mod modality;
mod model;
pub(crate) mod ports;
mod projection;
pub(crate) mod provider;
pub(crate) mod recovery;
mod timeline;
mod title;
mod tools;

#[cfg(test)]
mod tests;

pub(crate) use projection::Question;

// Desktop preferences govern these tools, while their handlers belong to Dim.
const DIM_SESSION_TOOLS: [&str; 2] = ["ask_user", recall::RECALL_TOOL];
const DIM_MODALITY_TOOLS: [&str; 2] = ["modality", "image_understand"];

pub(in crate::chat) struct Retry {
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
    pub(in crate::chat) fn new(input: Value, meta: Value, receipt: RetryReceipt) -> Self {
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
    active: Mutex<HashMap<String, Weak<SessionBinding>>>,
    idle: Mutex<HashMap<String, std::time::Instant>>,
    gates: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl Registry {
    fn current(&self, id: &str) -> Result<Arc<SessionBinding>, String> {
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

struct DesktopCommandRules(Arc<ports::DesktopPermissionHost>);

impl ReadCommandRules for DesktopCommandRules {
    fn rules(&self, cancel: CancellationToken) -> HostFuture<'_, Vec<types::CommandRule>> {
        self.0.command_rules(cancel)
    }
}

struct DesktopFileAccessFacts {
    session_id: String,
    project_dir: Option<String>,
    tools: Arc<ports::DesktopToolSurface>,
}

impl ReadFileAccessFacts for DesktopFileAccessFacts {
    fn facts(
        &self,
        _session_id: &str,
        _access: types::FileAccess,
        path: &Path,
        _mode: types::grant::GrantMode,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, FileFacts> {
        let allowed = self
            .tools
            .check_workspace_path(&self.session_id, self.project_dir.as_deref(), path)
            .is_ok();
        Box::pin(async move {
            Ok(FileFacts {
                workspace: allowed,
                system: false,
                owned: false,
                grant: false,
                discovery_error: None,
            })
        })
    }

    fn workspace_roots(
        &self,
        cwd: &Path,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, Vec<PathBuf>> {
        let roots = self.tools.workspace_roots(&self.session_id, cwd);
        Box::pin(async move { Ok(roots) })
    }
}

struct Host {
    platform: Arc<capabilities::host_platform::HostPlatform>,
    root: Ctx,
    agent: Agent,
    store: Arc<timeline::Store>,
}

pub(crate) struct Runtime {
    pub(crate) ports: Arc<DimPorts>,
    pub(crate) modality: Arc<modality::ModalityFacade>,
    registry: Arc<Registry>,
    host: OnceCell<Host>,
    stopping: CancellationToken,
    tasks: TaskTracker,
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sessions: Arc<SessionService>,
        providers: Arc<ProviderCatalogService>,
        llm: Arc<NativeLlmEngine>,
        skills: Arc<crate::skills::SkillService>,
        events: CoreEventSink,
        remembered: Arc<Mutex<HashMap<String, HashSet<String>>>>,
        tasks: TaskTracker,
    ) -> Arc<Self> {
        let data_dir = sessions.data_dir();
        let modality = Arc::new(modality::ModalityFacade::new(providers.clone(), &data_dir));
        let ports = DimPorts::new(sessions, providers, llm, skills, events, remembered);
        Arc::new(Self {
            ports,
            modality,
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
                    self.ports.sessions.clone(),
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
        let data_dir = self.ports.sessions.data_dir();
        let mut builder = AgentBuilder::new(AgentConfig {
            name: "deepchat".into(),
            ..Default::default()
        });
        capabilities::register_names(&mut builder);
        title::install(&mut builder, root, self).await?;
        let catalog = provider::install(&mut builder, root, self).await?;
        modality::install(
            &mut builder,
            root,
            &data_dir,
            self.ports.providers.clone(),
            catalog.clone(),
            self.stopping.child_token(),
        )?;
        let platform = hooks::install(&mut builder).await?;
        let command_rules = Arc::new(PermissionRules::new(Arc::new(DesktopCommandRules(
            self.ports.permission_host.clone(),
        ))));
        builder
            .timeline_store(TimelineStoreBinding::new(store))
            .session_value(Arc::new(HistoryRenderer::default()))
            .session_value(command_rules)
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        // Converge standard harness tools (read/write/edit/glob/grep/exec/exec_stop +
        // persistent shell `execute`) directly onto Dim's native WorkspaceTools + ShellTools!
        workspace_tools::install(
            &mut builder,
            WorkspaceToolsConfig {
                output_root: data_dir.join("artifacts").join("dim-workspace-out"),
                boundary: None,
            },
        );
        builder.require_feature(
            Feature::new("ShellSession").branch("ShellSession", |names| {
                Ok(Box::new(ShellSessionPlugin::session(names)?))
            }),
        );
        capabilities::shell::tools::install(&mut builder);

        DeepChatPlugin::install(&mut builder, catalog, self.ports.clone(), root)
            .map_err(|e| e.to_string())?;
        capabilities::prompt::sources::install(&mut builder);
        defaults::install_with_prompt_capability_no_branch(
            &mut builder,
            ModelProviderPlugin::process,
        );
        context::install(&mut builder, self.registry.clone());
        dim_agent_questions::install(&mut builder);
        recall::install(&mut builder);
        dim_codemode::install_required(&mut builder);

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

/// Per-turn state present ONLY when an active conversational turn is executing.
/// Idle context queries and compaction never fabricate an `ActiveTurn` or `LiveTurn`.
pub(super) struct LiveTurn {
    pub tasks: TaskTracker,
    pub notifications: Option<mpsc::UnboundedSender<Value>>,
    pub turn: Arc<ActiveTurn>,
    pub revision: Arc<AtomicU64>,
    pub pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    pub attention: tokio::sync::watch::Sender<()>,
    pub provided_tools: Vec<ToolDefinition>,
    pub task_input: Option<TaskInput>,
    pub max_rounds: u64,
    pub state: Mutex<Projection>,
    pub line: std::sync::OnceLock<runtime::Line>,
    pub title_ready: tokio::sync::watch::Sender<Option<bool>>,
}

pub(super) fn permission_preset_for_mode(mode: &str) -> PermissionPreset {
    match mode {
        "full_access" => PermissionPreset::FullAccess,
        "auto_approve" => PermissionPreset::AutoReview,
        _ => PermissionPreset::WorkspaceWrite,
    }
}

pub(super) fn permission_mode_rank(mode: &str) -> u8 {
    match mode {
        "full_access" => 2,
        "auto_approve" => 1,
        _ => 0,
    }
}

pub(super) fn preset_max_permission_mode(preset: PermissionPreset) -> &'static str {
    match preset {
        PermissionPreset::FullAccess => "full_access",
        PermissionPreset::AutoReview => "auto_approve",
        PermissionPreset::WorkspaceWrite | PermissionPreset::ReadOnly => "default",
    }
}

pub(super) fn strictest_permission_mode<'a>(a: &'a str, b: &'a str) -> &'a str {
    if permission_mode_rank(a) <= permission_mode_rank(b) {
        a
    } else {
        b
    }
}

pub(super) fn resolve_effective_permission_mode(
    sessions: &SessionService,
    sid: &str,
    parent_hint: Option<&str>,
) -> String {
    let mut effective = "full_access".to_owned();
    let mut found = false;
    let session = sessions.get_session(sid).ok().flatten();
    let parent_id = parent_hint.map(str::to_owned).or_else(|| {
        session
            .as_ref()
            .and_then(|s| s["parentSessionId"].as_str())
            .map(str::to_owned)
    });
    if let Some(s) = session.as_ref()
        && let Some(mode) = s["permissionMode"].as_str()
    {
        effective = mode.to_owned();
        found = true;
    }
    if let Some(pid) = parent_id.as_deref()
        && let Ok(Some(parent)) = sessions.get_session(pid)
        && let Some(mode) = parent["permissionMode"].as_str()
    {
        effective = if found {
            strictest_permission_mode(&effective, mode).to_owned()
        } else {
            mode.to_owned()
        };
        found = true;
    }
    if found {
        effective
    } else {
        "default".to_owned()
    }
}

/// Slim per-session binding replacing the legacy 34-field `Product` God-struct.
/// All long-lived desktop services live behind narrow ports in `self.ports`.
pub(super) struct SessionBinding {
    pub ports: Arc<DimPorts>,
    pub sid: String,
    pub op_id: String,
    pub cancel: CancellationToken,
    pub provider_id: String,
    pub model_id: String,
    pub agent_id: String,
    pub parent: Option<String>,
    pub project_dir: Option<String>,
    pub permission_mode: RwLock<String>,
    pub code_mode: bool,
    pub effective_params: EffectiveGenerationParams,
    pub caps: ModelCapabilities,
    pub session_system_prompt: Option<String>,
    pub input_order: i64,
    pub panels: std::sync::OnceLock<model::PanelCalls>,
    pub fatal: std::sync::OnceLock<String>,
    pub summary_boundaries: Mutex<HashMap<String, i64>>,
    pub live: Option<Arc<LiveTurn>>,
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

impl SessionBinding {
    /// Creates an idle session binding for context usage estimation or manual compaction
    /// WITHOUT fabricating a fake `ActiveTurn` or `LiveTurn`.
    pub(super) fn idle(
        session: &Value,
        input_order: i64,
        ports: Arc<DimPorts>,
        cancel: CancellationToken,
    ) -> Arc<Self> {
        let sid = session["id"].as_str().unwrap_or_default().to_owned();
        let provider_id = session["providerId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let model_id = session["modelId"].as_str().unwrap_or_default().to_owned();
        let agent_id = session["agentId"].as_str().unwrap_or("deepchat").to_owned();
        let (caps, effective_params) = ports.providers.generation_profile(
            &provider_id,
            &model_id,
            &session["generationSettings"],
        );
        let session_system_prompt = session["generationSettings"]["systemPrompt"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let code_mode = ports.sessions.resolve_effective_tool_mode(&sid).0 == "code";
        let parent = session["parentSessionId"].as_str().map(String::from);
        let permission_mode =
            resolve_effective_permission_mode(&ports.sessions, &sid, parent.as_deref());
        Arc::new(Self {
            ports,
            sid,
            op_id: format!("context-{}", uuid::Uuid::new_v4()),
            cancel,
            provider_id,
            model_id,
            agent_id,
            parent,
            project_dir: session["projectDir"].as_str().map(String::from),
            permission_mode: RwLock::new(permission_mode),
            code_mode,
            effective_params,
            caps,
            session_system_prompt,
            input_order,
            panels: Default::default(),
            fatal: Default::default(),
            summary_boundaries: Default::default(),
            live: None,
        })
    }

    pub(super) fn set_permission_mode(&self, mode: String) {
        if let Ok(mut g) = self.permission_mode.write() {
            *g = mode;
        }
    }

    pub(super) fn effective_permission_mode(&self) -> String {
        let resolved = resolve_effective_permission_mode(
            &self.ports.sessions,
            &self.sid,
            self.parent.as_deref(),
        );
        self.set_permission_mode(resolved.clone());
        resolved
    }

    pub(super) fn live(&self) -> Result<&Arc<LiveTurn>, HostError> {
        self.live
            .as_ref()
            .ok_or_else(|| HostError::failed("Dim session has no active conversational turn"))
    }

    pub(super) fn pending_retry(&self) -> Option<&Retry> {
        self.live
            .as_ref()
            .and_then(|live| live.turn.pending_retry())
    }

    pub(super) fn task_input(&self) -> Option<&TaskInput> {
        self.live.as_ref().and_then(|live| live.task_input.as_ref())
    }

    fn record(&self, name: &str, data: Value) -> Result<(), HostError> {
        let live = self.live()?;
        let extension =
            types::ExtensionEvent::new("deepchat", name, data).map_err(HostError::failed)?;
        live.line
            .get()
            .ok_or_else(|| HostError::failed("Dim session is closed"))?
            .timeline()
            .append(EventKind::Extension(extension).into())
            .map_err(|e| self.fail(e.to_string()))?;
        Ok(())
    }

    fn snapshot(&self, message_id: &str, blocks: Vec<Value>) {
        if let Some(live) = &self.live {
            self.ports.projection_sink.emit_snapshot(
                &live.turn.request_id,
                &self.sid,
                message_id,
                &self.provider_id,
                &self.model_id,
                &live.revision,
                blocks,
            );
        }
    }

    fn fail(&self, error: String) -> HostError {
        self.fatal.get_or_init(|| error.clone());
        self.cancel.cancel();
        if let Some(live) = &self.live {
            live.turn.cancel.cancel();
        }
        HostError::failed(error)
    }

    pub(super) fn tool_surface_ctx(&self) -> ports::ToolSurfaceContext {
        let (mode, _) = self.ports.sessions.resolve_effective_tool_mode(&self.sid);
        let provided_tools = self
            .live
            .as_ref()
            .map(|l| l.provided_tools.clone())
            .unwrap_or_default();
        ports::ToolSurfaceContext {
            session_id: self.sid.clone(),
            agent_id: self.agent_id.clone(),
            parent_session_id: self.parent.clone(),
            project_dir: self.project_dir.clone(),
            permission_mode: self.effective_permission_mode(),
            tool_mode: mode.to_owned(),
            code_mode: self.code_mode,
            is_task_input: self.task_input().is_some(),
            provided_tools,
        }
    }

    pub(super) fn uses_dim_native_harness_tools(&self) -> bool {
        let has_provided = self
            .live
            .as_ref()
            .is_some_and(|l| !l.provided_tools.is_empty());
        !self.ports.tool_surface.has_test_override() && !has_provided
    }
}

struct DeepChatPlugin {
    catalog: Arc<provider::Catalog>,
    ports: Arc<DimPorts>,
    scope: Key<runtime::SessionScope>,
    registry_key: Key<ToolRegistry>,
    file_facts: Key<FileAccessFacts>,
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
        ports: Arc<DimPorts>,
        root: &Ctx,
    ) -> rutis::Result<()> {
        runtime::names::register::<Bridge>(builder.catalog_mut(), Some(runtime::SESSION_GROUP));
        let registry = catalog.registry.clone();
        root.on::<session_broadcast::AttentionChanged>(move |event, _| {
            if let Ok(binding) = registry.current(&event.session_id)
                && let Some(live) = &binding.live
            {
                live.attention.send_replace(());
            }
            async { Ok(None) }
        })?;
        let events = catalog.registry.clone();
        let proj_ports = ports.clone();
        builder.require_feature(
            Feature::new("DeepChat")
                .session("DeepChatPlugin", move |names| {
                    Ok(Box::new(Self {
                        catalog: catalog.clone(),
                        ports: ports.clone(),
                        scope: names.key()?,
                        registry_key: names.key()?,
                        file_facts: names.key()?,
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
                        ports: proj_ports.clone(),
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
            self.registry_key.erase(),
            self.guide.erase(),
            self.driver.erase(),
            self.resolver.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let id = ctx.require_at(&self.scope)?.session_id();
            let registry = self.catalog.registry.clone();
            let binding = registry
                .current(&id)
                .map_err(|e| rutis::Error::msg(e.to_string()))?;
            let bridge = Arc::new(Bridge {
                id,
                registry,
                ports: self.ports.clone(),
                started: Default::default(),
                child_access: Default::default(),
                panels: binding.panel_calls().clone(),
            });
            ctx.provide(self.catalog.session(binding.agent_id.clone()))?;
            ctx.provide_at(
                self.file_facts.clone(),
                Arc::new(FileAccessFacts(Arc::new(DesktopFileAccessFacts {
                    session_id: binding.sid.clone(),
                    project_dir: binding.project_dir.clone(),
                    tools: self.ports.tool_surface.clone(),
                }))),
            )?;
            self.provide_compaction(ctx, bridge.clone())?;
            ctx.provide_at(self.bridge.clone(), bridge.clone())?;
            ctx.provide_at(
                self.hooks.clone(),
                Arc::new(capabilities::hooks::HookSources::new(bridge.clone())),
            )?;
            // Register DeepChat's product & MCP tool surface into Dim's ToolRegistry
            // via ToolProvider — cleanly separated from Dim's native WorkspaceTools ToolHost!
            let tool_registry = ctx.require_at(&self.registry_key)?;
            ToolRegistry::register_source(
                &tool_registry,
                ctx,
                "deepchat",
                Arc::new(tools::DeepChatToolProvider::new(bridge.clone())),
            )?;
            // Forward dynamic tool catalog changes (MCP connect/disconnect, plugin toggles,
            // tool lister/policy updates) directly to Dim's ToolProviderChanged event!
            let mut changes = self.ports.tool_surface.subscribe_catalog_changes();
            let mut mcp_changes = self.ports.tool_surface.subscribe_mcp_catalog_changes();
            let event_name = tool_provider_changes(ctx.instance());
            let notify_ctx = ctx.clone();
            let stop = ctx.cancellation_token();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => break,
                        res = changes.recv() => {
                            if matches!(res, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                                break;
                            }
                            let _ = notify_ctx.emit(ToolProviderChanged {
                                name: event_name.clone(),
                            });
                        }
                        res = async {
                            match mcp_changes.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            match res {
                                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    let _ = notify_ctx.emit(ToolProviderChanged {
                                        name: event_name.clone(),
                                    });
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                    mcp_changes = None;
                                }
                            }
                        }
                    }
                }
            });
            ctx.provide_at(self.context.clone(), Arc::new(PrepareContextHost(bridge)))?;
            Ok(Effect::Done)
        })
    }
}

struct Bridge {
    id: String,
    registry: Arc<Registry>,
    ports: Arc<DimPorts>,
    started: std::sync::atomic::AtomicBool,
    child_access: tokio::sync::RwLock<()>,
    panels: model::PanelCalls,
}

impl runtime::PublicService for Bridge {}

impl Bridge {
    fn current(&self) -> Result<Arc<SessionBinding>, HostError> {
        self.registry
            .current(&self.id)
            .map_err(HostError::Cancelled)
    }
}

impl SessionBinding {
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
        config.model = provider::selection_for_provider(
            &self.ports.providers,
            &self.provider_id,
            &self.model_id,
            &self.caps,
            &self.effective_params,
        );
        config
            .model
            .metadata
            .get_or_insert_with(Default::default)
            .session_id = Some(id.into());

        let effective_mode = self.effective_permission_mode();
        config.permission_policy.preset = permission_preset_for_mode(&effective_mode);

        let disabled = self.disabled_tools().unwrap_or_default();
        let (mode, _) = self.ports.sessions.resolve_effective_tool_mode(&self.sid);
        let uses_native = self.uses_dim_native_harness_tools();

        // Always exclude Dim's CLI resource-request tool (DeepChat manages workspaces in UI).
        config
            .excluded_tools
            .push(workspace_tools::REQUEST_RESOURCE_ACCESS_TOOL.into());

        if uses_native {
            for native in crate::tools::DIM_NATIVE_HARNESS_TOOLS {
                if native == workspace_tools::REQUEST_RESOURCE_ACCESS_TOOL {
                    continue;
                }
                let blocked_in_minimal = mode == "minimal"
                    && matches!(native, "write" | "edit" | "exec" | "exec_stop" | "execute");
                if blocked_in_minimal || crate::tools::is_tool_disabled(native, &disabled) {
                    config.excluded_tools.push(native.into());
                }
            }
            for name in DIM_SESSION_TOOLS {
                if crate::tools::is_tool_disabled(name, &disabled)
                    || (name == "ask_user" && mode == "minimal")
                {
                    config.excluded_tools.push(name.into());
                }
            }
            // Exclude Dim modality tools whenever minimal mode or explicitly disabled.
            for name in DIM_MODALITY_TOOLS {
                if mode == "minimal" || crate::tools::is_tool_disabled(name, &disabled) {
                    config.excluded_tools.push(name.into());
                }
            }
        } else {
            // Scripted test override or explicit provided_tools: exclude Dim native tools
            // so the test's mock tool catalog/executor governs every call deterministically.
            for native in crate::tools::DIM_NATIVE_HARNESS_TOOLS {
                if !config.excluded_tools.iter().any(|t| t == native) {
                    config.excluded_tools.push(native.into());
                }
            }
            for name in DIM_MODALITY_TOOLS {
                config.excluded_tools.push(name.into());
            }
            for name in DIM_SESSION_TOOLS {
                if crate::tools::is_tool_disabled(name, &disabled)
                    || (name == "ask_user" && mode == "minimal")
                {
                    config.excluded_tools.push(name.into());
                }
            }
        }

        // Only auto-allow non-mutating session control tools in Dim's policy;
        // mutating tools go through ReadOnly/CommandRules + DeepChat's Permission::advise (incl. JEV!).
        let allowed = &mut config.permission_policy.allowed_tools;
        if self.code_mode && self.code_enabled() {
            config.tool_mode = types::ToolMode::Codemode;
            allowed.push(RUN_JS_TOOL.into());
        } else {
            config.excluded_tools.push(RUN_JS_TOOL.into());
        }
        allowed.sort();
        config.excluded_tools.sort();
        config.excluded_tools.dedup();
        config
    }

    pub(super) fn supports_dim_provider_web_search(&self) -> bool {
        self.ports
            .providers
            .get_provider(&self.provider_id)
            .ok()
            .flatten()
            .is_some_and(|rec| provider::is_official_deepseek_responses_route(&rec, &self.model_id))
    }

    async fn checked_input(
        &self,
        checks: &SubmitChecks,
        payload: &Value,
        mode: InputMode,
        submission: String,
    ) -> Result<InputMessageData, SubmitCheckError> {
        let mut input = self.input_async(payload, mode).await;
        input.submission_id = Some(submission);
        if mode == InputMode::Queue
            && let Some(source) = self.task_input()
        {
            input.blocks.push(source.marker());
            if self.pending_retry().is_none() {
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
                capabilities::host::cancelled_on(&self.cancel),
            )
            .await?;
        input.user = answer.user;
        input.references = answer.references;
        Ok(input)
    }

    async fn deliver_reports(&self, line: &runtime::Line, mode: InputMode) -> Result<(), String> {
        let context = line.context();
        let waking = matches!(self.task_input(), Some(TaskInput::Report { .. }));
        let replay = self
            .pending_retry()
            .and(self.task_input())
            .filter(|_| waking);
        while !self.cancel.is_cancelled() {
            let next;
            let report = if let Some(retry) = replay {
                retry
            } else {
                next = self.ports.sessions.next_report(&self.sid, waking)?;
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
        let live = self.live().map_err(|e| e.to_string())?;
        let context = line.context();
        live.line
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
        if matches!(live.task_input, Some(TaskInput::Report { .. })) {
            self.deliver_reports(line, InputMode::Steer).await?;
        } else {
            let submission = live
                .turn
                .submission_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| live.turn.request_id.clone());
            let data = self
                .checked_input(checks, &input, InputMode::Queue, submission)
                .await
                .map_err(|e| e.to_string())?;
            if live.turn.retry.is_none() {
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
        loop {
            let entry = tokio::select! {
                biased;
                _ = live.turn.cancel.cancelled() => {
                    context.stop("Stopped".into()).await.map_err(|e| e.to_string())?;
                    let head = context.idle().await.map_err(|e| e.to_string())?;
                    context.wait_dispatched(head).await.map_err(|e| e.to_string())?;
                    break;
                }
                Some(entry) = steers.recv() => entry,
                head = context.idle() => {
                    let head = head.map_err(|e| e.to_string())?;
                    context.wait_dispatched(head).await.map_err(|e| e.to_string())?;
                    let mut sender = live.turn.line_inputs.lock().unwrap();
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
                        _ if live.turn.cancel.is_cancelled() => continue,
                        _ => return Err(error.to_string()),
                    }
                }
            };
            live.state
                .lock()
                .unwrap()
                .steers
                .insert(entry.message_id.clone(), entry);
            context.input(data).await.map_err(|e| e.to_string())?;
        }
        if let Some(error) = self.fatal.get() {
            return Err(error.clone());
        }
        if live.turn.cancel.is_cancelled() {
            return Ok(TurnOutcome::Cancelled {
                reason: "Stopped".into(),
            });
        }
        live.state
            .lock()
            .unwrap()
            .outcome
            .take()
            .ok_or_else(|| "Dim stopped without a turn outcome".into())
    }
}

impl Runtime {
    fn bind<'a>(&'a self, id: &'a str, binding: &Arc<SessionBinding>) -> Binding<'a> {
        self.registry.idle.lock().unwrap().remove(id);
        self.registry
            .active
            .lock()
            .unwrap()
            .insert(id.to_owned(), Arc::downgrade(binding));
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

    pub(in crate::chat) async fn run(
        self: &Arc<Self>,
        binding: &Arc<SessionBinding>,
        input: Value,
        steers: &mut mpsc::UnboundedReceiver<LineCommand>,
    ) -> Result<TurnOutcome, String> {
        let live = binding.live().map_err(|e| e.to_string())?;
        let host = self.host().await?;
        let id = sha256_hex(&binding.sid);
        if live.turn.cancel.is_cancelled() || self.stopping.is_cancelled() {
            return Ok(TurnOutcome::Cancelled {
                reason: "Stopped".into(),
            });
        }
        let _binding = self.bind(&id, binding);
        let result = async {
            // Warm uncached plugin-managed MCP servers allowed by this session's McpToolScope
            // asynchronously BEFORE Dim invokes sync `ToolProvider::sets()`.
            let surface_ctx = binding.tool_surface_ctx();
            binding
                .ports
                .tool_surface
                .refresh_tool_catalog(&surface_ctx, binding.cancel.clone())
                .await;
            let session = host.open(&id, binding).await?;
            let line = session
                .line(types::ROOT_BRANCH_ID)
                .map_err(|e| e.to_string())?;
            let checks = session
                .session_service::<SubmitChecks>()
                .map_err(|e| e.to_string())?;
            let startup = session
                .session_service::<Bridge>()
                .map_err(|e| e.to_string())?
                .startup(binding, &host.platform)
                .await
                .map_err(|e| e.to_string())?;
            binding.submit(&line, &checks, startup, input, steers).await
        }
        .await;
        live.title_ready
            .send_replace(Some(matches!(&result, Ok(TurnOutcome::Completed { .. }))));
        live.pending_interactions
            .lock()
            .unwrap()
            .retain(|_, p| p.session_id != binding.sid || p.acp);
        live.attention.send_replace(());
        if result.is_err()
            && let Some(session) = host.agent.get_session(&id)
        {
            let _ = session.close().await;
        }
        if binding.pending_retry().is_some() {
            host.store.forget(&id);
        }
        result
    }

    pub async fn lock(&self, sid: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.registry.gate(&sha256_hex(sid)).lock_owned().await
    }

    /// Synchronizes an already-open Dim session (and any active child bindings) with the
    /// session's current persisted `permission_mode` so mid-session switches in the UI
    /// take effect immediately without stale cached policies.
    pub(in crate::chat) async fn sync_session_permission_mode(&self, sid: &str) {
        let mut target_sids = vec![sid.to_owned()];
        if let Ok(active) = self.registry.active.lock() {
            for weak in active.values() {
                if let Some(binding) = weak.upgrade()
                    && binding.parent.as_deref() == Some(sid)
                    && !target_sids.contains(&binding.sid)
                {
                    target_sids.push(binding.sid.clone());
                }
            }
        }
        for target_sid in target_sids {
            let dim_id = sha256_hex(&target_sid);
            let parent_hint = self
                .registry
                .current(&dim_id)
                .ok()
                .and_then(|b| b.parent.clone());
            let effective_mode = resolve_effective_permission_mode(
                &self.ports.sessions,
                &target_sid,
                parent_hint.as_deref(),
            );
            if let Ok(binding) = self.registry.current(&dim_id) {
                binding.set_permission_mode(effective_mode.clone());
            }
            if let Some(host) = self.host.get()
                && let Some(session) = host.agent.get_session(&dim_id)
                && let Ok(line) = session.line(types::ROOT_BRANCH_ID)
                && let Ok(permission) = line.service::<capabilities::permission::Permission>()
            {
                let desired_preset = permission_preset_for_mode(&effective_mode);
                let _ = history::sync_permission_preset(&permission, desired_preset).await;
            }
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}
