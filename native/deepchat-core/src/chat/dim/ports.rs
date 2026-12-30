//! Narrow Host Service Traits separating the Dim engine from DeepChat's product layer.
//!
//! DeepChat owns product domains (providers/OAuth, plugins, MCP, skills, memory, KB,
//! browser/CUA, UI projection, and SQLCipher storage) and feeds them into the embedded
//! Dim runtime strictly through these narrow ports.

use super::*;
use capabilities::{
    host::{
        HostError, HostFuture, ModalityConnection, ModalityTarget, ModelConnection,
        ResolvedModelConnection,
    },
    model_provider::service::{SelectableReply, SelectableRequest},
    permission::AdviceReply,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::broadcast;
use types::{CommandRule, ModelId, ModelRequest, ModelSelection, ToolCall};

/// Session/turn metadata supplied when inspecting or filtering the DeepChat tool surface.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct ToolSurfaceContext {
    pub session_id: String,
    pub agent_id: String,
    pub parent_session_id: Option<String>,
    pub project_dir: Option<String>,
    pub permission_mode: String,
    pub tool_mode: String,
    pub code_mode: bool,
    pub is_task_input: bool,
    pub provided_tools: Vec<ToolDefinition>,
}

/// Session metadata supplied when evaluating a permission check or JEV review.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct PermissionCheckContext {
    pub session_id: String,
    pub agent_id: String,
    pub parent_session_id: Option<String>,
    pub project_dir: Option<String>,
    pub permission_mode: String,
    pub code_mode: bool,
    pub code_enabled: bool,
    pub allowed_tools: HashSet<String>,
    pub recent_context: Vec<String>,
}

/// Outcome of deterministic DeepChat product/workspace permission evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PermissionVerdict {
    Allow,
    /// Direct user confirmation required (never delegated to JEV auto-review).
    /// `explicit_plugin` is true for explicit plugin `"ask"` policies (e.g. non-Freefall
    /// plugins in all modes, or macOS Freefall outside `full_access`).
    Ask {
        reason: String,
        explicit_plugin: bool,
    },
    /// Eligible for JEV AI auto-review (`auto_approve` / `助手代审` mode only); fails closed
    /// to user confirmation when JEV is unconfigured, uncertain, or unavailable.
    ReviewWithJev {
        reason: String,
    },
    Deny {
        reason: String,
    },
}

/// Narrow port for model catalog, connection resolution, OAuth lease recovery,
/// embeddings, and modality connections.
#[allow(dead_code)]
pub(crate) trait DimModelHost: Send + Sync + 'static {
    fn model_selection(&self, target: &ModelId) -> ModelSelection;

    fn resolve_connection<'a>(
        &'a self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'a, ResolvedModelConnection>;

    fn resolve_modality_connection<'a>(
        &'a self,
        target: ModalityTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'a, ModalityConnection>;

    fn selectable_models<'a>(
        &'a self,
        request: SelectableRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'a, SelectableReply>;

    fn agent_title_model(&self, agent_id: &str) -> Option<ModelId>;

    fn resolve_decision_connection<'a>(
        &'a self,
        provider_id: &'a str,
        model_id: &'a str,
        cancel: CancellationToken,
    ) -> HostFuture<'a, ModelConnection>;
}

/// Narrow port for DeepChat's product & scoped MCP tool catalog registered into
/// Dim's `ToolRegistry` via `ToolRegistry::register_source`.
pub(crate) trait DimToolSurface: Send + Sync + 'static {
    /// Lists per-session authorized DeepChat product tools and scoped MCP tools.
    /// Does NOT include Dim's native workspace/shell harness tools.
    fn product_tools(&self, ctx: &ToolSurfaceContext) -> Vec<ToolDefinition>;

    /// Executes a single authorized DeepChat product or MCP tool.
    fn execute_product_tool<'a>(
        &'a self,
        session_id: &'a str,
        call_id: &'a str,
        message_id: &'a str,
        tool_name: &'a str,
        args: Value,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

    /// Optional plugin-level policy override (`"allow" | "ask" | "deny"`).
    fn tool_policy(&self, tool_name: &str) -> Option<String>;

    /// Whether `tool_name` belongs to the macOS Freefall computer-use plugin whose `"ask"`
    /// policy is satisfied by a `full_access` session grant.
    fn is_freefall_computer_use_tool(&self, _tool_name: &str) -> bool {
        false
    }

    /// Validates whether `target` lies inside DeepChat's registered workspaces,
    /// session project dir, default chat workspace, or app artifacts.
    fn check_workspace_path(
        &self,
        session_id: &str,
        project_dir: Option<&str>,
        target: &Path,
    ) -> Result<PathBuf, String>;

    /// Returns registered workspace roots for a session (used by Dim's `FileAccessFacts`).
    fn workspace_roots(&self, session_id: &str, cwd: &Path) -> Vec<PathBuf>;

    /// Monotonic catalog version for `ToolSourceSet.version` and `ToolProviderChanged`.
    fn catalog_version(&self) -> u64;

    /// Asynchronously warms uncached scoped MCP servers before sync `ToolProvider::sets()`.
    fn refresh_tool_catalog<'a>(
        &'a self,
        _ctx: &'a ToolSurfaceContext,
        _cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }

    /// Subscribe to dynamic tool catalog version bumps (MCP start/stop, plugin toggles).
    fn subscribe_catalog_changes(&self) -> broadcast::Receiver<u64>;

    /// Optional subscription to `McpService` catalog version bumps for Dim `ToolProviderChanged`.
    fn subscribe_mcp_catalog_changes(&self) -> Option<broadcast::Receiver<u64>> {
        None
    }

    /// Bumps the catalog version and notifies active Dim sessions to refresh tool bindings.
    fn notify_catalog_changed(&self);

    /// Whether a test override executor is installed (used to keep test mocks deterministic).
    fn has_test_override(&self) -> bool {
        false
    }
}

/// Narrow port for per-turn DeepChat context contributions (skills, skill draft guidance,
/// automatic memory recall, and enabled intact Codex/Claude plugin hooks).
pub(crate) trait DimContextHost: Send + Sync + 'static {
    fn run_skills(&self, session_id: &str, project_dir: Option<&str>) -> crate::skills::RunSkills;

    #[allow(dead_code)]
    fn skill_drafts_enabled(&self) -> bool;

    fn skill_draft_guidance(&self) -> &'static str;

    fn recall_memory<'a>(
        &'a self,
        agent_id: &'a str,
        session_id: &'a str,
        query: &'a str,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>>;

    fn hook_sources<'a>(
        &'a self,
        cancel: CancellationToken,
    ) -> HostFuture<'a, Vec<crate::plugins::EnabledPluginHookSource>>;
}

/// Narrow port for permission rules (`ReadCommandRules`), policy evaluation,
/// session-remembered approvals, and optional JEV AI permission review.
pub(crate) trait DimPermissionHost: Send + Sync + 'static {
    fn command_rules<'a>(&'a self, cancel: CancellationToken) -> HostFuture<'a, Vec<CommandRule>>;

    fn evaluate_policy(&self, ctx: &PermissionCheckContext, call: &ToolCall) -> PermissionVerdict;

    fn review_with_jev<'a>(
        &'a self,
        ctx: &'a PermissionCheckContext,
        call: &'a ToolCall,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = AdviceReply> + Send + 'a>>;

    fn approval_key(&self, ctx: &PermissionCheckContext, name: &str, args: &str) -> String;

    fn is_remembered(&self, session_id: &str, key: &str) -> bool;

    fn remember_approval(&self, session_id: &str, key: String);
}

/// Narrow async OCR port. Replaces the legacy blocking `std::thread::spawn` + nested
/// Tokio runtime callback with direct async execution on the host runtime.
pub(crate) trait DimOcrHost: Send + Sync + 'static {
    fn extract_path<'a>(
        &'a self,
        path: &'a Path,
        cancel: CancellationToken,
    ) -> HostFuture<'a, String>;
}

/// Narrow sink for projecting committed Dim events into DeepChat's UI, database
/// transcripts, tool tape, HTML panels, delegation progress, and interaction docks.
pub(crate) trait DimProjectionSink: Send + Sync + 'static {
    #[allow(clippy::too_many_arguments)]
    fn emit_snapshot(
        &self,
        request_id: &str,
        session_id: &str,
        message_id: &str,
        provider_id: &str,
        model_id: &str,
        revision: &Arc<AtomicU64>,
        blocks: Vec<Value>,
    );

    fn persist_blocks(&self, message_id: &str, blocks: &[Value]) -> Result<(), String>;

    #[allow(clippy::too_many_arguments)]
    fn record_tape(
        &self,
        session_id: &str,
        kind: &str,
        run_id: &str,
        message_id: &str,
        call_id: &str,
        tool_name: &str,
        status: &str,
        elapsed_ms: Option<i64>,
        error: Option<&str>,
        summary: Option<&str>,
    ) -> Result<(), String>;

    fn bind_html_panel(&self, session_id: &str, panel_id: &str, message_id: &str, block_id: &str);

    fn update_delegation_progress(
        &self,
        delegation_id: &str,
        seq: i64,
        run_id: &str,
        status: &str,
    ) -> Result<(), String>;
}

/// Default `DimProjectionSink` backed by `SessionService` and `CoreEventSink`.
pub(crate) struct DesktopProjectionSink {
    pub sessions: Arc<SessionService>,
    pub events: CoreEventSink,
}

impl DimProjectionSink for DesktopProjectionSink {
    fn emit_snapshot(
        &self,
        request_id: &str,
        session_id: &str,
        message_id: &str,
        provider_id: &str,
        model_id: &str,
        revision: &Arc<AtomicU64>,
        blocks: Vec<Value>,
    ) {
        emit_stream_snapshot(
            &self.events,
            request_id,
            session_id,
            message_id,
            provider_id,
            model_id,
            revision,
            blocks,
        );
    }

    fn persist_blocks(&self, message_id: &str, blocks: &[Value]) -> Result<(), String> {
        self.sessions.update_message_content(
            message_id,
            &json!(blocks).to_string(),
            "pending",
            None,
        )
    }

    fn record_tape(
        &self,
        session_id: &str,
        kind: &str,
        run_id: &str,
        message_id: &str,
        call_id: &str,
        tool_name: &str,
        status: &str,
        elapsed_ms: Option<i64>,
        error: Option<&str>,
        summary: Option<&str>,
    ) -> Result<(), String> {
        self.sessions
            .record_tool_tape_entry(
                session_id, kind, run_id, message_id, call_id, tool_name, status, elapsed_ms,
                error, summary,
            )
            .map(|_| ())
    }

    fn bind_html_panel(&self, session_id: &str, panel_id: &str, message_id: &str, block_id: &str) {
        self.sessions
            .bind_html_render_panel_block(session_id, panel_id, message_id, block_id);
    }

    fn update_delegation_progress(
        &self,
        delegation_id: &str,
        seq: i64,
        run_id: &str,
        status: &str,
    ) -> Result<(), String> {
        self.sessions
            .delegation_progress(delegation_id, seq, run_id, status)
    }
}

/// No-op async OCR host used in lightweight unit harnesses that do not wire OCR.
pub(crate) struct NoopOcrHost;

impl DimOcrHost for NoopOcrHost {
    fn extract_path<'a>(&'a self, _: &'a Path, _: CancellationToken) -> HostFuture<'a, String> {
        Box::pin(async { Ok(String::new()) })
    }
}

/// Default `DimContextHost` delegating directly to `SkillService`, optional `MemoryService`
/// recall, and `PluginSupervisor` hook sources.
pub(crate) struct DesktopContextHost {
    pub skills: Arc<crate::skills::SkillService>,
    pub memory_recall: RwLock<Option<MemoryRecallCallback>>,
    pub plugins: std::sync::OnceLock<Weak<crate::plugins::PluginSupervisor>>,
}

impl DesktopContextHost {
    pub fn new(skills: Arc<crate::skills::SkillService>) -> Self {
        Self {
            skills,
            memory_recall: RwLock::new(None),
            plugins: std::sync::OnceLock::new(),
        }
    }
}

impl DimContextHost for DesktopContextHost {
    fn run_skills(&self, session_id: &str, project_dir: Option<&str>) -> crate::skills::RunSkills {
        let dir_val = project_dir.map(|s| Value::String(s.to_owned()));
        self.skills.run_skills(session_id, dir_val.as_ref())
    }

    fn skill_drafts_enabled(&self) -> bool {
        self.skills.drafts_enabled()
    }

    fn skill_draft_guidance(&self) -> &'static str {
        self.skills.draft_guidance()
    }

    fn recall_memory<'a>(
        &'a self,
        agent_id: &'a str,
        session_id: &'a str,
        query: &'a str,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>> {
        let callback = self.memory_recall.read().ok().and_then(|g| g.clone());
        let agent_id = agent_id.to_owned();
        let session_id = session_id.to_owned();
        let query = query.to_owned();
        Box::pin(async move {
            let Some(cb) = callback else {
                return Ok(None);
            };
            tokio::select! {
                _ = cancel.cancelled() => Ok(None),
                res = cb(agent_id, session_id, query) => res,
            }
        })
    }

    fn hook_sources<'a>(
        &'a self,
        cancel: CancellationToken,
    ) -> HostFuture<'a, Vec<crate::plugins::EnabledPluginHookSource>> {
        let plugins = self.plugins.get().and_then(Weak::upgrade);
        Box::pin(async move {
            let Some(plugins) = plugins else {
                return Ok(Vec::new());
            };
            tokio::select! {
                _ = cancel.cancelled() => Err(HostError::Cancelled("Stopped".into())),
                result = tokio::task::spawn_blocking(move || plugins.enabled_hook_sources()) => {
                    result.map_err(|_| HostError::failed("Cannot verify plugin hooks"))
                }
            }
        })
    }
}

/// Resolves the per-session `McpToolScope` from session metadata (`agentId`, `parentSessionId`,
/// and optional `allowedMcpServers`). Child/delegated sessions fail closed with zero ambient
/// global or plugin MCP servers unless explicitly authorized.
pub(crate) fn resolve_session_mcp_scope(
    sessions: &SessionService,
    mcp: &crate::mcp::McpService,
    session_id: &str,
) -> crate::mcp::McpToolScope {
    if session_id.trim().is_empty() {
        return crate::mcp::McpToolScope::global();
    }
    let Some(session) = sessions.get_session(session_id).ok().flatten() else {
        return mcp.resolve_scope_for_session(session_id, None, false, None);
    };
    let agent_id = session
        .get("agentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_child = session
        .get("parentSessionId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
        || session.get("sessionKind").and_then(Value::as_str) == Some("subagent");
    let child_allowed = session
        .get("allowedMcpServers")
        .or_else(|| session.pointer("/subagentMeta/allowedMcpServers"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<HashSet<String>>()
        });
    mcp.resolve_scope_for_session(session_id, agent_id, is_child, child_allowed)
}

/// Default `DimToolSurface` backed by DeepChat's product tools, `SkillService` drafts,
/// workspace boundary checker, and scoped `McpService` catalog.
pub(crate) struct DesktopToolSurface {
    pub sessions: Arc<SessionService>,
    pub skills: Arc<crate::skills::SkillService>,
    pub mcp: std::sync::OnceLock<Arc<crate::mcp::McpService>>,
    pub tool_lister: RwLock<Option<ToolListerCallback>>,
    pub tool_executor: RwLock<Option<ToolExecutorCallback>>,
    pub tool_policy: RwLock<Option<ToolPolicy>>,
    pub workspace_checker: RwLock<Option<crate::tools::WorkspaceBoundaryChecker>>,
    pub workspace_roots_provider: RwLock<Option<crate::chat::WorkspaceRootsProvider>>,
    pub test_override: std::sync::atomic::AtomicBool,
    version: AtomicU64,
    changes: broadcast::Sender<u64>,
}

impl DesktopToolSurface {
    pub fn new(sessions: Arc<SessionService>, skills: Arc<crate::skills::SkillService>) -> Self {
        let (changes, _) = broadcast::channel(64);
        Self {
            sessions,
            skills,
            mcp: std::sync::OnceLock::new(),
            tool_lister: RwLock::new(None),
            tool_executor: RwLock::new(None),
            tool_policy: RwLock::new(None),
            workspace_checker: RwLock::new(None),
            workspace_roots_provider: RwLock::new(None),
            test_override: std::sync::atomic::AtomicBool::new(false),
            version: AtomicU64::new(1),
            changes,
        }
    }

    pub fn set_mcp(&self, mcp: Arc<crate::mcp::McpService>) {
        let _ = self.mcp.set(mcp);
        self.notify_catalog_changed();
    }

    pub fn set_lister(&self, lister: ToolListerCallback) {
        if let Ok(mut g) = self.tool_lister.write() {
            *g = Some(lister);
        }
        self.notify_catalog_changed();
    }

    pub fn set_executor(&self, executor: ToolExecutorCallback) {
        if let Ok(mut g) = self.tool_executor.write() {
            *g = Some(executor);
        }
    }

    pub fn set_test_executor(&self, executor: ToolExecutorCallback) {
        self.test_override.store(true, Ordering::Release);
        self.set_executor(executor);
        self.notify_catalog_changed();
    }

    pub fn set_policy(&self, policy: ToolPolicy) {
        if let Ok(mut g) = self.tool_policy.write() {
            *g = Some(policy);
        }
        self.notify_catalog_changed();
    }

    pub fn set_workspace_checker(&self, checker: crate::tools::WorkspaceBoundaryChecker) {
        if let Ok(mut g) = self.workspace_checker.write() {
            *g = Some(checker);
        }
    }

    pub fn set_workspace_roots_provider(&self, provider: crate::chat::WorkspaceRootsProvider) {
        if let Ok(mut g) = self.workspace_roots_provider.write() {
            *g = Some(provider);
        }
    }
}

fn resolve_user_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .filter(|p| p.is_absolute())
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .filter(|p| p.is_absolute())
    }
}

/// Expands tilde prefixes (`~`, `~/...`, `~\...`) and, on Windows, normalizes verbatim / MSYS /
/// Cygwin drive forms (`\\?\...`, `/cygdrive/<d>/...`, `/<d>:/...`, `/<d>/...`) to match Dim's
/// `host_platform::path` and `exec::resolve_cwd` BEFORE joining against `project_dir`.
pub(super) fn preprocess_workspace_target(
    target: &Path,
    home: Option<&Path>,
    windows: bool,
) -> Result<PathBuf, String> {
    let raw = target.to_string_lossy();
    if raw == "~" {
        let Some(home_dir) = home.filter(|p| !p.as_os_str().is_empty()) else {
            return Err("Access denied: cannot resolve home directory for '~' path".into());
        };
        return Ok(home_dir.to_path_buf());
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        let Some(home_dir) = home.filter(|p| !p.as_os_str().is_empty()) else {
            return Err(format!(
                "Access denied: cannot resolve home directory for '{}'",
                target.display()
            ));
        };
        let rest = if windows {
            rest.replace('/', "\\")
        } else {
            rest.to_owned()
        };
        return Ok(home_dir.join(rest));
    }
    if windows {
        return normalize_windows_workspace_target(&raw);
    }
    Ok(target.to_path_buf())
}

fn normalize_windows_workspace_target(input: &str) -> Result<PathBuf, String> {
    if let Some(rest) = input.strip_prefix(r"\\?\") {
        if let Some(unc) = rest
            .strip_prefix(r"UNC\")
            .or_else(|| rest.strip_prefix("UNC/"))
        {
            return Ok(PathBuf::from(format!(
                r"\\?\UNC\{}",
                unc.replace('/', "\\")
            )));
        }
        if let [drive, b':', b'\\' | b'/', ..] = rest.as_bytes()
            && drive.is_ascii_alphabetic()
        {
            return Ok(PathBuf::from(format!(
                "{}:\\{}",
                (*drive as char).to_ascii_uppercase(),
                rest[3..].replace('/', "\\")
            )));
        }
        return Err(format!(
            "Access denied: unsupported Windows verbatim path '{input}'"
        ));
    }
    if input.starts_with(r"\\.\") || input.starts_with("//./") {
        return Err(format!(
            "Access denied: unsupported Windows device path '{input}'"
        ));
    }
    if let Some(rest) = input.strip_prefix("/cygdrive/")
        && let Some(drive) = rest.chars().next().filter(char::is_ascii_alphabetic)
        && (rest.len() == 1 || matches!(rest.as_bytes()[1], b'/' | b'\\'))
    {
        let tail = rest.get(2..).unwrap_or("");
        return Ok(PathBuf::from(format!(
            "{}:\\{}",
            drive.to_ascii_uppercase(),
            tail.replace('/', "\\")
        )));
    }
    let bytes = input.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        if bytes.len() == 3 || !matches!(bytes[3], b'/' | b'\\') {
            return Err(format!(
                "Access denied: drive-relative path is not supported: '{input}'"
            ));
        }
        return Ok(PathBuf::from(format!(
            "{}:\\{}",
            (bytes[1] as char).to_ascii_uppercase(),
            input[4..].replace('/', "\\")
        )));
    }
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || matches!(bytes[2], b'/' | b'\\'))
    {
        let tail = input.get(3..).unwrap_or("");
        return Ok(PathBuf::from(format!(
            "{}:\\{}",
            (bytes[1] as char).to_ascii_uppercase(),
            tail.replace('/', "\\")
        )));
    }
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || !matches!(bytes[2], b'\\' | b'/'))
    {
        return Err(format!(
            "Access denied: drive-relative path is not supported: '{input}'"
        ));
    }
    if (input.starts_with('/') && !input.starts_with("//"))
        || (input.starts_with('\\') && !input.starts_with(r"\\"))
    {
        return Err(format!(
            "Access denied: drive-less root-relative path is not supported on Windows: '{input}'"
        ));
    }
    Ok(PathBuf::from(input))
}

impl DimToolSurface for DesktopToolSurface {
    fn product_tools(&self, ctx: &ToolSurfaceContext) -> Vec<ToolDefinition> {
        let mut disabled = HashSet::new();
        for id in [Some(&ctx.session_id), ctx.parent_session_id.as_ref()]
            .into_iter()
            .flatten()
        {
            let Ok(Some(session)) = self.sessions.get_session(id) else {
                return Vec::new();
            };
            if let Some(arr) = session["disabledAgentTools"].as_array() {
                disabled.extend(arr.iter().filter_map(Value::as_str).map(String::from));
            }
        }

        let (mode, _) = self.sessions.resolve_effective_tool_mode(&ctx.session_id);
        if (mode == "code") != ctx.code_mode {
            return Vec::new();
        }
        let orchestration = self
            .sessions
            .is_orchestration_allowed(&ctx.session_id, mode)
            .is_ok();
        let image = self
            .sessions
            .resolve_image_generation_target(Some(&ctx.session_id))
            .is_some();
        let video = self
            .sessions
            .resolve_video_generation_target(Some(&ctx.session_id))
            .is_some();

        let mut tools = if ctx.provided_tools.is_empty() {
            self.tool_lister
                .read()
                .ok()
                .and_then(|g| g.clone())
                .map(|l| l(&ctx.session_id, mode))
                .unwrap_or_default()
        } else {
            ctx.provided_tools
                .iter()
                .filter(|tool| self.tool_policy(&tool.name).as_deref() != Some("deny"))
                .cloned()
                .collect()
        };

        let mut names = HashSet::new();
        tools.retain(|t| {
            if t.name == "skill_manage"
                && (ctx.parent_session_id.is_some()
                    || ctx.is_task_input
                    || !self.skills.drafts_enabled())
            {
                return false;
            }
            // Dim's native workspace/shell tools (`read`, `write`, `edit`, `glob`, `grep`,
            // `exec`, `exec_stop`, `execute`, `request_resource_access`), session tools
            // (`ask_user`, `recall`), modality tools (`modality`, `image_understand`), and
            // `run_js` are fixed contributions on Dim's ToolRegistry. Never re-offer them in
            // the `"deepchat"` ToolSourceSet, or ToolRegistry::validate rejects the whole set.
            let is_dim_fixed = crate::tools::is_dim_native_harness_tool(&t.name)
                || t.name == RUN_JS_TOOL
                || DIM_SESSION_TOOLS.contains(&t.name.as_str())
                || DIM_MODALITY_TOOLS.contains(&t.name.as_str());
            !is_dim_fixed
                && (t.name != "read_session" || ctx.parent_session_id.is_none())
                && names.insert(t.name.clone())
                && !crate::tools::is_tool_disabled(&t.name, &disabled)
                && crate::tools::is_builtin_tool_allowed_for_capabilities(
                    &t.name,
                    mode,
                    orchestration,
                    image,
                    video,
                )
        });
        tools
    }

    fn execute_product_tool<'a>(
        &'a self,
        session_id: &'a str,
        call_id: &'a str,
        message_id: &'a str,
        tool_name: &'a str,
        args: Value,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>> {
        let name = crate::tools::canonicalize_tool_name(tool_name);
        let sid = session_id.to_owned();
        let cid = call_id.to_owned();
        let mid = message_id.to_owned();
        let executor = self.tool_executor.read().ok().and_then(|g| g.clone());
        let skills = self.skills.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err("Stopped".into());
            }
            if name == "skill_manage" {
                return skills.manage_draft(&sid, &mid, &args);
            }
            let Some(exec) = executor else {
                return Err(format!("Tool '{name}' has no desktop handler"));
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err("Stopped".into()),
                out = exec(sid, cid, name, args) => out,
            }
        })
    }

    fn tool_policy(&self, tool_name: &str) -> Option<String> {
        self.tool_policy
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(|f| f(tool_name)))
    }

    fn is_freefall_computer_use_tool(&self, tool_name: &str) -> bool {
        self.mcp
            .get()
            .is_some_and(|mcp| mcp.is_freefall_computer_use_tool(tool_name))
    }

    fn check_workspace_path(
        &self,
        _session_id: &str,
        project_dir: Option<&str>,
        target: &Path,
    ) -> Result<PathBuf, String> {
        let home = resolve_user_home();
        let preprocessed = preprocess_workspace_target(target, home.as_deref(), cfg!(windows))?;
        let active_project_dir = project_dir
            .map(str::trim)
            .filter(|s| !s.is_empty() && Path::new(s).is_absolute());
        let resolved = if preprocessed.is_absolute() {
            preprocessed
        } else if let Some(dir) = active_project_dir {
            Path::new(dir).join(&preprocessed)
        } else {
            return Err(format!(
                "Access denied: relative path '{}' requires an active workspace directory",
                target.display()
            ));
        };
        let normalized = crate::tools::normalize_path_for_boundary(&resolved)?;
        if let Some(dir) = active_project_dir
            && let Ok(ws) = std::fs::canonicalize(dir)
            && normalized.starts_with(&ws)
        {
            return Ok(normalized);
        }
        if let Ok(guard) = self.workspace_checker.read()
            && let Some(checker) = guard.as_ref()
        {
            return checker(&normalized);
        }
        Err(format!(
            "Access denied: path '{}' is outside registered workspaces",
            target.display()
        ))
    }

    fn workspace_roots(&self, session_id: &str, cwd: &Path) -> Vec<PathBuf> {
        if let Ok(guard) = self.workspace_roots_provider.read()
            && let Some(provider) = guard.as_ref()
        {
            return provider(session_id, cwd);
        }
        let mut roots = Vec::new();
        if cwd.is_absolute() {
            roots.push(std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()));
        }
        roots
    }

    fn catalog_version(&self) -> u64 {
        let local = self.version.load(Ordering::Acquire);
        let mcp = self
            .mcp
            .get()
            .map_or(0, |service| service.catalog_version());
        local.wrapping_add(mcp)
    }

    fn refresh_tool_catalog<'a>(
        &'a self,
        ctx: &'a ToolSurfaceContext,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        let mcp = self.mcp.get().cloned();
        let sessions = self.sessions.clone();
        let sid = ctx.session_id.clone();
        Box::pin(async move {
            let Some(mcp) = mcp else {
                return;
            };
            let scope = resolve_session_mcp_scope(&sessions, &mcp, &sid);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = mcp.refresh_tool_catalog_for_scope(&scope) => {}
            }
        })
    }

    fn subscribe_catalog_changes(&self) -> broadcast::Receiver<u64> {
        self.changes.subscribe()
    }

    fn subscribe_mcp_catalog_changes(&self) -> Option<broadcast::Receiver<u64>> {
        self.mcp
            .get()
            .map(|service| service.subscribe_catalog_changes())
    }

    fn notify_catalog_changed(&self) {
        let next = self.version.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.changes.send(next);
    }

    fn has_test_override(&self) -> bool {
        self.test_override.load(Ordering::Acquire)
    }
}

/// Default `DimPermissionHost` combining DeepChat's workspace sandbox, plugin policy,
/// session-remembered approvals, `ReadCommandRules`, and optional JEV AI auto-review.
pub(crate) struct DesktopPermissionHost {
    pub sessions: Arc<SessionService>,
    pub tools: Arc<DesktopToolSurface>,
    pub remembered: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    pub jev: Arc<jev::JevReviewer>,
}

impl DimPermissionHost for DesktopPermissionHost {
    fn command_rules<'a>(&'a self, _cancel: CancellationToken) -> HostFuture<'a, Vec<CommandRule>> {
        let sessions = self.sessions.clone();
        Box::pin(async move {
            let rules = sessions
                .database(|db| {
                    let Some(val) = crate::schema::get_app_setting(db, "commandPermissionRules")
                    else {
                        return Ok(Vec::new());
                    };
                    Ok(serde_json::from_value::<Vec<CommandRule>>(val).unwrap_or_default())
                })
                .unwrap_or_default();
            Ok(rules)
        })
    }

    fn evaluate_policy(&self, ctx: &PermissionCheckContext, call: &ToolCall) -> PermissionVerdict {
        let name = crate::tools::canonicalize_tool_name(&call.name);
        if name == RUN_JS_TOOL && ctx.code_mode && ctx.code_enabled {
            return PermissionVerdict::Allow;
        }
        if !ctx.allowed_tools.contains(&name) && !ctx.allowed_tools.contains(&call.name) {
            return PermissionVerdict::Deny {
                reason: format!(
                    "Tool '{}' is disabled or unavailable in this session",
                    call.name
                ),
            };
        }
        // Enforce DeepChat workspace boundary for Dim's native file & search tools!
        if matches!(
            name.as_str(),
            "read" | "write" | "edit" | "glob" | "grep" | "read_file" | "write_file" | "edit_text"
        ) || matches!(
            call.name.as_str(),
            "read" | "write" | "edit" | "glob" | "grep" | "read_file" | "write_file" | "edit_text"
        ) {
            if let Some(path_str) = call
                .input
                .get("path")
                .or_else(|| call.input.get("file_path"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                if let Err(reason) = self.tools.check_workspace_path(
                    &ctx.session_id,
                    ctx.project_dir.as_deref(),
                    Path::new(path_str),
                ) {
                    return PermissionVerdict::Deny { reason };
                }
            } else {
                // Omitting `path` (e.g. `glob`/`grep` defaulting to session cwd) must fail closed
                // when no session workspace directory is configured, and otherwise validate the
                // effective workspace directory instead of falling back to host launch CWD `.`.
                let Some(dir) = ctx
                    .project_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return PermissionVerdict::Deny {
                        reason: format!(
                            "Access denied: tool '{}' requires a session workspace directory or an explicit path inside a registered workspace",
                            call.name
                        ),
                    };
                };
                if let Err(reason) =
                    self.tools
                        .check_workspace_path(&ctx.session_id, Some(dir), Path::new(dir))
                {
                    return PermissionVerdict::Deny { reason };
                }
            }
        }
        if matches!(name.as_str(), "exec" | "execute")
            || matches!(call.name.as_str(), "exec" | "execute")
        {
            // Dim's persistent shell `execute` does not accept a `cwd` parameter and always runs
            // in the session's `cwd`; never let an ignored `cwd` field bypass the workspace check.
            let is_persistent_execute = call.name == "execute" || name == "execute";
            let requested_cwd = if is_persistent_execute {
                None
            } else {
                call.input
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            };
            if let Some(cwd_str) = requested_cwd {
                if let Err(reason) = self.tools.check_workspace_path(
                    &ctx.session_id,
                    ctx.project_dir.as_deref(),
                    Path::new(cwd_str),
                ) {
                    return PermissionVerdict::Deny { reason };
                }
            } else {
                let Some(dir) = ctx
                    .project_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return PermissionVerdict::Deny {
                        reason: format!(
                            "Access denied: shell tool '{}' requires a session workspace directory{}",
                            call.name,
                            if is_persistent_execute {
                                ""
                            } else {
                                " or an explicit cwd inside a registered workspace"
                            }
                        ),
                    };
                };
                if let Err(reason) =
                    self.tools
                        .check_workspace_path(&ctx.session_id, Some(dir), Path::new(dir))
                {
                    return PermissionVerdict::Deny { reason };
                }
            }
        }
        let policy = self.tools.tool_policy(&call.name).or_else(|| {
            (name != call.name)
                .then(|| self.tools.tool_policy(&name))
                .flatten()
        });
        if policy.as_deref() == Some("deny") {
            return PermissionVerdict::Deny {
                reason: "Tool call denied by plugin policy".into(),
            };
        }
        if policy.as_deref() == Some("allow") {
            return PermissionVerdict::Allow;
        }
        let args = json!(call.input).to_string();
        let key = self.approval_key(ctx, &name, &args);
        if self.is_remembered(&ctx.session_id, &key) {
            return PermissionVerdict::Allow;
        }
        if policy.as_deref() == Some("ask") {
            let is_freefall = self.tools.is_freefall_computer_use_tool(&call.name)
                || (name != call.name && self.tools.is_freefall_computer_use_tool(&name));
            if is_freefall && ctx.permission_mode == "full_access" {
                return PermissionVerdict::Allow;
            }
            return PermissionVerdict::Ask {
                reason: "Desktop tool requires confirmation".into(),
                explicit_plugin: true,
            };
        }
        if name == "ask_user" || is_read_only_tool_call(&name, &args) {
            return PermissionVerdict::Allow;
        }
        match ctx.permission_mode.as_str() {
            "full_access" => PermissionVerdict::Allow,
            "auto_approve" => PermissionVerdict::ReviewWithJev {
                reason: "Desktop tool requires confirmation".into(),
            },
            _ => PermissionVerdict::Ask {
                reason: "Desktop tool requires confirmation".into(),
                explicit_plugin: false,
            },
        }
    }

    fn review_with_jev<'a>(
        &'a self,
        ctx: &'a PermissionCheckContext,
        call: &'a ToolCall,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = AdviceReply> + Send + 'a>> {
        self.jev.advise_tool_call(ctx, call, cancel)
    }

    fn approval_key(&self, ctx: &PermissionCheckContext, name: &str, args: &str) -> String {
        json!([
            ctx.project_dir,
            ctx.agent_id,
            ctx.permission_mode,
            tool_approval_remember_key(name, args)
        ])
        .to_string()
    }

    fn is_remembered(&self, session_id: &str, key: &str) -> bool {
        self.remembered
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|keys| keys.contains(key))
    }

    fn remember_approval(&self, session_id: &str, key: String) {
        self.remembered
            .lock()
            .unwrap()
            .entry(session_id.to_owned())
            .or_default()
            .insert(key);
    }
}

/// Long-lived bundle of narrow host ports owned by `dim::Runtime`.
/// Eliminates ephemeral per-turn `Product` fabrication for idle session operations.
pub(crate) struct DimPorts {
    pub sessions: Arc<SessionService>,
    pub providers: Arc<ProviderCatalogService>,
    pub llm: Arc<NativeLlmEngine>,
    pub events: CoreEventSink,
    pub tool_surface: Arc<DesktopToolSurface>,
    pub context_host: Arc<DesktopContextHost>,
    pub permission_host: Arc<DesktopPermissionHost>,
    pub projection_sink: Arc<DesktopProjectionSink>,
    pub ocr_host: RwLock<Arc<dyn DimOcrHost>>,
}

impl DimPorts {
    pub fn new(
        sessions: Arc<SessionService>,
        providers: Arc<ProviderCatalogService>,
        llm: Arc<NativeLlmEngine>,
        skills: Arc<crate::skills::SkillService>,
        events: CoreEventSink,
        remembered: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    ) -> Arc<Self> {
        let tool_surface = Arc::new(DesktopToolSurface::new(sessions.clone(), skills.clone()));
        let context_host = Arc::new(DesktopContextHost::new(skills));
        let jev = Arc::new(jev::JevReviewer::new(sessions.clone(), providers.clone()));
        let permission_host = Arc::new(DesktopPermissionHost {
            sessions: sessions.clone(),
            tools: tool_surface.clone(),
            remembered,
            jev,
        });
        let projection_sink = Arc::new(DesktopProjectionSink {
            sessions: sessions.clone(),
            events: events.clone(),
        });
        Arc::new(Self {
            sessions,
            providers,
            llm,
            events,
            tool_surface,
            context_host,
            permission_host,
            projection_sink,
            ocr_host: RwLock::new(Arc::new(NoopOcrHost)),
        })
    }

    pub fn set_ocr_host(&self, host: Arc<dyn DimOcrHost>) {
        if let Ok(mut g) = self.ocr_host.write() {
            *g = host;
        }
    }

    pub fn ocr_host(&self) -> Arc<dyn DimOcrHost> {
        self.ocr_host
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| Arc::new(NoopOcrHost))
    }
}
