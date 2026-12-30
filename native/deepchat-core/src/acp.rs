use crate::files::sanitize_svg;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use crate::tools::ToolsAndToolchainsService;
use deepchat_infra::InfraServices;
use deepchat_storage::StorageRuntime;
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const ACP_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
const ACP_REGISTRY_ICON_PREFIX: &str = "https://cdn.agentclientprotocol.com/registry/";
const MAX_STDERR_RING_BYTES: usize = 4096;
const MAX_STDERR_SUMMARY_BYTES: usize = 1024;
const MAX_HISTORY_PAGES: usize = 200;
const MAX_HISTORY_ENTRIES: usize = 10_000;
const MAX_TASK_OUTPUT_BYTES: usize = 65_536;
const DEFAULT_INIT_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_PROMPT_TIMEOUT: Duration = Duration::from_secs(180);
const DEFAULT_PERMISSION_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_EXTENSION_TIMEOUT: Duration = Duration::from_secs(30);

pub type AcpBoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
pub type AcpChunkCallback = Arc<dyn Fn(&str) + Send + Sync>;
pub type AcpEventCallback = Arc<dyn Fn(AcpSessionEvent) + Send + Sync>;
pub type AcpPermissionCallback =
    Arc<dyn Fn(AcpPermissionPrompt) -> AcpBoxFuture<AcpPermissionDecision> + Send + Sync>;
pub type AcpElicitationCallback =
    Arc<dyn Fn(AcpElicitationRequest) -> AcpBoxFuture<Result<Value, (i64, String)>> + Send + Sync>;

const MAX_ACP_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const MAX_ACP_TEXT_RESOURCE_BYTES: usize = 4 * 1024 * 1024;
const ACP_AUTH_REQUIRED_CODE: i64 = -32000;
const LEGACY_MODEL_CONFIG_ID: &str = "__acp_legacy_model__";
const LEGACY_MODE_CONFIG_ID: &str = "__acp_legacy_mode__";

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AcpSessionEvent {
    MessageChunk {
        text: String,
    },
    ThoughtChunk {
        text: String,
    },
    Plan {
        entries: Vec<Value>,
        raw: Value,
    },
    ToolCall {
        remote_session_id: String,
        tool_call_id: String,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
        raw_input: Option<Value>,
        raw_output: Option<Value>,
        content: Option<Value>,
        locations: Option<Value>,
        is_update: bool,
    },
}

#[derive(Debug, Clone)]
pub struct AcpElicitationRequest {
    pub local_session_id: String,
    pub remote_session_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub request_id: Value,
    pub params: Value,
}

#[derive(Debug, Clone)]
pub enum AcpDraftPrepareResult {
    Ready,
    AuthRequired(Value),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCapabilities {
    pub load_session: bool,
    pub fork_session: bool,
    pub resume_session: bool,
    pub terminal_auth: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpNegotiatedCapabilities {
    pub protocol_version: Option<Value>,
    pub agent_info: Option<Value>,
    pub load_session: bool,
    pub fork_session: bool,
    pub resume_session: bool,
    pub list_sessions: bool,
    pub close_session: bool,
    pub prompt_image: bool,
    pub prompt_audio: bool,
    pub prompt_embedded_context: bool,
    #[serde(default)]
    pub mcp_http: bool,
    #[serde(default)]
    pub mcp_sse: bool,
    #[serde(default)]
    pub auth_methods: Vec<Value>,
    #[serde(default)]
    pub raw_initialize_result: Value,
    pub raw_agent_capabilities: Value,
    pub extensions: Value,
    pub history_method: Option<String>,
    pub tasks_list_method: Option<String>,
    pub tasks_output_method: Option<String>,
    pub tasks_cancel_method: Option<String>,
    pub rate_limits_method: Option<String>,
    pub goal_method: Option<String>,
    pub goal_actions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionPrompt {
    pub local_session_id: String,
    pub remote_session_id: String,
    pub agent_id: String,
    pub request_id: Value,
    pub tool_call_id: String,
    pub title: String,
    pub kind: Option<String>,
    pub command: Option<String>,
    pub raw_input: Option<Value>,
    #[serde(default)]
    pub content: Vec<Value>,
    pub locations: Vec<String>,
    pub options: Vec<AcpPermissionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpPermissionDecision {
    Selected { option_id: String },
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Cancelled,
    Error { code: i64, message: String },
}

pub struct AcpSessionPromptRequest {
    pub local_session_id: String,
    pub agent_id: String,
    pub workdir: String,
    pub prompt: String,
    pub raw_content: Option<Value>,
    pub on_chunk: Option<AcpChunkCallback>,
    pub on_event: Option<AcpEventCallback>,
    pub on_permission_request: Option<AcpPermissionCallback>,
    pub cancel: Option<CancellationToken>,
    pub permission_timeout: Option<Duration>,
    pub prompt_timeout: Option<Duration>,
    pub require_local_session_exists: bool,
}

impl AcpSessionPromptRequest {
    pub fn new(
        local_session_id: impl Into<String>,
        agent_id: impl Into<String>,
        workdir: impl Into<String>,
        prompt: impl Into<String>,
    ) -> Self {
        Self {
            local_session_id: local_session_id.into(),
            agent_id: agent_id.into(),
            workdir: workdir.into(),
            prompt: prompt.into(),
            raw_content: None,
            on_chunk: None,
            on_event: None,
            on_permission_request: None,
            cancel: None,
            permission_timeout: None,
            prompt_timeout: None,
            require_local_session_exists: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPromptStatus {
    Completed,
    Refused,
    Cancelled,
    Error,
}

impl AcpPromptStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Refused => "refused",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPromptOutcome {
    pub text: String,
    pub stop_reason: String,
    pub status: AcpPromptStatus,
    pub error: Option<String>,
    pub stderr_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_detail: Option<String>,
    pub remote_session_id: String,
    pub resumed: bool,
    pub resume_notice: Option<String>,
}

impl AcpPromptOutcome {
    pub fn is_success(&self) -> bool {
        self.status == AcpPromptStatus::Completed
    }
}

struct BoundedStderrBuffer {
    bytes: VecDeque<u8>,
    max_bytes: usize,
}

impl BoundedStderrBuffer {
    fn new(max_bytes: usize) -> Self {
        Self {
            bytes: VecDeque::with_capacity(max_bytes.min(4096)),
            max_bytes,
        }
    }

    fn push_bytes(&mut self, chunk: &[u8]) {
        if self.max_bytes == 0 {
            return;
        }
        if chunk.len() >= self.max_bytes {
            self.bytes.clear();
            self.bytes.extend(&chunk[chunk.len() - self.max_bytes..]);
            return;
        }
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(self.max_bytes);
        if overflow > 0 {
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(chunk);
    }

    fn clear(&mut self) {
        self.bytes.clear();
    }

    fn snapshot_sanitized(&self) -> Option<String> {
        if self.bytes.is_empty() {
            return None;
        }
        let mut raw: Vec<u8> = self.bytes.iter().copied().collect();
        // If older bytes were dropped mid-UTF-8 codepoint, skip leading continuation bytes (0b10xx_xxxx)
        let first_non_cont = raw
            .iter()
            .position(|&b| (b & 0b1100_0000) != 0b1000_0000)
            .unwrap_or(raw.len());
        if first_non_cont > 0 {
            raw.drain(..first_non_cont);
        }
        let text = String::from_utf8_lossy(&raw);
        sanitize_acp_diagnostic(&text, MAX_STDERR_SUMMARY_BYTES)
    }
}

struct LiveAcpSession {
    #[allow(dead_code)]
    local_session_id: String,
    agent_id: String,
    agent_name: String,
    workdir: String,
    remote_session_id: String,
    #[allow(dead_code)]
    connection_id: String,
    capabilities: AcpNegotiatedCapabilities,
    config_state: Option<Value>,
    commands: Vec<Value>,
    next_rpc_id: u64,
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    reader: BufReader<tokio::process::ChildStdout>,
    stderr_buf: Arc<Mutex<BoundedStderrBuffer>>,
}

impl LiveAcpSession {
    fn next_id(&mut self) -> u64 {
        let id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn clear_stderr(&self) {
        if let Ok(mut g) = self.stderr_buf.lock() {
            g.clear();
        }
    }

    fn stderr_summary(&self) -> Option<String> {
        self.stderr_buf
            .lock()
            .ok()
            .and_then(|g| g.snapshot_sanitized())
    }

    async fn shutdown_child(&mut self) {
        let _ = self.stdin.shutdown().await;
        if tokio::time::timeout(Duration::from_millis(500), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await;
        }
    }
}

impl Drop for LiveAcpSession {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

#[derive(Debug, Clone)]
struct PersistedAcpBinding {
    agent_id: String,
    workdir: String,
    remote_session_id: String,
    config_json: Value,
}

#[derive(Debug, Clone)]
struct AcpAuthRunState {
    challenge_id: String,
    run_id: String,
    agent_id: String,
    state: String,
    error: Option<String>,
    reconnect_attempts: u8,
    version: i64,
}

struct ActiveAuthProcess {
    stdin_tx: Option<mpsc::UnboundedSender<String>>,
    cancel: CancellationToken,
}

#[derive(Debug, Clone)]
struct AcpLaunchSpec {
    program: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    display_name: String,
}

struct PendingAcpElicitation {
    view: Value,
    local_session_id: String,
    #[allow(dead_code)]
    remote_session_id: String,
    elicitation_id: Option<String>,
    requested_schema: Option<Value>,
    tx: Option<oneshot::Sender<Value>>,
}

/// External Agent Client Protocol (ACP) Runtime, Registry & Auth Governance.
pub struct AcpService {
    shutdown_token: CancellationToken,
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    #[allow(dead_code)]
    infra: Arc<InfraServices>,
    tools: Arc<ToolsAndToolchainsService>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    challenges: Mutex<HashMap<String, Value>>,
    auth_runs: Arc<Mutex<HashMap<String, AcpAuthRunState>>>,
    active_auth_procs: Arc<Mutex<HashMap<String, ActiveAuthProcess>>>,
    elicitations: Arc<Mutex<HashMap<String, PendingAcpElicitation>>>,
    extension_states: Mutex<HashMap<String, Value>>,
    live_sessions: Mutex<HashMap<String, Arc<AsyncMutex<LiveAcpSession>>>>,
    session_connect_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    deleted_sessions: Mutex<HashSet<String>>,
    session_commands: Mutex<HashMap<String, Vec<Value>>>,
    session_config_states: Mutex<HashMap<String, Value>>,
    process_config_states: Mutex<HashMap<(String, String), Value>>,
    agent_auth_methods: Mutex<HashMap<String, Vec<Value>>>,
    permission_handler: RwLock<Option<AcpPermissionCallback>>,
    elicitation_version: Arc<AtomicU64>,
    auth_version_clock: Arc<AtomicI64>,
    mismatched_session_notifications: Arc<AtomicU64>,
}

impl AcpService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        infra: Arc<InfraServices>,
        tools: Arc<ToolsAndToolchainsService>,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            infra,
            tools,
            ctx: OnceLock::new(),
            shutdown_token: CancellationToken::new(),
            challenges: Mutex::new(HashMap::new()),
            auth_runs: Arc::new(Mutex::new(HashMap::new())),
            active_auth_procs: Arc::new(Mutex::new(HashMap::new())),
            elicitations: Arc::new(Mutex::new(HashMap::new())),
            extension_states: Mutex::new(HashMap::new()),
            live_sessions: Mutex::new(HashMap::new()),
            session_connect_locks: Mutex::new(HashMap::new()),
            deleted_sessions: Mutex::new(HashSet::new()),
            session_commands: Mutex::new(HashMap::new()),
            session_config_states: Mutex::new(HashMap::new()),
            process_config_states: Mutex::new(HashMap::new()),
            agent_auth_methods: Mutex::new(HashMap::new()),
            permission_handler: RwLock::new(None),
            elicitation_version: Arc::new(AtomicU64::new(1)),
            auth_version_clock: Arc::new(AtomicI64::new(now_ms())),
            mismatched_session_notifications: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn mismatched_session_notification_count(&self) -> u64 {
        self.mismatched_session_notifications.load(Ordering::SeqCst)
    }

    pub fn is_acp_enabled(&self) -> bool {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.enabled")
                .as_ref()
                .and_then(Value::as_bool)
                .unwrap_or(false))
        })
        .unwrap_or(false)
    }

    pub fn is_known_acp_agent(&self, agent_id: &str) -> bool {
        let id = agent_id.trim();
        if id.is_empty() || id == "deepchat" {
            return false;
        }
        if self
            .load_manual_agents()
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some(id))
        {
            return true;
        }
        self.list_hydrated_registry_agents()
            .iter()
            .any(|r| r.get("id").and_then(Value::as_str) == Some(id))
    }

    /// Returns unified ACP agents configured in ACP settings (manual + registry),
    /// with effective enabled status reflecting both global `acp.enabled` and per-agent toggle.
    pub fn list_configured_acp_agents(&self) -> (bool, Vec<Value>, HashSet<String>) {
        let acp_enabled = self.is_acp_enabled();
        let mut by_id: HashMap<String, Value> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut all_known_ids: HashSet<String> = HashSet::new();

        for reg in self.list_hydrated_registry_agents() {
            let Some(id) = reg
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
            else {
                continue;
            };
            all_known_ids.insert(id.clone());
            let item_enabled = reg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            if !item_enabled {
                continue;
            }
            let name = reg
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&id);
            let mut obj = json!({
                "id": id,
                "name": name,
                "type": "acp",
                "agentType": "acp",
                "enabled": acp_enabled && item_enabled,
                "protected": false,
                "source": "registry",
            });
            if let Some(desc) = reg
                .get("description")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj["description"] = json!(desc);
            }
            if let Some(ic) = reg
                .get("icon")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj["icon"] = json!(ic);
            }
            if let Some(inst) = reg.get("installState").filter(|v| v.is_object()) {
                obj["installState"] = inst.clone();
            }
            if !by_id.contains_key(&id) {
                order.push(id.clone());
            }
            by_id.insert(id, obj);
        }

        for manual in self.load_manual_agents() {
            let Some(id) = manual
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
            else {
                continue;
            };
            all_known_ids.insert(id.clone());
            let item_enabled = manual
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !item_enabled {
                by_id.remove(&id);
                continue;
            }
            let name = manual
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&id);
            let mut obj = json!({
                "id": id,
                "name": name,
                "type": "acp",
                "agentType": "acp",
                "enabled": acp_enabled && item_enabled,
                "protected": false,
                "source": "manual",
            });
            if let Some(desc) = manual
                .get("description")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj["description"] = json!(desc);
            }
            if let Some(ic) = manual
                .get("icon")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                obj["icon"] = json!(ic);
            }
            if !by_id.contains_key(&id) {
                order.push(id.clone());
            }
            by_id.insert(id, obj);
        }

        let agents: Vec<Value> = order
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect();
        (acp_enabled, agents, all_known_ids)
    }

    fn session_connect_lock(&self, local_session_id: &str) -> Arc<AsyncMutex<()>> {
        let mut g = self
            .session_connect_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            g.entry(local_session_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn is_session_deleted(&self, local_session_id: &str) -> bool {
        self.deleted_sessions
            .lock()
            .map(|g| g.contains(local_session_id))
            .unwrap_or(false)
    }

    fn local_session_exists_in_db(&self, local_session_id: &str) -> bool {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT 1 FROM new_sessions WHERE id = ?1",
                params![local_session_id],
                |_| Ok(true),
            )
            .optional()
            .map(|o| o.unwrap_or(false))
            .map_err(|e| e.to_string())
        })
        .unwrap_or(false)
    }

    fn cancel_elicitations_for_session(&self, local_session_id: &str) {
        let removed: Vec<PendingAcpElicitation> = {
            let mut g = self.elicitations.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = g
                .iter()
                .filter(|(_, e)| e.local_session_id == local_session_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| g.remove(&k)).collect()
        };
        if !removed.is_empty() {
            for mut entry in removed {
                if let Some(tx) = entry.tx.take() {
                    let _ = tx.send(json!({ "action": "cancel" }));
                }
            }
            let ver = self.elicitation_version.fetch_add(1, Ordering::SeqCst) + 1;
            self.emit("acp.elicitation.changed", json!({ "version": ver }));
        }
    }

    fn complete_elicitation_by_id(&self, local_session_id: &str, elicitation_id: &str) {
        let removed: Vec<PendingAcpElicitation> = {
            let mut g = self.elicitations.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = g
                .iter()
                .filter(|(_, e)| {
                    e.local_session_id == local_session_id
                        && e.elicitation_id.as_deref() == Some(elicitation_id)
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| g.remove(&k)).collect()
        };
        if !removed.is_empty() {
            for mut entry in removed {
                if let Some(tx) = entry.tx.take() {
                    let _ = tx.send(json!({ "action": "cancel" }));
                }
            }
            let ver = self.elicitation_version.fetch_add(1, Ordering::SeqCst) + 1;
            self.emit("acp.elicitation.changed", json!({ "version": ver }));
        }
    }

    fn build_elicitation_handler(&self) -> AcpElicitationCallback {
        let elicitations = Arc::clone(&self.elicitations);
        let version = Arc::clone(&self.elicitation_version);
        let ctx_opt = self.ctx.get().cloned();
        Arc::new(move |req: AcpElicitationRequest| {
            let elicitations = Arc::clone(&elicitations);
            let version = Arc::clone(&version);
            let ctx_opt = ctx_opt.clone();
            Box::pin(async move {
                let parsed = parse_incoming_elicitation(&req)?;
                let req_uuid = parsed.request_id.clone();
                let (tx, rx) = oneshot::channel::<Value>();
                {
                    let mut g = elicitations.lock().unwrap_or_else(|e| e.into_inner());
                    if g.len() >= 32 {
                        return Ok(json!({ "action": "cancel" }));
                    }
                    g.insert(
                        req_uuid.clone(),
                        PendingAcpElicitation {
                            view: parsed.view,
                            local_session_id: req.local_session_id.clone(),
                            remote_session_id: req.remote_session_id.clone(),
                            elicitation_id: parsed.elicitation_id,
                            requested_schema: parsed.requested_schema,
                            tx: Some(tx),
                        },
                    );
                }
                let ver = version.fetch_add(1, Ordering::SeqCst) + 1;
                if let Some(ref ctx) = ctx_opt {
                    ctx.emit("acp.elicitation.changed", json!({ "version": ver }));
                }

                struct ElicitationDropGuard {
                    elicitations: Arc<Mutex<HashMap<String, PendingAcpElicitation>>>,
                    version: Arc<AtomicU64>,
                    ctx: Option<Arc<CoreRuntimeContext>>,
                    req_uuid: String,
                    armed: bool,
                }
                impl Drop for ElicitationDropGuard {
                    fn drop(&mut self) {
                        if !self.armed {
                            return;
                        }
                        let removed = self
                            .elicitations
                            .lock()
                            .ok()
                            .and_then(|mut g| g.remove(&self.req_uuid))
                            .is_some();
                        if removed {
                            let ver = self.version.fetch_add(1, Ordering::SeqCst) + 1;
                            if let Some(ref ctx) = self.ctx {
                                ctx.emit("acp.elicitation.changed", json!({ "version": ver }));
                            }
                        }
                    }
                }
                let mut guard = ElicitationDropGuard {
                    elicitations: Arc::clone(&elicitations),
                    version: Arc::clone(&version),
                    ctx: ctx_opt,
                    req_uuid,
                    armed: true,
                };
                let answer = rx.await.unwrap_or_else(|_| json!({ "action": "cancel" }));
                guard.armed = false;
                Ok(answer)
            })
        })
    }

    /// Resolves user-selected, enabled, non-deleted, non-plugin shared MCP servers filtered by
    /// the ACP agent's negotiated `mcpCapabilities` (`stdio` always allowed; `http`/`sse` gated).
    fn resolve_shared_mcp_servers(&self, caps: &AcpNegotiatedCapabilities) -> Vec<Value> {
        let selections: Vec<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.sharedMcpSelections")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default();
        if selections.is_empty() {
            return Vec::new();
        }
        let server_configs: HashMap<String, Value> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT name, config_json FROM mcp_servers ORDER BY sort_order ASC, created_at ASC")
                    .map_err(|e| e.to_string())?;
                let mut out = HashMap::new();
                for row in stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| e.to_string())?
                    .flatten()
                {
                    if let Ok(val) = serde_json::from_str::<Value>(&row.1) {
                        out.insert(row.0, val);
                    }
                }
                Ok(out)
            })
            .unwrap_or_default();

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw_name in selections {
            let name = raw_name.trim().to_string();
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            let Some(cfg) = server_configs.get(&name) else {
                continue;
            };
            if crate::mcp::is_plugin_owned_mcp_config(&name, cfg) {
                continue;
            }
            if !cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            if let Some(converted) = convert_mcp_config_to_acp(&name, cfg, caps) {
                out.push(converted);
            }
        }
        out
    }

    pub fn get_session_commands(&self, local_session_id: &str) -> Vec<Value> {
        if let Ok(g) = self.session_commands.lock()
            && let Some(cmds) = g.get(local_session_id)
        {
            return cmds.clone();
        }
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let cfg_raw: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM acp_sessions WHERE id = ?1",
                    params![local_session_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            Ok(cfg_raw
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("commands").and_then(Value::as_array).cloned())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn update_session_commands(
        &self,
        local_session_id: &str,
        agent_id: &str,
        commands: Vec<Value>,
    ) {
        if self.is_session_deleted(local_session_id) {
            return;
        }
        if let Ok(mut g) = self.session_commands.lock() {
            g.insert(local_session_id.to_string(), commands.clone());
        }
        let cmds_val = Value::Array(commands.clone());
        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let existing_cfg: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM acp_sessions WHERE id = ?1",
                    params![local_session_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(raw_cfg) = existing_cfg {
                let mut cfg = serde_json::from_str::<Value>(&raw_cfg)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                cfg["commands"] = cmds_val;
                conn.execute(
                    "UPDATE acp_sessions SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
                    params![cfg.to_string(), now, local_session_id],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(())
        });
        self.emit(
            "sessions.acp.commands.ready",
            json!({
                "conversationId": local_session_id,
                "agentId": agent_id,
                "commands": commands,
                "version": now,
            }),
        );
    }

    pub fn get_session_config_state(&self, local_session_id: &str) -> Value {
        if let Ok(g) = self.session_config_states.lock()
            && let Some(st) = g.get(local_session_id)
        {
            return st.clone();
        }
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let cfg_raw: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM acp_sessions WHERE id = ?1",
                    params![local_session_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            Ok(cfg_raw
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("configState").cloned())
                .filter(Value::is_object)
                .unwrap_or(Value::Null))
        })
        .unwrap_or(Value::Null)
    }

    fn update_session_config_state(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
        config_state: Value,
    ) {
        if self.is_session_deleted(local_session_id) || !config_state.is_object() {
            return;
        }
        if let Ok(mut g) = self.session_config_states.lock() {
            g.insert(local_session_id.to_string(), config_state.clone());
        }
        if !agent_id.is_empty()
            && let Ok(mut g) = self.process_config_states.lock()
        {
            g.insert(
                (agent_id.to_string(), workdir.to_string()),
                config_state.clone(),
            );
        }
        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let existing_cfg: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM acp_sessions WHERE id = ?1",
                    params![local_session_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(raw_cfg) = existing_cfg {
                let mut cfg = serde_json::from_str::<Value>(&raw_cfg)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                cfg["configState"] = config_state.clone();
                conn.execute(
                    "UPDATE acp_sessions SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
                    params![cfg.to_string(), now, local_session_id],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(())
        });
        self.emit(
            "sessions.acp.configOptions.ready",
            json!({
                "conversationId": local_session_id,
                "agentId": agent_id,
                "workdir": workdir,
                "configState": config_state,
                "version": now,
            }),
        );
        if let Some((current, available)) = extract_mode_event_payload(&config_state) {
            self.emit(
                "sessions.acp.modes.ready",
                json!({
                    "conversationId": local_session_id,
                    "agentId": agent_id,
                    "workdir": workdir,
                    "current": current,
                    "available": available,
                    "version": now,
                }),
            );
        }
    }

    fn apply_current_mode_update(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
        mode_id: &str,
    ) {
        let cur = self.get_session_config_state(local_session_id);
        let next = if cur.is_object() {
            update_config_state_mode_value(&cur, mode_id)
        } else {
            json!({
                "source": "legacy",
                "options": [{
                    "id": LEGACY_MODE_CONFIG_ID,
                    "label": "Mode",
                    "description": Value::Null,
                    "type": "select",
                    "category": "mode",
                    "currentValue": mode_id,
                    "options": [{ "value": mode_id, "label": mode_id, "description": Value::Null }]
                }]
            })
        };
        self.update_session_config_state(local_session_id, agent_id, workdir, next);
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_permission_handler(&self, handler: AcpPermissionCallback) {
        if let Ok(mut g) = self.permission_handler.write() {
            *g = Some(handler);
        }
    }

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .map_err(|_| "Cannot initialize HTTP client".into())
        }
    }

    fn emit(&self, name: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(name, payload);
        }
    }

    fn next_auth_version(&self) -> i64 {
        next_monotonic_ms(&self.auth_version_clock)
    }

    fn resolve_resource(&self, rel: &str) -> Option<PathBuf> {
        if let Some(ctx) = self.ctx.get()
            && let Some(p) = ctx.resolve_resource(rel)
        {
            return Some(p);
        }
        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("resources").join(rel));
            candidates.push(cwd.join(rel));
            if let Some(parent) = cwd.parent() {
                candidates.push(parent.join("resources").join(rel));
                if let Some(grand) = parent.parent() {
                    candidates.push(grand.join("resources").join(rel));
                }
            }
        }
        candidates.into_iter().find(|p| p.exists())
    }

    pub fn session_fingerprint(
        agent_id: &str,
        workdir: Option<&str>,
        remote_session_id: &str,
    ) -> String {
        let raw = format!("{agent_id}|{}|{remote_session_id}", workdir.unwrap_or(""));
        Sha256::digest(raw.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Imports or deduplicates a remote ACP session into local SQLite source-of-truth.
    pub fn import_remote_session(
        &self,
        agent_id: &str,
        workdir: Option<&str>,
        remote_session_id: &str,
    ) -> Result<(String, bool), String> {
        let fp = Self::session_fingerprint(agent_id, workdir, remote_session_id);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let existing: Option<String> = conn
                .query_row(
                    "SELECT id FROM acp_sessions WHERE fingerprint = ?1 LIMIT 1",
                    params![fp],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if let Some(id) = existing {
                return Ok((id, false));
            }
            let id = format!("acp-{}", uuid::Uuid::new_v4());
            let now = now_ms();
            conn.execute(
                "INSERT INTO acp_sessions (id, agent_id, workdir, remote_session_id, fingerprint, status, config_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'idle', '{}', ?6, ?6)",
                params![id, agent_id, workdir, remote_session_id, fp, now],
            )
            .map_err(|e| e.to_string())?;
            Ok((id, true))
        })
    }

    /// Records a prompt turn outcome; rejected/refused turns are strictly persisted with
    /// non-completed status and `stop_reason` so reconnect logic can NEVER replay them.
    pub fn record_turn(
        &self,
        session_id: &str,
        prompt: &str,
        status: &str,
        response: &Value,
    ) -> Result<String, String> {
        let explicit_stop = response
            .get("stopReason")
            .or_else(|| response.get("stop_reason"))
            .and_then(Value::as_str);
        // Electron 1.2.x `acp_turns.status` has CHECK(status IN ('active','completed','cancelled','error')).
        // Map extended statuses (`rejected`, `refused`, `interrupted`) into valid status + `stop_reason`.
        let (db_status, stop_reason): (&str, Option<&str>) = match status {
            "active" => ("active", explicit_stop),
            "completed" => ("completed", explicit_stop.or(Some("end_turn"))),
            "cancelled" => ("cancelled", explicit_stop.or(Some("cancelled"))),
            "error" => ("error", explicit_stop.or(Some("error"))),
            "refused" | "refusal" => ("error", Some("refusal")),
            "rejected" => ("error", Some("rejected")),
            "interrupted" => ("cancelled", Some("interrupted")),
            other => ("error", Some(other)),
        };
        let id = format!("acpt-{}", uuid::Uuid::new_v4());
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO acp_turns (id, acp_session_id, conversation_id, status, stop_reason, started_at, completed_at, prompt, response_json)
                 VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    session_id,
                    db_status,
                    stop_reason,
                    now,
                    if db_status == "active" { None } else { Some(now) },
                    prompt,
                    response.to_string(),
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(id)
        })
    }

    /// Reconnect can retry a pre-dispatch interruption once. A lost response
    /// cannot prove that the peer did no work.
    pub fn can_retry_turn(&self, turn_id: &str, reconnect_attempts: u8) -> bool {
        if reconnect_attempts >= 1 {
            return false;
        }
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT status, stop_reason, json_extract(response_json, '$.promptSent')
                 FROM acp_turns WHERE id = ?1",
                params![turn_id],
                |row| {
                    let status: String = row.get(0)?;
                    let stop: Option<String> = row.get(1)?;
                    let sent: Option<bool> = row.get(2)?;
                    Ok(
                        !matches!(status.as_str(), "completed" | "rejected" | "refused")
                            && !matches!(stop.as_deref(), Some("rejected" | "refusal" | "refused"))
                            && (sent == Some(false)
                                || (sent.is_none() && stop.as_deref() == Some("interrupted"))),
                    )
                },
            )
            .map_err(|e| e.to_string())
        })
        .unwrap_or(false)
    }

    fn registry_cache_path(&self) -> PathBuf {
        self.storage
            .user_data_dir
            .join("acp-registry")
            .join("registry.json")
    }

    fn load_raw_registry_agents(&self) -> Vec<Value> {
        // Prefer fresh cached registry if present, else bundled `resources/acp-registry/registry.json`
        let candidates = [
            Some(self.registry_cache_path()),
            self.resolve_resource("acp-registry/registry.json"),
        ];
        for path in candidates.into_iter().flatten() {
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
                && let Some(arr) = parsed.get("agents").and_then(Value::as_array)
                && !arr.is_empty()
            {
                return arr.clone();
            }
        }
        Vec::new()
    }

    fn load_registry_states(&self) -> HashMap<String, Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.registryStates")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_registry_states(&self, states: &HashMap<String, Value>) -> Result<(), String> {
        let val = serde_json::to_value(states).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "acp.registryStates", &val, false)
        })
    }

    fn load_install_states(&self) -> HashMap<String, Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.installStates")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_install_states(&self, states: &HashMap<String, Value>) -> Result<(), String> {
        let val = serde_json::to_value(states).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "acp.installStates", &val, false)
        })
    }

    fn load_manual_agents(&self) -> Vec<Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw = get_app_setting(conn, "acp.manualAgents")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            Ok(raw
                .into_iter()
                .filter_map(|mut a| {
                    let obj = a.as_object_mut()?;
                    let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
                    let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
                    if id.is_empty() || name.is_empty() {
                        return None;
                    }
                    obj.entry("command").or_insert_with(|| json!(""));
                    obj.entry("enabled").or_insert_with(|| json!(true));
                    obj.insert("source".into(), json!("manual"));
                    Some(a)
                })
                .collect())
        })
        .unwrap_or_default()
    }

    fn save_manual_agents(&self, agents: &[Value]) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "acp.manualAgents", &json!(agents), false)
        })
    }

    fn list_hydrated_registry_agents(&self) -> Vec<Value> {
        let raw_agents = self.load_raw_registry_agents();
        let reg_states = self.load_registry_states();
        let inst_states = self.load_install_states();
        let mut out = Vec::with_capacity(raw_agents.len());
        for mut agent in raw_agents {
            let Some(obj) = agent.as_object_mut() else {
                continue;
            };
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let st = reg_states.get(&id);
            let enabled = st
                .and_then(|s| s.get("enabled").and_then(Value::as_bool))
                .unwrap_or(false);
            let env_override = st.and_then(|s| s.get("envOverride")).cloned();
            let install_state = inst_states.get(&id).cloned().unwrap_or(Value::Null);

            obj.insert("source".into(), json!("registry"));
            obj.insert("enabled".into(), json!(enabled));
            if let Some(ev) = env_override.filter(|v| v.is_object()) {
                obj.insert("envOverride".into(), ev);
            }
            obj.insert("installState".into(), install_state);
            out.push(agent);
        }
        out
    }

    fn current_platform_target_keys() -> Vec<&'static str> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => vec!["darwin-aarch64", "darwin-x86_64"],
            ("macos", "x86_64") => vec!["darwin-x86_64"],
            ("linux", "aarch64") => vec!["linux-aarch64", "linux-aarch64-musl"],
            ("linux", "x86_64") => vec!["linux-x86_64", "linux-x86_64-musl"],
            ("windows", "aarch64") => vec!["windows-aarch64", "windows-x86_64"],
            ("windows", _) => vec!["windows-x86_64"],
            _ => vec![],
        }
    }

    fn resolve_launch_spec(&self, agent_id: &str) -> Result<AcpLaunchSpec, String> {
        // 1. Check manual agents first
        for m in self.load_manual_agents() {
            if m.get("id").and_then(Value::as_str) == Some(agent_id) {
                let cmd = m
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("Manual ACP agent `{agent_id}` missing command"))?;
                let args: Vec<String> = m
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut env = HashMap::new();
                if let Some(emap) = m.get("env").and_then(Value::as_object) {
                    for (k, v) in emap {
                        if let Some(s) = v.as_str() {
                            env.insert(k.clone(), s.to_string());
                        }
                    }
                }
                let display_name = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(agent_id)
                    .to_string();
                return Ok(AcpLaunchSpec {
                    program: self.tools.rewrite_command(cmd),
                    args,
                    env,
                    display_name,
                });
            }
        }

        // 2. Check registry agents
        let reg_agents = self.list_hydrated_registry_agents();
        if let Some(agent) = reg_agents
            .into_iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(agent_id))
        {
            let display_name = agent
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(agent_id)
                .to_string();
            let mut env = HashMap::new();
            if let Some(ov) = agent.get("envOverride").and_then(Value::as_object) {
                for (k, v) in ov {
                    if let Some(s) = v.as_str() {
                        env.insert(k.clone(), s.to_string());
                    }
                }
            }
            let dist = agent
                .get("distribution")
                .cloned()
                .unwrap_or_else(|| json!({}));

            // Check binary distribution first
            if let Some(bin_map) = dist.get("binary").and_then(Value::as_object) {
                for key in Self::current_platform_target_keys() {
                    if let Some(target) = bin_map.get(key) {
                        let cmd_rel = target
                            .get("cmd")
                            .and_then(Value::as_str)
                            .unwrap_or(agent_id);
                        let install_dir =
                            self.storage.user_data_dir.join("acp-agents").join(agent_id);
                        let installed_bin = install_dir.join(cmd_rel.trim_start_matches("./"));
                        let program = if installed_bin.is_file() {
                            installed_bin.display().to_string()
                        } else {
                            self.tools.rewrite_command(cmd_rel.trim_start_matches("./"))
                        };
                        let args: Vec<String> = target
                            .get("args")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(String::from)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(te) = target.get("env").and_then(Value::as_object) {
                            for (k, v) in te {
                                if let Some(s) = v.as_str() {
                                    env.entry(k.clone()).or_insert_with(|| s.to_string());
                                }
                            }
                        }
                        return Ok(AcpLaunchSpec {
                            program,
                            args,
                            env,
                            display_name,
                        });
                    }
                }
            }
            // Check npx distribution
            if let Some(npx) = dist.get("npx").and_then(Value::as_object)
                && let Some(pkg) = npx.get("package").and_then(Value::as_str)
            {
                let mut args = vec!["-y".to_string(), pkg.to_string()];
                if let Some(extra) = npx.get("args").and_then(Value::as_array) {
                    for a in extra.iter().filter_map(Value::as_str) {
                        args.push(a.to_string());
                    }
                }
                if let Some(ne) = npx.get("env").and_then(Value::as_object) {
                    for (k, v) in ne {
                        if let Some(s) = v.as_str() {
                            env.entry(k.clone()).or_insert_with(|| s.to_string());
                        }
                    }
                }
                return Ok(AcpLaunchSpec {
                    program: self.tools.rewrite_command("npx"),
                    args,
                    env,
                    display_name,
                });
            }
            // Check uvx distribution
            if let Some(uvx) = dist.get("uvx").and_then(Value::as_object)
                && let Some(pkg) = uvx.get("package").and_then(Value::as_str)
            {
                let mut args = vec![pkg.to_string()];
                if let Some(extra) = uvx.get("args").and_then(Value::as_array) {
                    for a in extra.iter().filter_map(Value::as_str) {
                        args.push(a.to_string());
                    }
                }
                if let Some(ue) = uvx.get("env").and_then(Value::as_object) {
                    for (k, v) in ue {
                        if let Some(s) = v.as_str() {
                            env.entry(k.clone()).or_insert_with(|| s.to_string());
                        }
                    }
                }
                return Ok(AcpLaunchSpec {
                    program: self.tools.rewrite_command("uvx"),
                    args,
                    env,
                    display_name,
                });
            }
        }

        Err(format!(
            "ACP agent `{agent_id}` not found in registry or manual agents"
        ))
    }

    async fn ensure_agent_installed_inner(
        &self,
        agent_id: &str,
        force_reinstall: bool,
    ) -> Result<Value, String> {
        let reg_agents = self.list_hydrated_registry_agents();
        let agent = reg_agents
            .into_iter()
            .find(|a| a.get("id").and_then(Value::as_str) == Some(agent_id))
            .ok_or_else(|| format!("ACP registry agent not found: {agent_id}"))?;

        let version = agent
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0")
            .to_string();
        let dist = agent
            .get("distribution")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let install_dir = self.storage.user_data_dir.join("acp-agents").join(agent_id);
        let now = now_ms();

        // 1. Binary distribution: verify existing or download + verify SHA-256 + extract
        if let Some(bin_map) = dist.get("binary").and_then(Value::as_object) {
            for key in Self::current_platform_target_keys() {
                if let Some(target) = bin_map.get(key) {
                    let archive_url = target.get("archive").and_then(Value::as_str).unwrap_or("");
                    let cmd_rel = target
                        .get("cmd")
                        .and_then(Value::as_str)
                        .unwrap_or(agent_id)
                        .trim_start_matches("./");
                    let expected_sha = target.get("sha256").and_then(Value::as_str);
                    let bin_path = install_dir.join(cmd_rel);

                    if !force_reinstall && bin_path.is_file() {
                        let st = json!({
                            "status": "installed",
                            "distributionType": "binary",
                            "version": version,
                            "installedAt": now,
                            "lastCheckedAt": now,
                            "installDir": install_dir.display().to_string(),
                            "error": Value::Null,
                        });
                        let mut states = self.load_install_states();
                        states.insert(agent_id.to_string(), st.clone());
                        let _ = self.save_install_states(&states);
                        return Ok(st);
                    }

                    if archive_url.starts_with("https://") {
                        let download_res = self
                            .download_and_extract_binary(
                                archive_url,
                                expected_sha,
                                &install_dir,
                                cmd_rel,
                            )
                            .await;
                        let st = match download_res {
                            Ok(()) => json!({
                                "status": "installed",
                                "distributionType": "binary",
                                "version": version,
                                "installedAt": now,
                                "lastCheckedAt": now,
                                "installDir": install_dir.display().to_string(),
                                "error": Value::Null,
                            }),
                            Err(err) => json!({
                                "status": "error",
                                "distributionType": "binary",
                                "version": version,
                                "lastCheckedAt": now,
                                "installDir": install_dir.display().to_string(),
                                "error": err,
                            }),
                        };
                        let mut states = self.load_install_states();
                        states.insert(agent_id.to_string(), st.clone());
                        let _ = self.save_install_states(&states);
                        return Ok(st);
                    }
                }
            }
        }

        // 2. NPX distribution
        if dist.get("npx").is_some() {
            let available = self.tools.resolve_command_binary("npx").is_some();
            let st = json!({
                "status": if available { "installed" } else { "error" },
                "distributionType": "npx",
                "version": version,
                "installedAt": if available { json!(now) } else { Value::Null },
                "lastCheckedAt": now,
                "installDir": Value::Null,
                "error": if available { Value::Null } else { json!("npx runtime not found in PATH") },
            });
            let mut states = self.load_install_states();
            states.insert(agent_id.to_string(), st.clone());
            let _ = self.save_install_states(&states);
            return Ok(st);
        }

        // 3. UVX distribution
        if dist.get("uvx").is_some() {
            let available = self.tools.resolve_command_binary("uvx").is_some();
            let st = json!({
                "status": if available { "installed" } else { "error" },
                "distributionType": "uvx",
                "version": version,
                "installedAt": if available { json!(now) } else { Value::Null },
                "lastCheckedAt": now,
                "installDir": Value::Null,
                "error": if available { Value::Null } else { json!("uvx runtime not found in PATH") },
            });
            let mut states = self.load_install_states();
            states.insert(agent_id.to_string(), st.clone());
            let _ = self.save_install_states(&states);
            return Ok(st);
        }

        Ok(json!({
            "status": "error",
            "distributionType": Value::Null,
            "version": version,
            "lastCheckedAt": now,
            "error": "No supported distribution for current platform",
        }))
    }

    async fn download_and_extract_binary(
        &self,
        archive_url: &str,
        expected_sha256: Option<&str>,
        install_dir: &Path,
        cmd_rel: &str,
    ) -> Result<(), String> {
        let resp = self
            .http_client(120)?
            .get(archive_url)
            .send()
            .await
            .map_err(|e| format!("Failed downloading ACP agent archive: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "ACP agent download failed with HTTP {}",
                resp.status().as_u16()
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed reading ACP agent archive: {e}"))?;
        if let Some(expected) = expected_sha256 {
            let actual: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "SHA-256 mismatch for ACP archive: expected {expected}, got {actual}"
                ));
            }
        }
        std::fs::create_dir_all(install_dir).map_err(|e| e.to_string())?;
        if archive_url.ends_with(".zip") {
            let cursor = std::io::Cursor::new(bytes.as_ref());
            let mut archive =
                zip::ZipArchive::new(cursor).map_err(|e| format!("Invalid ZIP archive: {e}"))?;
            for i in 0..archive.len() {
                let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(enclosed) = file.enclosed_name() else {
                    continue;
                };
                let out_path = install_dir.join(enclosed);
                if file.is_dir() {
                    std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                } else {
                    if let Some(parent) = out_path.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut out_f = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut file, &mut out_f).map_err(|e| e.to_string())?;
                }
            }
        } else if archive_url.ends_with(".tar.gz") || archive_url.ends_with(".tgz") {
            let tmp_tar = install_dir.join(".download.tar.gz");
            std::fs::write(&tmp_tar, &bytes).map_err(|e| e.to_string())?;
            let status = Command::new("tar")
                .args([
                    "-xzf",
                    &tmp_tar.display().to_string(),
                    "-C",
                    &install_dir.display().to_string(),
                ])
                .status()
                .await
                .map_err(|e| format!("Failed extracting tar.gz: {e}"))?;
            let _ = std::fs::remove_file(&tmp_tar);
            if !status.success() {
                return Err("tar extraction failed".into());
            }
        } else {
            let target = install_dir.join(cmd_rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&target, &bytes).map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin_path = install_dir.join(cmd_rel);
            if bin_path.is_file()
                && let Ok(meta) = std::fs::metadata(&bin_path)
            {
                let mut perm = meta.permissions();
                perm.set_mode(perm.mode() | 0o755);
                let _ = std::fs::set_permissions(&bin_path, perm);
            }
        }
        Ok(())
    }

    /// Validates and resolves the ACP working directory for a local session.
    /// Rejects explicitly passed non-existent directories instead of silently launching in an
    /// unrelated folder; falls back to the session's stored directory or `user_data_dir` only
    /// when `requested_workdir` is empty.
    pub fn resolve_session_workdir(
        &self,
        local_session_id: &str,
        requested_workdir: &str,
    ) -> Result<String, String> {
        let trimmed = requested_workdir.trim();
        if !trimmed.is_empty() {
            if Path::new(trimmed).is_dir() {
                return Ok(trimmed.to_string());
            }
            return Err(format!(
                "ACP workdir does not exist or is not a directory: {trimmed}"
            ));
        }

        let stored_dir: Option<String> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT COALESCE(NULLIF(a.workdir, ''), NULLIF(s.project_dir, ''))
                     FROM new_sessions s
                     LEFT JOIN acp_sessions a ON a.id = s.id
                     WHERE s.id = ?1
                     UNION ALL
                     SELECT NULLIF(workdir, '') FROM acp_sessions WHERE id = ?1
                     LIMIT 1",
                    params![local_session_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .map(|opt| opt.flatten())
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();

        if let Some(dir) = stored_dir {
            let d = dir.trim();
            if !d.is_empty() && Path::new(d).is_dir() {
                return Ok(d.to_string());
            }
        }

        let fallback = self.storage.user_data_dir.clone();
        if fallback.is_dir() {
            return Ok(fallback.display().to_string());
        }
        Err(format!(
            "ACP workdir unavailable for session `{local_session_id}`"
        ))
    }

    /// Cleanly disconnects the live ACP subprocess for `local_session_id` while preserving its
    /// SQLite `acp_sessions` binding so subsequent turns can resume via `session/load`.
    pub async fn disconnect_session(&self, local_session_id: &str) {
        self.cancel_elicitations_for_session(local_session_id);
        let removed = self
            .live_sessions
            .lock()
            .ok()
            .and_then(|mut g| g.remove(local_session_id));
        if let Some(sess_arc) = removed {
            let mut sess = sess_arc.lock().await;
            let agent_id = sess.agent_id.clone();
            sess.shutdown_child().await;
            self.mark_extension_disconnected(local_session_id, &agent_id);
        }
    }

    /// A21: Resets the ACP runtime and persisted remote session binding for `local_session_id`
    /// (called on `sessions.clearMessages`), so the next prompt starts a brand-new `session/new`
    /// and restarts never resume the cleared remote session ID.
    pub async fn reset_session_binding(&self, local_session_id: &str) {
        let sid = local_session_id.trim();
        if sid.is_empty() {
            return;
        }
        self.cancel_elicitations_for_session(sid);
        let removed = self
            .live_sessions
            .lock()
            .ok()
            .and_then(|mut g| g.remove(sid));
        let mut agent_id_for_ext: Option<String> = None;
        if let Some(sess_arc) = removed {
            let mut sess = sess_arc.lock().await;
            agent_id_for_ext = Some(sess.agent_id.clone());
            if sess.capabilities.close_session && !sess.remote_session_id.is_empty() {
                let close_id = sess.next_id();
                let close_req = json!({
                    "jsonrpc": "2.0",
                    "id": close_id,
                    "method": "session/close",
                    "params": { "sessionId": sess.remote_session_id }
                });
                let _ = tokio::time::timeout(
                    Duration::from_millis(150),
                    send_acp_line(&mut sess.stdin, &close_req),
                )
                .await;
            }
            sess.shutdown_child().await;
        }
        if let Ok(mut g) = self.session_commands.lock() {
            g.remove(sid);
        }
        if let Ok(mut g) = self.session_config_states.lock() {
            g.remove(sid);
        }
        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "UPDATE acp_sessions
                 SET remote_session_id = NULL, fingerprint = NULL, status = 'idle', config_json = '{}', updated_at = ?1
                 WHERE id = ?2",
                params![now, sid],
            );
            Ok(())
        });
        let aid = agent_id_for_ext.unwrap_or_else(|| "acp".into());
        let rev_opt = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = g.get_mut(sid) {
                entry["connected"] = json!(false);
                entry["remoteSessionId"] = json!("");
                entry["tasksStale"] = json!(true);
                let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
                entry["revision"] = json!(next_rev);
                Some(next_rev)
            } else {
                None
            }
        };
        if let Some(rev) = rev_opt {
            self.emit(
                "acp.extensions.changed",
                json!({
                    "conversationId": sid,
                    "agentId": aid,
                    "revision": rev,
                }),
            );
        }
    }

    /// A08 & A22: Permanently tears down the ACP child process, pending elicitations/RPCs,
    /// extension state, and persisted `acp_sessions` row for a deleted or discarded local session,
    /// marking it deleted so late callbacks can NEVER recreate an orphan `acp_sessions` row.
    pub async fn close_session_runtime(&self, local_session_id: &str) {
        let sid = local_session_id.trim();
        if sid.is_empty() {
            return;
        }
        if let Ok(mut g) = self.deleted_sessions.lock() {
            g.insert(sid.to_string());
        }
        self.cancel_elicitations_for_session(sid);
        let removed = self
            .live_sessions
            .lock()
            .ok()
            .and_then(|mut g| g.remove(sid));
        let mut agent_id_for_ext = "acp".to_string();
        if let Some(sess_arc) = removed {
            let mut sess = sess_arc.lock().await;
            agent_id_for_ext = sess.agent_id.clone();
            if sess.capabilities.close_session && !sess.remote_session_id.is_empty() {
                let close_id = sess.next_id();
                let close_req = json!({
                    "jsonrpc": "2.0",
                    "id": close_id,
                    "method": "session/close",
                    "params": { "sessionId": sess.remote_session_id }
                });
                let _ = tokio::time::timeout(
                    Duration::from_millis(120),
                    send_acp_line(&mut sess.stdin, &close_req),
                )
                .await;
            }
            sess.shutdown_child().await;
        }
        if let Ok(mut g) = self.session_commands.lock() {
            g.remove(sid);
        }
        if let Ok(mut g) = self.session_config_states.lock() {
            g.remove(sid);
        }
        if let Ok(mut g) = self.session_connect_locks.lock() {
            g.remove(sid);
        }
        let removed_ext_rev = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            g.remove(sid)
                .map(|entry| entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1)
        };
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute("DELETE FROM acp_sessions WHERE id = ?1", params![sid]);
            Ok(())
        });
        if let Some(rev) = removed_ext_rev {
            self.emit(
                "acp.extensions.changed",
                json!({
                    "conversationId": sid,
                    "agentId": agent_id_for_ext,
                    "revision": rev,
                }),
            );
        }
    }

    /// Terminates all live ACP subprocesses cleanly (e.g. on application shutdown).
    pub async fn shutdown(&self) {
        self.shutdown_token.cancel();
        let all_elicitations: Vec<PendingAcpElicitation> = self
            .elicitations
            .lock()
            .ok()
            .map(|mut g| g.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for mut entry in all_elicitations {
            if let Some(tx) = entry.tx.take() {
                let _ = tx.send(json!({ "action": "cancel" }));
            }
        }
        let all: Vec<(String, Arc<AsyncMutex<LiveAcpSession>>)> = self
            .live_sessions
            .lock()
            .ok()
            .map(|mut g| g.drain().collect())
            .unwrap_or_default();
        for (sid, sess_arc) in all {
            let mut sess = sess_arc.lock().await;
            let agent_id = sess.agent_id.clone();
            sess.shutdown_child().await;
            self.mark_extension_disconnected(&sid, &agent_id);
        }
    }

    fn evict_live_session_sync(&self, local_session_id: &str, agent_id: &str) {
        if let Ok(mut g) = self.live_sessions.lock() {
            g.remove(local_session_id);
        }
        self.mark_extension_disconnected(local_session_id, agent_id);
    }

    fn mark_extension_disconnected(&self, session_id: &str, agent_id: &str) {
        let should_emit = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = g.get_mut(session_id) {
                entry["connected"] = json!(false);
                entry["tasksStale"] = json!(true);
                let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
                entry["revision"] = json!(next_rev);
                Some(next_rev)
            } else {
                None
            }
        };
        if let Some(rev) = should_emit {
            self.emit(
                "acp.extensions.changed",
                json!({
                    "conversationId": session_id,
                    "agentId": agent_id,
                    "revision": rev,
                }),
            );
        }
    }

    fn load_persisted_binding(
        &self,
        local_session_id: &str,
    ) -> Result<Option<PersistedAcpBinding>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row: Option<(String, Option<String>, Option<String>, String)> = conn
                .query_row(
                    "SELECT agent_id, workdir, remote_session_id, config_json FROM acp_sessions WHERE id = ?1",
                    params![local_session_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((raw_agent, raw_wd, raw_remote, raw_cfg)) = row else {
                return Ok(None);
            };
            let remote_session_id = raw_remote
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let Some(remote_session_id) = remote_session_id else {
                return Ok(None);
            };
            let mut agent_id = raw_agent.trim().to_string();
            let mut workdir = raw_wd.unwrap_or_default().trim().to_string();
            if agent_id.is_empty() || agent_id == "acp" || workdir.is_empty() {
                let ns: Option<(String, Option<String>)> = conn
                    .query_row(
                        "SELECT agent_id, project_dir FROM new_sessions WHERE id = ?1",
                        params![local_session_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if let Some((ns_agent, ns_dir)) = ns {
                    if (agent_id.is_empty() || agent_id == "acp") && !ns_agent.trim().is_empty() {
                        agent_id = ns_agent.trim().to_string();
                    }
                    if workdir.is_empty()
                        && let Some(d) = ns_dir
                    {
                        workdir = d.trim().to_string();
                    }
                }
            }
            if agent_id.is_empty() || agent_id == "acp" {
                return Ok(None);
            }
            let config_json = serde_json::from_str::<Value>(&raw_cfg).unwrap_or_else(|_| json!({}));
            Ok(Some(PersistedAcpBinding {
                agent_id,
                workdir,
                remote_session_id,
                config_json,
            }))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_session_binding(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
        remote_session_id: &str,
        capabilities: &AcpNegotiatedCapabilities,
        resume_notice: Option<&str>,
        status: &str,
        config_state: Option<&Value>,
        commands: Option<&[Value]>,
        require_local_session_exists: bool,
    ) -> Result<(), String> {
        if self.is_session_deleted(local_session_id) {
            return Err(format!(
                "ACP session `{local_session_id}` was deleted; refusing to persist orphan binding"
            ));
        }
        let fp = Self::session_fingerprint(agent_id, Some(workdir), remote_session_id);
        let now = now_ms();
        let caps_val = serde_json::to_value(capabilities).unwrap_or_else(|_| json!({}));
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            if self.is_session_deleted(local_session_id) {
                return Err(format!(
                    "ACP session `{local_session_id}` was deleted; refusing to persist orphan binding"
                ));
            }
            if require_local_session_exists {
                let exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM new_sessions WHERE id = ?1",
                        params![local_session_id],
                        |_| Ok(true),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .unwrap_or(false);
                if !exists {
                    return Err(format!(
                        "Local session `{local_session_id}` no longer exists; refusing to persist orphan ACP binding"
                    ));
                }
            }
            let existing_cfg: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM acp_sessions WHERE id = ?1",
                    params![local_session_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let mut cfg = existing_cfg
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if let Some(obj) = cfg.as_object_mut() {
                obj.insert("capabilities".into(), caps_val);
                obj.insert("capabilitiesUpdatedAt".into(), json!(now));
                if let Some(notice) = resume_notice {
                    obj.insert("resumeNotice".into(), json!(notice));
                } else {
                    obj.remove("resumeNotice");
                }
                if let Some(cs) = config_state.filter(|v| v.is_object()) {
                    obj.insert("configState".into(), cs.clone());
                }
                if let Some(cmds) = commands {
                    obj.insert("commands".into(), Value::Array(cmds.to_vec()));
                }
            }
            conn.execute(
                "INSERT INTO acp_sessions (id, agent_id, workdir, remote_session_id, fingerprint, status, config_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                   agent_id = excluded.agent_id,
                   workdir = excluded.workdir,
                   remote_session_id = excluded.remote_session_id,
                   fingerprint = excluded.fingerprint,
                   status = excluded.status,
                   config_json = excluded.config_json,
                   updated_at = excluded.updated_at",
                params![
                    local_session_id,
                    agent_id,
                    workdir,
                    remote_session_id,
                    fp,
                    status,
                    cfg.to_string(),
                    now,
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    async fn spawn_and_initialize(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<
        (
            tokio::process::Child,
            tokio::process::ChildStdin,
            BufReader<tokio::process::ChildStdout>,
            Arc<Mutex<BoundedStderrBuffer>>,
            AcpNegotiatedCapabilities,
            String,
            u64,
        ),
        AcpConnectError,
    > {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AcpConnectError::Cancelled);
        }
        let spec = self
            .resolve_launch_spec(agent_id)
            .map_err(AcpConnectError::Other)?;
        let display_name = spec.display_name.clone();
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !workdir.trim().is_empty() && Path::new(workdir).is_dir() {
            cmd.current_dir(workdir);
        }
        let augmented_path = self.tools.augmented_path_env(
            spec.env
                .get("PATH")
                .or_else(|| spec.env.get("Path"))
                .map(String::as_str),
        );
        if !augmented_path.is_empty() {
            cmd.env("PATH", &augmented_path);
            #[cfg(windows)]
            cmd.env("Path", &augmented_path);
        }
        for (k, v) in &spec.env {
            if k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("path")) {
                continue;
            }
            cmd.env(k, v);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd.kill_on_drop(true).spawn().map_err(|e| {
            AcpConnectError::Other(format!(
                "Failed spawning ACP agent `{agent_id}` (`{}`): {e}",
                spec.program
            ))
        })?;
        let mut stdin = child.stdin.take().ok_or_else(|| {
            AcpConnectError::Other(format!("ACP agent `{agent_id}` stdin unavailable"))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            AcpConnectError::Other(format!("ACP agent `{agent_id}` stdout unavailable"))
        })?;
        let stderr = child.stderr.take();
        let stderr_buf = Arc::new(Mutex::new(BoundedStderrBuffer::new(MAX_STDERR_RING_BYTES)));
        if let Some(mut serr) = stderr {
            let buf_ref = Arc::clone(&stderr_buf);
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                while let Ok(n) = serr.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut g) = buf_ref.lock() {
                        g.push_bytes(&chunk[..n]);
                    }
                }
            });
        }
        let mut reader = BufReader::new(stdout);

        // 1. initialize (advertising elicitation support for A15!)
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                    "elicitation": { "form": {}, "url": {} },
                    "_meta": {
                        "lody": {
                            "subagentEvents": { "version": 1 }
                        }
                    }
                },
                "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
            }
        });
        if let Err(err) = send_acp_line(&mut stdin, &init_req).await {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
            return Err(AcpConnectError::Other(format_error_with_stderr(
                &format!("ACP agent `{agent_id}` initialize send failed: {err}"),
                stderr_note.as_deref(),
            )));
        }

        let init_res = exchange_acp_rpc(
            &mut stdin,
            &mut reader,
            1,
            DEFAULT_INIT_TIMEOUT,
            cancel,
            local_session_id,
            "",
            agent_id,
            &display_name,
            None,
            None,
            DEFAULT_PERMISSION_TIMEOUT,
            Some(&self.mismatched_session_notifications),
            |_, _| {},
        )
        .await;
        let init_val = match init_res {
            Ok(v) => v,
            Err(AcpRpcError::Cancelled) => {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                return Err(AcpConnectError::Cancelled);
            }
            Err(rpc_err) => {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                if is_auth_required_rpc_error(&rpc_err) {
                    let methods = extract_auth_methods_from_error(&rpc_err);
                    return Err(AcpConnectError::AuthRequired {
                        message: rpc_err.message(),
                        methods,
                    });
                }
                let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                return Err(AcpConnectError::Other(format_error_with_stderr(
                    &format!(
                        "ACP agent `{agent_id}` initialize failed: {}",
                        rpc_err.message()
                    ),
                    stderr_note.as_deref(),
                )));
            }
        };
        let capabilities = parse_negotiated_capabilities(&init_val);
        if let Ok(mut g) = self.agent_auth_methods.lock() {
            g.insert(agent_id.to_string(), capabilities.auth_methods.clone());
        }
        Ok((
            child,
            stdin,
            reader,
            stderr_buf,
            capabilities,
            display_name,
            2,
        ))
    }

    async fn ensure_live_session_for_prompt(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
        cancel: Option<&CancellationToken>,
        require_local_session_exists: bool,
    ) -> Result<(Arc<AsyncMutex<LiveAcpSession>>, bool, Option<String>), AcpConnectError> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AcpConnectError::Cancelled);
        }
        if self.is_session_deleted(local_session_id) {
            return Err(AcpConnectError::Cancelled);
        }
        if require_local_session_exists && !self.local_session_exists_in_db(local_session_id) {
            return Err(AcpConnectError::Other(format!(
                "Local session `{local_session_id}` does not exist"
            )));
        }

        // A18: Serialize connection establishment per local_session_id so overlapping requests
        // never race into duplicate `session/new` calls!
        let connect_lock = self.session_connect_lock(local_session_id);
        let _connect_guard = if let Some(tok) = cancel {
            tokio::select! {
                biased;
                _ = tok.cancelled() => return Err(AcpConnectError::Cancelled),
                guard = connect_lock.lock() => guard,
            }
        } else {
            connect_lock.lock().await
        };

        if cancel.is_some_and(CancellationToken::is_cancelled)
            || self.is_session_deleted(local_session_id)
        {
            return Err(AcpConnectError::Cancelled);
        }

        // 1. Reuse existing live session for this exact local_session_id if alive & matching.
        let existing_live = self
            .live_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(local_session_id).cloned());
        if let Some(sess_arc) = existing_live {
            let mut reusable = false;
            {
                let mut guard = sess_arc.lock().await;
                if guard.agent_id == agent_id && guard.workdir == workdir && guard.is_alive() {
                    reusable = true;
                } else {
                    guard.shutdown_child().await;
                }
            }
            if reusable {
                return Ok((sess_arc, true, None));
            }
            self.evict_live_session_sync(local_session_id, agent_id);
        }

        // 2. Check persisted SQLite binding for this local_session_id ONLY (never merge across local sessions!).
        let persisted = self
            .load_persisted_binding(local_session_id)
            .map_err(AcpConnectError::Other)?;
        let prev_remote_sid = persisted
            .as_ref()
            .filter(|b| b.agent_id == agent_id && (b.workdir.is_empty() || b.workdir == workdir))
            .map(|b| b.remote_session_id.clone());

        // 3. Spawn process & initialize (capture fresh negotiated capabilities & authMethods).
        let (mut child, mut stdin, mut reader, stderr_buf, capabilities, agent_name, mut next_id) =
            self.spawn_and_initialize(local_session_id, agent_id, workdir, cancel)
                .await?;

        if cancel.is_some_and(CancellationToken::is_cancelled)
            || self.is_session_deleted(local_session_id)
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(AcpConnectError::Cancelled);
        }

        // A14: Resolve user-selected, enabled shared MCP servers filtered by negotiated mcpCapabilities!
        let mcp_servers = self.resolve_shared_mcp_servers(&capabilities);

        let mut resumed = false;
        let mut resume_notice: Option<String> = None;
        let mut remote_session_id: Option<String> = None;
        let mut initial_config_state: Option<Value> = None;
        let cached_config = prev_remote_sid
            .as_ref()
            .map(|_| self.get_session_config_state(local_session_id));
        let mut initial_commands: Option<Vec<Value>> = None;

        // 4. Attempt session/load (or session/resume) if we had a persisted remote session ID.
        if let Some(prev_rid) = prev_remote_sid {
            if capabilities.load_session {
                let load_id = next_id;
                next_id += 1;
                let load_req = json!({
                    "jsonrpc": "2.0",
                    "id": load_id,
                    "method": "session/load",
                    "params": {
                        "sessionId": prev_rid,
                        "cwd": workdir,
                        "mcpServers": mcp_servers,
                    }
                });
                let load_result = match send_acp_line(&mut stdin, &load_req).await {
                    Ok(()) => {
                        // Suppress historical chat/tool replay notifications during session/load,
                        // while capturing available_commands_update & config_option_update!
                        exchange_acp_rpc(
                            &mut stdin,
                            &mut reader,
                            load_id,
                            DEFAULT_SESSION_TIMEOUT,
                            cancel,
                            local_session_id,
                            &prev_rid,
                            agent_id,
                            &agent_name,
                            None,
                            None,
                            DEFAULT_PERMISSION_TIMEOUT,
                            Some(&self.mismatched_session_notifications),
                            |method, params| {
                                if method == "session/update"
                                    && matches_remote_session_id(params, &prev_rid)
                                {
                                    capture_session_metadata_update(
                                        params,
                                        cached_config.as_ref(),
                                        &mut initial_config_state,
                                        &mut initial_commands,
                                    );
                                }
                            },
                        )
                        .await
                    }
                    Err(e) => Err(AcpRpcError::Io(e)),
                };
                match load_result {
                    Ok(res) => {
                        let loaded_rid = res
                            .get("sessionId")
                            .or_else(|| res.get("session_id"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                            .unwrap_or(prev_rid);
                        if let Some(cs) = normalize_acp_config_state(&res) {
                            initial_config_state = Some(cs);
                        }
                        remote_session_id = Some(loaded_rid);
                        resumed = true;
                    }
                    Err(AcpRpcError::Cancelled) => {
                        let _ = child.kill().await;
                        let _ =
                            tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                        return Err(AcpConnectError::Cancelled);
                    }
                    Err(rpc_err) if is_auth_required_rpc_error(&rpc_err) => {
                        let _ = child.kill().await;
                        let _ =
                            tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                        let mut methods = capabilities.auth_methods.clone();
                        let err_methods = extract_auth_methods_from_error(&rpc_err);
                        if methods.is_empty() && !err_methods.is_empty() {
                            methods = err_methods;
                        }
                        return Err(AcpConnectError::AuthRequired {
                            message: rpc_err.message(),
                            methods,
                        });
                    }
                    Err(err) => {
                        resume_notice = Some(format!(
                            "Failed to resume ACP session `{prev_rid}` via session/load ({}); created a new remote session.",
                            err.message()
                        ));
                    }
                }
            } else if capabilities.resume_session {
                let resume_id = next_id;
                next_id += 1;
                let resume_req = json!({
                    "jsonrpc": "2.0",
                    "id": resume_id,
                    "method": "session/resume",
                    "params": {
                        "sessionId": prev_rid,
                        "cwd": workdir,
                        "mcpServers": mcp_servers,
                    }
                });
                let resume_result = match send_acp_line(&mut stdin, &resume_req).await {
                    Ok(()) => {
                        exchange_acp_rpc(
                            &mut stdin,
                            &mut reader,
                            resume_id,
                            DEFAULT_SESSION_TIMEOUT,
                            cancel,
                            local_session_id,
                            &prev_rid,
                            agent_id,
                            &agent_name,
                            None,
                            None,
                            DEFAULT_PERMISSION_TIMEOUT,
                            Some(&self.mismatched_session_notifications),
                            |method, params| {
                                if method == "session/update"
                                    && matches_remote_session_id(params, &prev_rid)
                                {
                                    capture_session_metadata_update(
                                        params,
                                        cached_config.as_ref(),
                                        &mut initial_config_state,
                                        &mut initial_commands,
                                    );
                                }
                            },
                        )
                        .await
                    }
                    Err(e) => Err(AcpRpcError::Io(e)),
                };
                match resume_result {
                    Ok(res) => {
                        let loaded_rid = res
                            .get("sessionId")
                            .or_else(|| res.get("session_id"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                            .unwrap_or(prev_rid);
                        if let Some(cs) = normalize_acp_config_state(&res) {
                            initial_config_state = Some(cs);
                        }
                        remote_session_id = Some(loaded_rid);
                        resumed = true;
                    }
                    Err(AcpRpcError::Cancelled) => {
                        let _ = child.kill().await;
                        let _ =
                            tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                        return Err(AcpConnectError::Cancelled);
                    }
                    Err(rpc_err) if is_auth_required_rpc_error(&rpc_err) => {
                        let _ = child.kill().await;
                        let _ =
                            tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                        let mut methods = capabilities.auth_methods.clone();
                        let err_methods = extract_auth_methods_from_error(&rpc_err);
                        if methods.is_empty() && !err_methods.is_empty() {
                            methods = err_methods;
                        }
                        return Err(AcpConnectError::AuthRequired {
                            message: rpc_err.message(),
                            methods,
                        });
                    }
                    Err(err) => {
                        resume_notice = Some(format!(
                            "Failed to resume ACP session `{prev_rid}` via session/resume ({}); created a new remote session.",
                            err.message()
                        ));
                    }
                }
            } else {
                resume_notice = Some(format!(
                    "ACP agent `{agent_id}` does not support session/load; started a new remote session instead of resuming `{prev_rid}`."
                ));
            }
        }

        // 5. Explicitly call session/new when no remote session was resumed.
        let remote_sid = if let Some(rid) = remote_session_id {
            rid
        } else {
            if cancel.is_some_and(CancellationToken::is_cancelled)
                || self.is_session_deleted(local_session_id)
            {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                return Err(AcpConnectError::Cancelled);
            }
            let new_id = next_id;
            next_id += 1;
            let new_req = json!({
                "jsonrpc": "2.0",
                "id": new_id,
                "method": "session/new",
                "params": {
                    "cwd": workdir,
                    "mcpServers": mcp_servers,
                }
            });
            if let Err(err) = send_acp_line(&mut stdin, &new_req).await {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                return Err(AcpConnectError::Other(format_error_with_stderr(
                    &format!("ACP agent `{agent_id}` session/new send failed: {err}"),
                    stderr_note.as_deref(),
                )));
            }
            let new_res = exchange_acp_rpc(
                &mut stdin,
                &mut reader,
                new_id,
                DEFAULT_SESSION_TIMEOUT,
                cancel,
                local_session_id,
                "",
                agent_id,
                &agent_name,
                None,
                None,
                DEFAULT_PERMISSION_TIMEOUT,
                Some(&self.mismatched_session_notifications),
                |method, params| {
                    if method == "session/update" {
                        capture_session_metadata_update(
                            params,
                            None,
                            &mut initial_config_state,
                            &mut initial_commands,
                        );
                    }
                },
            )
            .await;
            let new_val = match new_res {
                Ok(v) => v,
                Err(AcpRpcError::Cancelled) => {
                    let _ = child.kill().await;
                    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                    return Err(AcpConnectError::Cancelled);
                }
                Err(rpc_err) => {
                    let _ = child.kill().await;
                    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    if is_auth_required_rpc_error(&rpc_err) {
                        let mut methods = capabilities.auth_methods.clone();
                        let err_methods = extract_auth_methods_from_error(&rpc_err);
                        if methods.is_empty() && !err_methods.is_empty() {
                            methods = err_methods;
                        }
                        return Err(AcpConnectError::AuthRequired {
                            message: rpc_err.message(),
                            methods,
                        });
                    }
                    let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                    return Err(AcpConnectError::Other(format_error_with_stderr(
                        &format!(
                            "ACP agent `{agent_id}` session/new failed: {}",
                            rpc_err.message()
                        ),
                        stderr_note.as_deref(),
                    )));
                }
            };
            if let Some(cs) = normalize_acp_config_state(&new_val) {
                initial_config_state = Some(cs);
            }
            new_val
                .get("sessionId")
                .or_else(|| new_val.get("session_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .ok_or_else(|| {
                    AcpConnectError::Other(format!(
                        "ACP agent `{agent_id}` returned session/new without a valid sessionId"
                    ))
                })?
        };

        // Check deletion before persisting binding (A08 & A22)!
        if self.is_session_deleted(local_session_id) {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(AcpConnectError::Cancelled);
        }

        let connection_id = format!("conn-{}", uuid::Uuid::new_v4());
        if let Err(err) = self.persist_session_binding(
            local_session_id,
            agent_id,
            workdir,
            &remote_sid,
            &capabilities,
            resume_notice.as_deref(),
            "active",
            initial_config_state.as_ref(),
            initial_commands.as_deref(),
            require_local_session_exists,
        ) {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            return Err(AcpConnectError::Other(err));
        }

        if let Some(ref cs) = initial_config_state {
            self.update_session_config_state(local_session_id, agent_id, workdir, cs.clone());
        }
        if let Some(ref cmds) = initial_commands {
            self.update_session_commands(local_session_id, agent_id, cmds.clone());
        }

        self.sync_extension_connection_state(
            local_session_id,
            agent_id,
            &connection_id,
            &remote_sid,
            &capabilities,
            resume_notice.as_deref(),
        );

        let live = Arc::new(AsyncMutex::new(LiveAcpSession {
            local_session_id: local_session_id.to_string(),
            agent_id: agent_id.to_string(),
            agent_name,
            workdir: workdir.to_string(),
            remote_session_id: remote_sid,
            connection_id,
            capabilities,
            config_state: initial_config_state,
            commands: initial_commands.unwrap_or_default(),
            next_rpc_id: next_id,
            child,
            stdin,
            reader,
            stderr_buf,
        }));
        if let Ok(mut g) = self.live_sessions.lock() {
            g.insert(local_session_id.to_string(), Arc::clone(&live));
        }
        Ok((live, resumed, resume_notice))
    }

    /// A11 & A16: Warms up a draft ACP session via real `initialize` + `session/new`, capturing
    /// `configOptions`, `available_commands_update`, and real `auth_required` challenges.
    pub async fn prepare_draft_session(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
    ) -> Result<AcpDraftPrepareResult, String> {
        let resolved_wd = self.resolve_session_workdir(local_session_id, workdir)?;
        let agent_name = self
            .resolve_launch_spec(agent_id)
            .map(|s| s.display_name)
            .unwrap_or_else(|_| agent_id.to_string());
        match self
            .ensure_live_session_for_prompt(local_session_id, agent_id, &resolved_wd, None, true)
            .await
        {
            Ok((_live, _resumed, _notice)) => {
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE acp_sessions SET status = 'idle', updated_at = ?1 WHERE id = ?2",
                        params![now_ms(), local_session_id],
                    );
                    Ok(())
                });
                Ok(AcpDraftPrepareResult::Ready)
            }
            Err(AcpConnectError::AuthRequired { message, methods }) => {
                let cid = format!("acp-chal-{}", uuid::Uuid::new_v4());
                let challenge = json!({
                    "id": cid,
                    "agentId": agent_id,
                    "agentName": agent_name,
                    "workdir": resolved_wd,
                    "methods": methods,
                    "origin": "draft_session",
                    "sessionId": local_session_id,
                    "message": message,
                });
                if let Ok(mut g) = self.challenges.lock() {
                    g.insert(cid, challenge.clone());
                }
                Ok(AcpDraftPrepareResult::AuthRequired(challenge))
            }
            Err(AcpConnectError::Cancelled) => Err("ACP draft warmup cancelled".into()),
            Err(AcpConnectError::Other(e)) => Err(e),
        }
    }

    /// A11: Sends a real `session/set_config_option` (or `session/set_mode` / `session/set_model`
    /// for legacy options) over the active ACP connection, updates local state ONLY after remote
    /// confirmation, and rolls back cleanly on rejection/failure.
    pub async fn set_session_config_option(
        &self,
        local_session_id: &str,
        config_id: &str,
        value: Value,
    ) -> Result<Value, String> {
        self.set_config_option(local_session_id, config_id, value, None)
            .await
    }

    async fn set_config_option(
        &self,
        local_session_id: &str,
        config_id: &str,
        value: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, String> {
        let sid = local_session_id.trim();
        let cid = config_id.trim();
        if sid.is_empty() || cid.is_empty() {
            return Err("ACP setAcpSessionConfigOption requires sessionId and configId".into());
        }

        // Resolve agent_id + workdir from live session, acp_sessions, or new_sessions
        let (agent_id, workdir) = {
            let live_meta = self
                .live_sessions
                .lock()
                .ok()
                .and_then(|g| g.get(sid).cloned());
            if let Some(arc) = live_meta {
                let guard = arc.lock().await;
                (guard.agent_id.clone(), guard.workdir.clone())
            } else {
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let row: Option<(String, Option<String>)> = conn
                        .query_row(
                            "SELECT COALESCE(NULLIF(a.agent_id, ''), NULLIF(s.agent_id, ''), ''),
                                    COALESCE(NULLIF(a.workdir, ''), NULLIF(s.project_dir, ''), '')
                             FROM new_sessions s
                             LEFT JOIN acp_sessions a ON a.id = s.id
                             WHERE s.id = ?1
                             UNION ALL
                             SELECT agent_id, workdir FROM acp_sessions WHERE id = ?1
                             LIMIT 1",
                            params![sid],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    Ok(row.unwrap_or_else(|| (String::new(), None)))
                })
                .map(|(a, w)| (a, w.unwrap_or_default()))?
            }
        };
        if agent_id.is_empty() || agent_id == "acp" {
            return Err(format!("ACP session `{sid}` has no valid ACP agentId"));
        }
        let resolved_wd = self.resolve_session_workdir(sid, &workdir)?;
        let require_local = self.local_session_exists_in_db(sid);

        let (sess_arc, _, _) = self
            .ensure_live_session_for_prompt(sid, &agent_id, &resolved_wd, cancel, require_local)
            .await
            .map_err(|e| e.into_message())?;

        let prev_state = self.get_session_config_state(sid);
        let is_legacy_mode = cid == LEGACY_MODE_CONFIG_ID
            || (prev_state.get("source").and_then(Value::as_str) == Some("legacy")
                && config_option_category(&prev_state, cid) == Some("mode"));
        let is_legacy_model = cid == LEGACY_MODEL_CONFIG_ID
            || (prev_state.get("source").and_then(Value::as_str) == Some("legacy")
                && config_option_category(&prev_state, cid) == Some("model"));

        let mut evict_dead = false;
        // Seed the candidate only. Standalone mode notifications must override the
        // requested value in wire order, even when the RPC acknowledges with {}.
        let mut live_updated_state = prev_state
            .is_object()
            .then(|| update_config_state_option_value(&prev_state, cid, &value));
        let rpc_res = {
            let mut sess = sess_arc.lock().await;
            let remote_sid = sess.remote_session_id.clone();
            let agent_name = sess.agent_name.clone();
            let rpc_id = sess.next_id();
            let req = if is_legacy_mode {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "session/set_mode",
                    "params": {
                        "sessionId": remote_sid,
                        "modeId": value,
                    }
                })
            } else if is_legacy_model {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "session/set_model",
                    "params": {
                        "sessionId": remote_sid,
                        "modelId": value,
                    }
                })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "session/set_config_option",
                    "params": {
                        "sessionId": remote_sid,
                        "configId": cid,
                        "value": value,
                    }
                })
            };

            if let Err(err) = send_acp_line(&mut sess.stdin, &req).await {
                evict_dead = true;
                Err(format!("ACP config option send failed: {err}"))
            } else {
                let LiveAcpSession { stdin, reader, .. } = &mut *sess;
                match exchange_acp_rpc(
                    stdin,
                    reader,
                    rpc_id,
                    DEFAULT_SESSION_TIMEOUT,
                    cancel,
                    sid,
                    &remote_sid,
                    &agent_id,
                    &agent_name,
                    None,
                    None,
                    DEFAULT_PERMISSION_TIMEOUT,
                    Some(&self.mismatched_session_notifications),
                    |method, params| {
                        if method == "session/update"
                            && matches_remote_session_id(params, &remote_sid)
                        {
                            let mut ignored_cmds = None;
                            capture_session_metadata_update(
                                params,
                                None,
                                &mut live_updated_state,
                                &mut ignored_cmds,
                            );
                        }
                    },
                )
                .await
                {
                    Ok(v) => Ok(v),
                    Err(rpc_err) => {
                        if matches!(
                            rpc_err,
                            AcpRpcError::Eof
                                | AcpRpcError::Io(_)
                                | AcpRpcError::Timeout(_)
                                | AcpRpcError::Cancelled
                        ) {
                            evict_dead = true;
                        }
                        Err(rpc_err.message())
                    }
                }
            }
        };

        if evict_dead {
            self.evict_live_session_sync(sid, &agent_id);
        }

        // On remote rejection/error, DO NOT overwrite local configState!
        let resp = rpc_res?;
        let next_state = normalize_acp_config_state(&resp)
            .or(live_updated_state)
            .unwrap_or(Value::Null);

        if next_state.is_object() {
            {
                let mut guard = sess_arc.lock().await;
                guard.config_state = Some(next_state.clone());
            }
            self.update_session_config_state(sid, &agent_id, &resolved_wd, next_state.clone());
        }
        Ok(next_state)
    }

    /// Ensures a live ACP connection exists for an ALREADY-BOUND session (for A05 history & A06
    /// extensions). Never fabricates a binding or writes bogus `acp_sessions` rows for unbound
    /// sessions.
    async fn ensure_live_session_for_bound(
        &self,
        local_session_id: &str,
    ) -> Result<Arc<AsyncMutex<LiveAcpSession>>, String> {
        let sid = local_session_id.trim();
        if sid.is_empty() {
            return Err("ACP sessionId is required".into());
        }
        if self.is_session_deleted(sid) {
            return Err(format!("ACP session `{sid}` was deleted"));
        }

        let connect_lock = self.session_connect_lock(sid);
        let _connect_guard = connect_lock.lock().await;

        // 1. Check live in-memory session first.
        let existing_live = self
            .live_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(sid).cloned());
        if let Some(sess_arc) = existing_live {
            let mut alive = false;
            let agent_id;
            {
                let mut guard = sess_arc.lock().await;
                agent_id = guard.agent_id.clone();
                if guard.is_alive() {
                    alive = true;
                } else {
                    guard.shutdown_child().await;
                }
            }
            if alive {
                return Ok(sess_arc);
            }
            self.evict_live_session_sync(sid, &agent_id);
        }

        // 2. Require a real persisted remote binding in SQLite `acp_sessions`.
        let binding = self
            .load_persisted_binding(sid)?
            .ok_or_else(|| format!("ACP session `{sid}` has no valid remote session binding"))?;
        let workdir = self.resolve_session_workdir(sid, &binding.workdir)?;

        // 3. Spawn & initialize to obtain freshly negotiated capabilities.
        let (mut child, mut stdin, mut reader, stderr_buf, capabilities, agent_name, mut next_id) =
            self.spawn_and_initialize(sid, &binding.agent_id, &workdir, None)
                .await
                .map_err(|e| e.into_message())?;

        // A14: Pass configured shared MCP servers on extension reconnect too!
        let mcp_servers = self.resolve_shared_mcp_servers(&capabilities);

        let mut remote_config = None;
        let cached_config = self.get_session_config_state(sid);
        let mut remote_commands = None;
        // 4. If agent advertises loadSession (or resumeSession), attach to the existing remote_session_id.
        if capabilities.load_session || capabilities.resume_session {
            let attach_method = if capabilities.load_session {
                "session/load"
            } else {
                "session/resume"
            };
            let load_id = next_id;
            next_id += 1;
            let load_req = json!({
                "jsonrpc": "2.0",
                "id": load_id,
                "method": attach_method,
                "params": {
                    "sessionId": binding.remote_session_id,
                    "cwd": workdir,
                    "mcpServers": mcp_servers,
                }
            });
            if let Err(err) = send_acp_line(&mut stdin, &load_req).await {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                return Err(format!(
                    "Failed loading bound ACP session `{}`: {err}",
                    binding.remote_session_id
                ));
            }
            match exchange_acp_rpc(
                &mut stdin,
                &mut reader,
                load_id,
                DEFAULT_SESSION_TIMEOUT,
                None,
                sid,
                &binding.remote_session_id,
                &binding.agent_id,
                &agent_name,
                None,
                None,
                DEFAULT_PERMISSION_TIMEOUT,
                Some(&self.mismatched_session_notifications),
                |method, params| {
                    if method == "session/update"
                        && matches_remote_session_id(params, &binding.remote_session_id)
                    {
                        capture_session_metadata_update(
                            params,
                            Some(&cached_config),
                            &mut remote_config,
                            &mut remote_commands,
                        );
                    }
                },
            )
            .await
            {
                Ok(reply) => {
                    remote_config = normalize_acp_config_state(&reply).or(remote_config);
                }
                Err(rpc_err) => {
                    let _ = child.kill().await;
                    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                    let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                    return Err(format_error_with_stderr(
                        &format!(
                            "Failed loading bound ACP session `{}`: {}",
                            binding.remote_session_id,
                            rpc_err.message()
                        ),
                        stderr_note.as_deref(),
                    ));
                }
            }
        }

        let connection_id = format!("conn-{}", uuid::Uuid::new_v4());
        self.persist_session_binding(
            sid,
            &binding.agent_id,
            &workdir,
            &binding.remote_session_id,
            &capabilities,
            None,
            "idle",
            remote_config.as_ref(),
            remote_commands.as_deref(),
            false,
        )?;
        if let Some(state) = &remote_config {
            self.update_session_config_state(sid, &binding.agent_id, &workdir, state.clone());
        }
        if let Some(commands) = &remote_commands {
            self.update_session_commands(sid, &binding.agent_id, commands.clone());
        }
        self.sync_extension_connection_state(
            sid,
            &binding.agent_id,
            &connection_id,
            &binding.remote_session_id,
            &capabilities,
            None,
        );

        let live = Arc::new(AsyncMutex::new(LiveAcpSession {
            local_session_id: sid.to_string(),
            agent_id: binding.agent_id,
            agent_name,
            workdir,
            remote_session_id: binding.remote_session_id,
            connection_id,
            capabilities,
            config_state: remote_config,
            commands: remote_commands
                .or_else(|| {
                    binding
                        .config_json
                        .get("commands")
                        .and_then(Value::as_array)
                        .cloned()
                })
                .unwrap_or_default(),
            next_rpc_id: next_id,
            child,
            stdin,
            reader,
            stderr_buf,
        }));
        if let Ok(mut g) = self.live_sessions.lock() {
            g.insert(sid.to_string(), Arc::clone(&live));
        }
        Ok(live)
    }

    /// Strongly-typed ACP session prompt entry point (A01–A23).
    /// Resolves the agent strictly by `req.agent_id`, validates `req.workdir`, serializes
    /// per-session connection establishment, checks cancellation before handshake & before write,
    /// filters notifications by `params.sessionId`, streams text/thought/plan/tool_call/commands/
    /// configOptions, bridges permissions & elicitations, and returns a structured outcome.
    pub async fn run_acp_session_prompt(
        &self,
        mut req: AcpSessionPromptRequest,
    ) -> Result<AcpPromptOutcome, String> {
        let cancel = req
            .cancel
            .as_ref()
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        req.cancel = Some(cancel.clone());
        let prompt = self.run_prompt(req);
        tokio::pin!(prompt);
        tokio::select! {
            biased;
            _ = self.shutdown_token.cancelled() => {
                cancel.cancel();
                prompt.await
            }
            result = &mut prompt => result,
        }
    }

    async fn run_prompt(&self, req: AcpSessionPromptRequest) -> Result<AcpPromptOutcome, String> {
        let local_session_id = req.local_session_id.trim().to_string();
        if local_session_id.is_empty() {
            return Err("ACP prompt requires a non-empty local_session_id".into());
        }
        let agent_id = req.agent_id.trim().to_string();
        if agent_id.is_empty() {
            return Err("ACP prompt requires a non-empty agent_id".into());
        }
        if req
            .cancel
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
            || self.is_session_deleted(&local_session_id)
        {
            return Ok(AcpPromptOutcome {
                text: String::new(),
                stop_reason: "cancelled".into(),
                status: AcpPromptStatus::Cancelled,
                error: Some("ACP prompt was cancelled".into()),
                stderr_summary: None,
                diagnostic_detail: None,
                remote_session_id: String::new(),
                resumed: false,
                resume_notice: None,
            });
        }
        let workdir = self.resolve_session_workdir(&local_session_id, &req.workdir)?;
        // Validate agent registration up front so unknown agent errors ALWAYS name `agent_id`.
        let _ = self.resolve_launch_spec(&agent_id)?;

        // session/load may reset the mode that was displayed when the user sent this turn.
        let cached_state = self.get_session_config_state(&local_session_id);
        let expected_mode = mode_option(&cached_state)
            .and_then(|opt| opt["currentValue"].as_str())
            .filter(|mode| !mode.is_empty());
        let (sess_arc, resumed, resume_notice) = match self
            .ensure_live_session_for_prompt(
                &local_session_id,
                &agent_id,
                &workdir,
                req.cancel.as_ref(),
                req.require_local_session_exists,
            )
            .await
        {
            Ok(v) => v,
            Err(AcpConnectError::Cancelled) => {
                return Ok(AcpPromptOutcome {
                    text: String::new(),
                    stop_reason: "cancelled".into(),
                    status: AcpPromptStatus::Cancelled,
                    error: Some("ACP prompt was cancelled".into()),
                    stderr_summary: None,
                    diagnostic_detail: None,
                    remote_session_id: String::new(),
                    resumed: false,
                    resume_notice: None,
                });
            }
            Err(AcpConnectError::AuthRequired { message, .. }) => {
                return Err(format!(
                    "ACP agent `{agent_id}` requires authentication: {message}"
                ));
            }
            Err(AcpConnectError::Other(err)) => return Err(err),
        };

        // Some ACP agents return no configuration on load. In that case require a
        // successful explicit restore instead of treating the cached value as live.
        if let Some(expected) = expected_mode {
            let silent_resume = resumed && sess_arc.lock().await.config_state.is_none();
            if silent_resume
                && !req
                    .cancel
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
            {
                let id = mode_option(&cached_state)
                    .and_then(|opt| opt["id"].as_str())
                    .ok_or("Missing ACP mode option ID")?;
                let restored = self
                    .set_config_option(&local_session_id, id, json!(expected), req.cancel.as_ref())
                    .await;
                let cancelled = req
                    .cancel
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled);
                let confirmed = restored
                    .as_ref()
                    .ok()
                    .and_then(mode_option)
                    .and_then(|opt| opt["currentValue"].as_str())
                    == Some(expected);
                if cancelled || !confirmed {
                    self.disconnect_session(&local_session_id).await;
                    if !cancelled {
                        restored?;
                        return Err(
                            "ACP did not confirm the restored mode. No prompt was sent.".into()
                        );
                    }
                }
            }
        }

        let effective_perm_handler = req
            .on_permission_request
            .clone()
            .or_else(|| self.permission_handler.read().ok().and_then(|g| g.clone()));
        let elicitation_handler = self.build_elicitation_handler();
        let permission_timeout = req.permission_timeout.unwrap_or(DEFAULT_PERMISSION_TIMEOUT);
        let prompt_timeout = req.prompt_timeout.unwrap_or(DEFAULT_PROMPT_TIMEOUT);
        let on_chunk = req.on_chunk.clone();
        let on_event = req.on_event.clone();
        let cancel = req.cancel.clone();

        let mut ext_notifications: Vec<(String, Value)> = Vec::new();
        let mut pending_commands_update: Option<Vec<Value>> = None;
        let mut pending_config_update: Option<Value> = None;
        let mut evict_dead = false;
        let mut prompt_sent = false;

        let outcome = {
            let mut sess = sess_arc.lock().await;
            // A18 & A22: Re-check cancellation & deletion AFTER acquiring session lock and BEFORE writing `session/prompt`!
            if cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                || self.is_session_deleted(&local_session_id)
            {
                let remote_sid = sess.remote_session_id.clone();
                if self.is_session_deleted(&local_session_id) {
                    sess.shutdown_child().await;
                    evict_dead = true;
                }
                AcpPromptOutcome {
                    text: String::new(),
                    stop_reason: "cancelled".into(),
                    status: AcpPromptStatus::Cancelled,
                    error: Some("ACP prompt was cancelled".into()),
                    stderr_summary: None,
                    diagnostic_detail: None,
                    remote_session_id: remote_sid,
                    resumed,
                    resume_notice,
                }
            } else {
                if let Some(expected) = expected_mode {
                    let actual = sess
                        .config_state
                        .as_ref()
                        .and_then(mode_option)
                        .and_then(|opt| opt["currentValue"].as_str())
                        .unwrap_or_default();
                    if actual != expected {
                        let mode = if actual.is_empty() {
                            "unconfirmed"
                        } else {
                            actual
                        };
                        return Err(format!(
                            "ACP mode changed from {expected} to {mode}. Review the mode and retry. No prompt was sent."
                        ));
                    }
                }
                sess.clear_stderr();
                let remote_sid = sess.remote_session_id.clone();
                let agent_name = sess.agent_name.clone();
                let prompt_blocks =
                    build_prompt_blocks(&req.prompt, req.raw_content.as_ref(), &sess.capabilities);
                let rpc_id = sess.next_id();
                let prompt_req = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "session/prompt",
                    "params": {
                        "sessionId": remote_sid,
                        "prompt": prompt_blocks,
                    }
                });

                // Even a failed write may have delivered the prompt to the agent.
                prompt_sent = true;
                let send_res = send_acp_line(&mut sess.stdin, &prompt_req).await;
                let mut accumulated = String::new();

                let rpc_res = match send_res {
                    Ok(()) => {
                        let LiveAcpSession { stdin, reader, .. } = &mut *sess;
                        exchange_acp_rpc(
                            stdin,
                            reader,
                            rpc_id,
                            prompt_timeout,
                            cancel.as_ref(),
                            &local_session_id,
                            &remote_sid,
                            &agent_id,
                            &agent_name,
                            effective_perm_handler.as_ref(),
                            Some(&elicitation_handler),
                            permission_timeout,
                            Some(&self.mismatched_session_notifications),
                            |method, params| {
                                if method == "elicitation/complete" {
                                    if params.get("sessionId").is_some()
                                        && !matches_remote_session_id(params, &remote_sid)
                                    {
                                        return;
                                    }
                                    if let Some(eid) =
                                        params.get("elicitationId").and_then(Value::as_str)
                                    {
                                        self.complete_elicitation_by_id(&local_session_id, eid);
                                    }
                                    return;
                                }
                                // A19: Strictly filter ALL session/update & _lody/* notifications by params.sessionId!
                                if !matches_remote_session_id(params, &remote_sid) {
                                    self.mismatched_session_notifications
                                        .fetch_add(1, Ordering::SeqCst);
                                    return;
                                }
                                if method == "session/update" {
                                    let update = params.get("update").unwrap_or(&Value::Null);
                                    let skip_transcript = update
                                        .pointer("/_meta/lody/task/skipTranscript")
                                        .and_then(Value::as_bool)
                                        == Some(true);
                                    let kind = update
                                        .get("sessionUpdate")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    match kind {
                                        "agent_message_chunk" if !skip_transcript => {
                                            if let Some(txt) = extract_update_text(update) {
                                                accumulated.push_str(&txt);
                                                if let Some(ref cb) = on_chunk {
                                                    cb(&txt);
                                                }
                                                if let Some(ref ev_cb) = on_event {
                                                    ev_cb(AcpSessionEvent::MessageChunk {
                                                        text: txt,
                                                    });
                                                }
                                            }
                                        }
                                        "agent_thought_chunk" if !skip_transcript => {
                                            if let Some(txt) = extract_update_text(update)
                                                && !txt.is_empty()
                                                && let Some(ref ev_cb) = on_event
                                            {
                                                ev_cb(AcpSessionEvent::ThoughtChunk { text: txt });
                                            }
                                        }
                                        "plan" | "plan_update" if !skip_transcript => {
                                            let entries = update
                                                .get("entries")
                                                .or_else(|| update.get("plan"))
                                                .and_then(Value::as_array)
                                                .cloned()
                                                .unwrap_or_default();
                                            if let Some(ref ev_cb) = on_event {
                                                ev_cb(AcpSessionEvent::Plan {
                                                    entries,
                                                    raw: update.clone(),
                                                });
                                            }
                                        }
                                        "tool_call" | "tool_call_update" if !skip_transcript => {
                                            if let Some(tc_id) = update
                                                .get("toolCallId")
                                                .or_else(|| update.get("id"))
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                            {
                                                let title = update
                                                    .pointer("/_meta/lody/toolName")
                                                    .or_else(|| update.get("title"))
                                                    .or_else(|| update.get("name"))
                                                    .and_then(Value::as_str)
                                                    .map(str::trim)
                                                    .filter(|s| !s.is_empty())
                                                    .map(String::from);
                                                let tc_kind = update
                                                    .get("kind")
                                                    .and_then(Value::as_str)
                                                    .map(String::from);
                                                let tc_status = update
                                                    .get("status")
                                                    .and_then(Value::as_str)
                                                    .map(String::from);
                                                let raw_input = update
                                                    .get("rawInput")
                                                    .or_else(|| update.get("raw_input"))
                                                    .cloned();
                                                let raw_output = update
                                                    .get("rawOutput")
                                                    .or_else(|| update.get("raw_output"))
                                                    .cloned();
                                                let content = update.get("content").cloned();
                                                let locations = update.get("locations").cloned();
                                                if let Some(ref ev_cb) = on_event {
                                                    ev_cb(AcpSessionEvent::ToolCall {
                                                        remote_session_id: remote_sid.clone(),
                                                        tool_call_id: tc_id.to_string(),
                                                        title,
                                                        kind: tc_kind,
                                                        status: tc_status,
                                                        raw_input,
                                                        raw_output,
                                                        content,
                                                        locations,
                                                        is_update: kind == "tool_call_update",
                                                    });
                                                }
                                            }
                                        }
                                        "available_commands_update" => {
                                            let cmds = normalize_acp_available_commands(update);
                                            pending_commands_update = Some(cmds.clone());
                                            self.update_session_commands(
                                                &local_session_id,
                                                &agent_id,
                                                cmds,
                                            );
                                        }
                                        "config_option_update" => {
                                            if let Some(cs) = normalize_acp_config_state(update) {
                                                pending_config_update = Some(cs.clone());
                                                self.update_session_config_state(
                                                    &local_session_id,
                                                    &agent_id,
                                                    &workdir,
                                                    cs,
                                                );
                                            }
                                        }
                                        "current_mode_update" => {
                                            if let Some(mid) = update
                                                .get("currentModeId")
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                            {
                                                self.apply_current_mode_update(
                                                    &local_session_id,
                                                    &agent_id,
                                                    &workdir,
                                                    mid,
                                                );
                                                pending_config_update =
                                                    Some(self.get_session_config_state(
                                                        &local_session_id,
                                                    ));
                                            }
                                        }
                                        _ => {}
                                    }
                                    if update.get("_meta").is_some() || kind == "usage_update" {
                                        ext_notifications
                                            .push((method.to_string(), params.clone()));
                                    }
                                } else if method.starts_with("_lody/") {
                                    ext_notifications.push((method.to_string(), params.clone()));
                                }
                            },
                        )
                        .await
                    }
                    Err(io_err) => Err(AcpRpcError::Io(io_err)),
                };

                if let Some(cmds) = pending_commands_update {
                    sess.commands = cmds;
                }
                if let Some(cs) = pending_config_update {
                    sess.config_state = Some(cs);
                }

                match &rpc_res {
                    Err(AcpRpcError::Cancelled) | Err(AcpRpcError::Timeout(_)) => {
                        self.cancel_elicitations_for_session(&local_session_id);
                        let cancel_msg = json!({
                            "jsonrpc": "2.0",
                            "method": "session/cancel",
                            "params": { "sessionId": remote_sid }
                        });
                        let _ = send_acp_line(&mut sess.stdin, &cancel_msg).await;
                        if matches!(rpc_res, Err(AcpRpcError::Timeout(_)))
                            || self.is_session_deleted(&local_session_id)
                        {
                            sess.shutdown_child().await;
                            evict_dead = true;
                        } else {
                            // Agents may flush session state before acknowledging cancellation.
                            // Bound the drain, but keep the same child when its response arrives.
                            let grace = Duration::from_secs(3);
                            let drain_res = tokio::time::timeout(grace, async {
                                let LiveAcpSession { stdin, reader, .. } = &mut *sess;
                                exchange_acp_rpc(
                                    stdin,
                                    reader,
                                    rpc_id,
                                    grace,
                                    Some(&self.shutdown_token),
                                    &local_session_id,
                                    &remote_sid,
                                    &agent_id,
                                    &agent_name,
                                    None,
                                    None,
                                    Duration::from_millis(100),
                                    Some(&self.mismatched_session_notifications),
                                    |_, _| {},
                                )
                                .await
                            })
                            .await;
                            if !matches!(drain_res, Ok(Ok(_))) {
                                sess.shutdown_child().await;
                                evict_dead = true;
                            }
                        }
                    }
                    Err(AcpRpcError::Eof) | Err(AcpRpcError::Io(_)) => {
                        self.cancel_elicitations_for_session(&local_session_id);
                        let _ = tokio::time::timeout(Duration::from_millis(150), sess.child.wait())
                            .await;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        evict_dead = true;
                    }
                    Ok(_) | Err(AcpRpcError::JsonRpc { .. }) => {
                        // Yield briefly so any stderr bytes flushed right before prompt response are captured.
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                }

                let stderr_summary = sess.stderr_summary();
                classify_prompt_outcome(
                    rpc_res,
                    accumulated,
                    on_chunk.as_ref(),
                    on_event.as_ref(),
                    stderr_summary,
                    remote_sid,
                    resumed,
                    resume_notice,
                )
            }
        };

        if evict_dead {
            self.evict_live_session_sync(&local_session_id, &agent_id);
        }

        if !self.is_session_deleted(&local_session_id) {
            if !ext_notifications.is_empty() {
                self.apply_extension_notifications(
                    &local_session_id,
                    &agent_id,
                    &ext_notifications,
                );
            }

            let turn_payload = json!({
                "promptSent": prompt_sent,
                "text": outcome.text,
                "status": outcome.status.as_str(),
                "stopReason": outcome.stop_reason,
                "error": outcome.error,
                "stderrSummary": outcome.stderr_summary,
                "remoteSessionId": outcome.remote_session_id,
                "resumed": outcome.resumed,
                "resumeNotice": outcome.resume_notice,
            });
            let _ = self.record_turn(
                &local_session_id,
                &req.prompt,
                outcome.status.as_str(),
                &turn_payload,
            );
            let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let _ = conn.execute(
                    "UPDATE acp_sessions SET status = 'idle', updated_at = ?1 WHERE id = ?2",
                    params![now_ms(), local_session_id],
                );
                Ok(())
            });
        }

        Ok(outcome)
    }

    /// Backward-compatible single-turn ACP prompt entry point.
    /// Delegates to `run_acp_session_prompt` with an ephemeral local session ID and converts
    /// non-completed outcomes (`refusal`, `cancelled`, `error`) into `Err(...)` so refusals are
    /// never silently returned as empty success.
    pub async fn run_acp_prompt(
        &self,
        agent_id: &str,
        workdir: &str,
        prompt: &str,
    ) -> Result<String, String> {
        let ephemeral_sid = format!("acp-ephemeral-{}", uuid::Uuid::new_v4());
        let outcome = self
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                &ephemeral_sid,
                agent_id,
                workdir,
                prompt,
            ))
            .await;
        self.close_session_runtime(&ephemeral_sid).await;
        match outcome {
            Ok(res) if res.is_success() => Ok(res.text),
            Ok(res) => Err(res.error.unwrap_or_else(|| {
                format!(
                    "ACP prompt ended with status `{}` (stopReason: `{}`)",
                    res.status.as_str(),
                    res.stop_reason
                )
            })),
            Err(err) => Err(err),
        }
    }

    fn sync_extension_connection_state(
        &self,
        session_id: &str,
        agent_id: &str,
        connection_id: &str,
        remote_session_id: &str,
        capabilities: &AcpNegotiatedCapabilities,
        resume_notice: Option<&str>,
    ) {
        let rev = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = g.entry(session_id.to_string()).or_insert_with(|| {
                json!({
                    "version": 1,
                    "revision": 0,
                    "connectionId": connection_id,
                    "remoteSessionId": remote_session_id,
                    "connected": true,
                    "capabilities": {},
                    "tasks": {},
                    "remoteTasks": [],
                    "runs": {},
                    "steers": {},
                })
            });
            entry["connectionId"] = json!(connection_id);
            entry["remoteSessionId"] = json!(remote_session_id);
            entry["connected"] = json!(true);
            entry["capabilities"] = capabilities.extensions.clone();
            if let Some(msg) = resume_notice {
                entry["notice"] = json!({
                    "level": "warning",
                    "message": msg,
                    "source": "session_resume",
                });
            }
            let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
            entry["revision"] = json!(next_rev);
            next_rev
        };
        self.emit(
            "acp.extensions.changed",
            json!({
                "conversationId": session_id,
                "agentId": agent_id,
                "revision": rev,
            }),
        );
    }

    fn apply_extension_notifications(
        &self,
        session_id: &str,
        agent_id: &str,
        notifications: &[(String, Value)],
    ) {
        self.bump_extension_revision(session_id, agent_id, |st| {
            for (method, params) in notifications {
                match method.as_str() {
                    "_lody/rate_limits/update" => {
                        if let Some(arr) = params.get("rateLimits").and_then(Value::as_array) {
                            st["rateLimits"] = json!({
                                "rateLimits": arr,
                                "buckets": arr,
                                "fetchedAtEpochSeconds": params.get("fetchedAtEpochSeconds").cloned().unwrap_or_else(|| json!(now_ms() / 1000)),
                                "updatedAt": now_ms(),
                                "stale": false,
                            });
                            st["rateLimitsStale"] = json!(false);
                            st["rateLimitsError"] = Value::Null;
                        }
                    }
                    "session/update" => {
                        let update = params.get("update").unwrap_or(&Value::Null);
                        if let Some(lody) = update.pointer("/_meta/lody").and_then(Value::as_object) {
                            if let Some(goal_val) = lody.get("goal") {
                                st["goal"] = goal_val.clone();
                            }
                            if let Some(task_val) = lody.get("task")
                                && let Some(tid) = task_val.get("taskId").and_then(Value::as_str) {
                                    if !st.get("tasks").is_some_and(Value::is_object) {
                                        st["tasks"] = json!({});
                                    }
                                    st["tasks"][tid] = task_val.clone();
                                }
                            if let Some(notice_val) = lody.get("notice") {
                                st["notice"] = notice_val.clone();
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    fn inspect_extension_state(&self, session_id: &str, agent_id: &str) -> Value {
        if let Ok(g) = self.extension_states.lock()
            && let Some(existing) = g.get(session_id)
        {
            return existing.clone();
        }
        // Read-only fallback view from SQLite binding without fabricating rows or fake remote IDs.
        if let Ok(Some(binding)) = self.load_persisted_binding(session_id) {
            let caps = binding
                .config_json
                .pointer("/capabilities/extensions")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            return json!({
                "version": 1,
                "revision": 1,
                "connectionId": format!("disconnected-{}", binding.agent_id),
                "remoteSessionId": binding.remote_session_id,
                "connected": false,
                "capabilities": caps,
                "tasksStale": true,
                "tasks": {},
                "remoteTasks": [],
                "runs": {},
                "steers": {},
            });
        }
        json!({
            "version": 1,
            "revision": 1,
            "connectionId": format!("unbound-{agent_id}"),
            "remoteSessionId": "",
            "connected": false,
            "capabilities": {},
            "tasks": {},
            "remoteTasks": [],
            "runs": {},
            "steers": {},
        })
    }

    fn bump_extension_revision(
        &self,
        session_id: &str,
        agent_id: &str,
        f: impl FnOnce(&mut Value),
    ) {
        let rev = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = g.entry(session_id.to_string()).or_insert_with(|| {
                json!({
                    "version": 1,
                    "revision": 0,
                    "connectionId": format!("conn-{agent_id}"),
                    "remoteSessionId": "",
                    "connected": false,
                    "capabilities": {},
                    "tasks": {},
                    "remoteTasks": [],
                    "runs": {},
                    "steers": {},
                })
            });
            f(entry);
            let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
            entry["revision"] = json!(next_rev);
            next_rev
        };
        self.emit(
            "acp.extensions.changed",
            json!({
                "conversationId": session_id,
                "agentId": agent_id,
                "revision": rev,
            }),
        );
    }

    async fn read_remote_history(&self, session_id: &str) -> Result<Value, String> {
        let sess_arc = self.ensure_live_session_for_bound(session_id).await?;
        let mut evict_dead = false;
        let agent_id_owned: String;
        let remote_sid_owned: String;

        let read_result: Result<Vec<Value>, String> = {
            let mut sess = sess_arc.lock().await;
            agent_id_owned = sess.agent_id.clone();
            remote_sid_owned = sess.remote_session_id.clone();

            let Some(history_method) = sess.capabilities.history_method.clone() else {
                return Err(format!(
                    "ACP agent `{}` does not support history reading",
                    sess.agent_id
                ));
            };

            let mut all_entries: Vec<Value> = Vec::new();
            let mut cursor: Option<String> = None;
            let mut seen_cursors: HashSet<String> = HashSet::new();
            let mut page_index: usize = 0;

            let loop_res: Result<(), String> = loop {
                if page_index >= MAX_HISTORY_PAGES {
                    break Err("ACP history pagination exceeded page limit".into());
                }
                let rpc_id = sess.next_id();
                let mut params_obj = json!({
                    "sessionId": remote_sid_owned,
                });
                if let Some(ref cur) = cursor {
                    params_obj["cursor"] = json!(cur);
                }
                let rpc_req = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": history_method,
                    "params": params_obj,
                });

                if let Err(err) = send_acp_line(&mut sess.stdin, &rpc_req).await {
                    evict_dead = true;
                    break Err(format!("ACP history request send failed: {err}"));
                }

                let mut replay_updates: Vec<Value> = Vec::new();
                let rpc_res = {
                    let LiveAcpSession {
                        stdin,
                        reader,
                        agent_name,
                        ..
                    } = &mut *sess;
                    exchange_acp_rpc(
                        stdin,
                        reader,
                        rpc_id,
                        DEFAULT_EXTENSION_TIMEOUT,
                        None,
                        session_id,
                        &remote_sid_owned,
                        &agent_id_owned,
                        agent_name,
                        None,
                        None,
                        DEFAULT_PERMISSION_TIMEOUT,
                        Some(&self.mismatched_session_notifications),
                        |method, params| {
                            if method == "session/update"
                                && matches_remote_session_id(params, &remote_sid_owned)
                            {
                                replay_updates.push(params.clone());
                            }
                        },
                    )
                    .await
                };

                let res_val = match rpc_res {
                    Ok(v) => v,
                    Err(rpc_err) => {
                        if matches!(
                            rpc_err,
                            AcpRpcError::Eof | AcpRpcError::Io(_) | AcpRpcError::Timeout(_)
                        ) {
                            evict_dead = true;
                        }
                        break Err(format!(
                            "ACP history read failed on page {}: {}",
                            page_index + 1,
                            rpc_err.message()
                        ));
                    }
                };

                let truncated = res_val
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || res_val
                        .get("incomplete")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                let explicit_complete = res_val.get("complete").and_then(Value::as_bool);
                let next_cursor = res_val
                    .get("nextCursor")
                    .or_else(|| res_val.get("next_cursor"))
                    .or_else(|| res_val.get("cursor"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let has_more = res_val
                    .get("hasMore")
                    .or_else(|| res_val.get("has_more"))
                    .and_then(Value::as_bool);

                if truncated || (explicit_complete == Some(false) && next_cursor.is_none()) {
                    break Err("ACP history page was truncated or incomplete".into());
                }
                if has_more == Some(true) && next_cursor.is_none() {
                    break Err(
                        "ACP history response indicated hasMore=true without a nextCursor".into(),
                    );
                }

                let page_entries = if let Some(entries) = res_val
                    .get("entries")
                    .or_else(|| res_val.get("messages"))
                    .or_else(|| res_val.get("items"))
                {
                    let Some(arr) = entries.as_array() else {
                        break Err("ACP history page entries must be an array".into());
                    };
                    normalize_history_entries(arr, all_entries.len())?
                } else if !replay_updates.is_empty() {
                    build_history_entries_from_replay(&replay_updates, all_entries.len())
                } else {
                    break Err("ACP history response had invalid payload format".into());
                };

                if all_entries.len() + page_entries.len() > MAX_HISTORY_ENTRIES {
                    break Err("ACP history exceeds maximum supported entry count".into());
                }
                all_entries.extend(page_entries);
                page_index += 1;

                if let Some(nc) = next_cursor {
                    if !seen_cursors.insert(nc.clone()) {
                        break Err("ACP history pagination cursor cycle detected".into());
                    }
                    cursor = Some(nc);
                } else {
                    break Ok(());
                }
            };

            loop_res.map(|()| all_entries)
        };

        if evict_dead {
            self.evict_live_session_sync(session_id, &agent_id_owned);
        }

        match read_result {
            Ok(entries) => {
                let digest = compute_sha256_hex(&json!(entries).to_string());
                let read_at = now_ms();
                let snapshot = json!({
                    "digest": digest,
                    "verifiedComplete": true,
                    "readAt": read_at,
                    "remoteSessionId": remote_sid_owned,
                    "entries": entries,
                });
                self.bump_extension_revision(session_id, &agent_id_owned, |st| {
                    st["history"] = snapshot.clone();
                });
                Ok(snapshot)
            }
            Err(err) => {
                self.bump_extension_revision(session_id, &agent_id_owned, |st| {
                    st["history"] = json!({
                        "digest": "",
                        "verifiedComplete": false,
                        "readAt": now_ms(),
                        "remoteSessionId": remote_sid_owned,
                        "entries": [],
                        "error": err,
                    });
                });
                Err(err)
            }
        }
    }

    async fn import_remote_history(&self, session_id: &str) -> Result<Value, String> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Err("ACP history import requires a non-empty sessionId".into());
        }
        // Strictly require a real persisted binding — NEVER invent agent_id="acp" or remote_session_id=sid!
        let binding = self
            .load_persisted_binding(sid)?
            .ok_or_else(|| format!("ACP session `{sid}` has no valid remote session binding"))?;

        // Use a verified-complete staged snapshot for this exact remote_session_id, or fetch fresh.
        let staged = self
            .extension_states
            .lock()
            .ok()
            .and_then(|g| g.get(sid).and_then(|st| st.get("history")).cloned())
            .filter(|h| {
                h.get("verifiedComplete").and_then(Value::as_bool) == Some(true)
                    && h.get("remoteSessionId").and_then(Value::as_str)
                        == Some(binding.remote_session_id.as_str())
                    && h.get("entries").and_then(Value::as_array).is_some()
            });

        let snapshot = match staged {
            Some(s) => s,
            None => self.read_remote_history(sid).await?,
        };

        if snapshot.get("verifiedComplete").and_then(Value::as_bool) != Some(true) {
            return Err("ACP history is not verified complete; refusing to import".into());
        }
        let entries = snapshot
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| "ACP history snapshot missing entries".to_string())?;
        let digest = snapshot
            .get("digest")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let now = now_ms();
        let (imported_count, skipped_count) = with_main_db(
            &self.storage,
            &self.main_db_handle,
            |conn| {
                conn.execute_batch("SAVEPOINT acp_history_import")
                    .map_err(|e| format!("Failed starting history import transaction: {e}"))?;

                let tx_res: Result<(usize, usize), String> = (|| {
                    // Collect already-imported fingerprints for this session to guarantee dedup.
                    let mut existing_fps: HashSet<String> = HashSet::new();
                    {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id, metadata FROM deepchat_messages WHERE session_id = ?1",
                            )
                            .map_err(|e| e.to_string())?;
                        let rows = stmt
                            .query_map(params![sid], |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                            })
                            .map_err(|e| e.to_string())?;
                        for row in rows.flatten() {
                            if let Ok(meta) = serde_json::from_str::<Value>(&row.1)
                                && let Some(fp) =
                                    meta.get("acpImportFingerprint").and_then(Value::as_str)
                            {
                                existing_fps.insert(fp.to_string());
                            }
                        }
                    }

                    let mut next_seq: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MAX(order_seq), 0) + 1 FROM deepchat_messages WHERE session_id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .unwrap_or(1);

                    let mut imported = 0usize;
                    let mut skipped = 0usize;

                    for (idx, entry) in entries.iter().enumerate() {
                        let role = entry
                            .get("role")
                            .and_then(Value::as_str)
                            .map(|r| if r == "user" { "user" } else { "assistant" })
                            .unwrap_or("assistant");
                        let text = entry.get("text").and_then(Value::as_str).unwrap_or("");
                        let entry_id = entry.get("id").and_then(Value::as_str).unwrap_or("");
                        let turn_id = entry.get("turnId").and_then(Value::as_str).unwrap_or("");
                        let blocks_val = entry
                            .get("blocks")
                            .filter(|v| v.is_array())
                            .cloned()
                            .unwrap_or_else(|| json!([]));

                        let fp = compute_sha256_hex(&format!(
                            "{sid}|{}|{idx}|{role}|{entry_id}|{turn_id}|{text}|{}",
                            binding.remote_session_id, blocks_val
                        ));
                        if existing_fps.contains(&fp) {
                            skipped += 1;
                            continue;
                        }

                        let msg_id = format!("acph-{}", &fp[..32]);
                        let content_json = if role == "user" {
                            json!({
                                "text": text,
                                "files": [],
                                "links": [],
                                "search": false,
                                "think": false,
                            })
                            .to_string()
                        } else {
                            let arr = blocks_val
                                .as_array()
                                .filter(|a| !a.is_empty())
                                .cloned()
                                .unwrap_or_else(|| {
                                    vec![json!({
                                        "id": format!("{msg_id}-c-0"),
                                        "type": "content",
                                        "content": text,
                                        "status": "success",
                                        "timestamp": now,
                                    })]
                                });
                            Value::Array(arr).to_string()
                        };

                        let mut meta = json!({
                            "providerId": "acp",
                            "modelId": binding.agent_id,
                            "acpImported": true,
                            "acpRemoteSessionId": binding.remote_session_id,
                            "acpHistoryDigest": digest,
                            "acpImportFingerprint": fp,
                            "acpHistoryIndex": idx,
                        });
                        if !turn_id.is_empty() {
                            meta["acpTurnId"] = json!(turn_id);
                        }

                        let inserted = conn
                            .execute(
                                "INSERT OR IGNORE INTO deepchat_messages
                                 (id, session_id, order_seq, role, content, status, is_context_edge, metadata, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, 'sent', 0, ?6, ?7, ?7)",
                                params![
                                    msg_id,
                                    sid,
                                    next_seq,
                                    role,
                                    content_json,
                                    meta.to_string(),
                                    now,
                                ],
                            )
                            .map_err(|e| e.to_string())?;

                        if inserted > 0 {
                            if role == "assistant"
                                && let Ok(Value::Array(blocks)) =
                                    serde_json::from_str::<Value>(&content_json)
                            {
                                for (bidx, blk) in blocks.iter().enumerate() {
                                    let btype = blk
                                        .get("type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("content");
                                    let bstatus = blk
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("success");
                                    let btext = blk.get("content").and_then(Value::as_str);
                                    conn.execute(
                                            "INSERT OR REPLACE INTO deepchat_assistant_blocks
                                             (message_id, block_index, block_type, status, text_content, updated_at)
                                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                                            params![
                                                msg_id,
                                                bidx as i64,
                                                btype,
                                                bstatus,
                                                btext,
                                                now,
                                            ],
                                        )
                                        .map_err(|e| e.to_string())?;
                                }
                            }
                            next_seq += 1;
                            imported += 1;
                            existing_fps.insert(fp);
                        } else {
                            skipped += 1;
                        }
                    }

                    // Update existing bound `acp_sessions` metadata (never inserts a bogus row).
                    let existing_cfg: Option<String> = conn
                        .query_row(
                            "SELECT config_json FROM acp_sessions WHERE id = ?1",
                            params![sid],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    if let Some(raw_cfg) = existing_cfg {
                        let mut cfg = serde_json::from_str::<Value>(&raw_cfg)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        cfg["lastImportedHistoryDigest"] = json!(digest);
                        cfg["lastImportedAt"] = json!(now);
                        conn.execute(
                            "UPDATE acp_sessions SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
                            params![cfg.to_string(), now, sid],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    Ok((imported, skipped))
                })();

                match tx_res {
                    Ok(counts) => {
                        conn.execute_batch("RELEASE SAVEPOINT acp_history_import")
                            .map_err(|e| format!("Failed committing history import: {e}"))?;
                        Ok(counts)
                    }
                    Err(err) => {
                        let _ = conn.execute_batch(
                            "ROLLBACK TO SAVEPOINT acp_history_import; RELEASE SAVEPOINT acp_history_import;",
                        );
                        Err(err)
                    }
                }
            },
        )?;

        self.bump_extension_revision(sid, &binding.agent_id, |_| {});
        Ok(json!({
            "imported": true,
            "verifiedComplete": true,
            "importedCount": imported_count,
            "skippedCount": skipped_count,
            "totalEntries": entries.len(),
            "digest": digest,
        }))
    }

    async fn dispatch_bound_extension_rpc(
        &self,
        session_id: &str,
        select_method: impl FnOnce(&AcpNegotiatedCapabilities, &str) -> Result<String, String>,
        build_params: impl FnOnce(&str, &str) -> Value,
    ) -> Result<(String, Value), String> {
        let sess_arc = self.ensure_live_session_for_bound(session_id).await?;
        let mut evict_dead = false;
        let agent_id_owned: String;
        let res = {
            let mut sess = sess_arc.lock().await;
            agent_id_owned = sess.agent_id.clone();
            let remote_sid = sess.remote_session_id.clone();
            let method = select_method(&sess.capabilities, &agent_id_owned)?;
            let params = build_params(&remote_sid, &method);
            let rpc_id = sess.next_id();
            let req = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": method,
                "params": params,
            });
            if let Err(err) = send_acp_line(&mut sess.stdin, &req).await {
                evict_dead = true;
                Err(format!(
                    "ACP extension request `{method}` send failed: {err}"
                ))
            } else {
                let LiveAcpSession {
                    stdin,
                    reader,
                    agent_name,
                    ..
                } = &mut *sess;
                match exchange_acp_rpc(
                    stdin,
                    reader,
                    rpc_id,
                    DEFAULT_EXTENSION_TIMEOUT,
                    None,
                    session_id,
                    &remote_sid,
                    &agent_id_owned,
                    agent_name,
                    None,
                    None,
                    DEFAULT_PERMISSION_TIMEOUT,
                    Some(&self.mismatched_session_notifications),
                    |_, _| {},
                )
                .await
                {
                    Ok(v) => Ok(v),
                    Err(rpc_err) => {
                        if matches!(
                            rpc_err,
                            AcpRpcError::Eof | AcpRpcError::Io(_) | AcpRpcError::Timeout(_)
                        ) {
                            evict_dead = true;
                        }
                        Err(rpc_err.message())
                    }
                }
            }
        };
        if evict_dead {
            self.evict_live_session_sync(session_id, &agent_id_owned);
        }
        res.map(|v| (agent_id_owned, v))
    }

    fn build_acp_state(&self) -> (bool, Vec<Value>) {
        let enabled = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "acp.enabled")
                .as_ref()
                .and_then(Value::as_bool)
                .unwrap_or(false))
        })
        .unwrap_or(false);
        let mut agents = Vec::new();
        for a in self.list_hydrated_registry_agents() {
            if a.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                agents.push(json!({
                    "id": a["id"],
                    "name": a["name"],
                    "description": a.get("description").and_then(Value::as_str).unwrap_or(""),
                    "icon": a.get("icon").and_then(Value::as_str).unwrap_or(""),
                }));
            }
        }
        for m in self.load_manual_agents() {
            if m.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                agents.push(json!({
                    "id": m["id"],
                    "name": m["name"],
                    "description": m.get("description").and_then(Value::as_str).unwrap_or(""),
                    "icon": m.get("icon").and_then(Value::as_str).unwrap_or(""),
                    "command": m.get("command").and_then(Value::as_str).unwrap_or(""),
                    "args": m.get("args").cloned().unwrap_or_else(|| json!([])),
                }));
            }
        }
        (enabled, agents)
    }

    fn emit_agents_changed(&self) {
        let (enabled, agents) = self.build_acp_state();
        let agent_ids: Vec<String> = agents
            .iter()
            .filter_map(|a| a.get("id").and_then(Value::as_str).map(String::from))
            .collect();
        self.emit(
            "config.agents.changed",
            json!({
                "enabled": enabled,
                "agents": agents,
                "agentIds": agent_ids,
                "version": now_ms().max(0),
            }),
        );
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === acpAuth.* (5 routes — A16 real handshake & protocol/terminal auth) ===
            "acpAuth.inspect" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if agent_id.is_empty() {
                    return Some(Err("acpAuth.inspect requires agentId".into()));
                }
                let requested_wd = input
                    .get("workdir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let workdir = if !requested_wd.is_empty() {
                    if !Path::new(requested_wd).is_dir() {
                        return Some(Err(format!(
                            "ACP workdir does not exist or is not a directory: {requested_wd}"
                        )));
                    }
                    requested_wd.to_string()
                } else {
                    self.storage.user_data_dir.display().to_string()
                };
                Some(self.handle_acp_auth_inspect(&agent_id, &workdir).await)
            }
            "acpAuth.start" => {
                let cid = input
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let method_id = input
                    .get("methodId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                Some(self.handle_acp_auth_start(&cid, &method_id).await)
            }
            "acpAuth.input" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let data = input.get("data").and_then(Value::as_str).unwrap_or("");
                if let Ok(g) = self.active_auth_procs.lock()
                    && let Some(tx) = g.get(run_id).and_then(|p| p.stdin_tx.as_ref())
                {
                    let _ = tx.send(data.to_string());
                }
                Some(Ok(json!({ "sent": true })))
            }
            "acpAuth.cancel" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let mut cancelled = false;
                if let Ok(mut g) = self.auth_runs.lock()
                    && let Some(run) = g.get_mut(run_id).filter(|r| r.state == "running")
                {
                    if let Ok(mut procs) = self.active_auth_procs.lock()
                        && let Some(proc) = procs.remove(run_id)
                    {
                        proc.cancel.cancel();
                    }
                    let ver = self.next_auth_version();
                    run.state = "cancelled".into();
                    run.version = ver;
                    cancelled = true;
                    self.emit(
                        "acpAuth.stateChanged",
                        json!({
                            "challengeId": run.challenge_id,
                            "runId": run.run_id,
                            "state": "cancelled",
                            "version": ver,
                        }),
                    );
                }
                Some(Ok(json!({ "cancelled": cancelled })))
            }
            "acpAuth.status" => {
                let cid = input
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let found = self.auth_runs.lock().ok().and_then(|g| {
                    g.values().find(|r| r.challenge_id == cid).map(|r| {
                        let _ = (&r.agent_id, r.reconnect_attempts);
                        let mut out = json!({
                            "challengeId": r.challenge_id,
                            "runId": r.run_id,
                            "state": r.state,
                            "version": r.version,
                        });
                        if let Some(ref e) = r.error {
                            out["error"] = json!(e);
                        }
                        out
                    })
                });
                Some(Ok(found.unwrap_or_else(|| {
                    json!({
                        "challengeId": cid,
                        "state": "required",
                        "version": self.next_auth_version(),
                    })
                })))
            }

            // === acp.* extension routes (9 routes — exact Zod contracts) ===
            "acp.elicitation.list" => {
                let now = now_ms();
                let requests: Vec<Value> = self
                    .elicitations
                    .lock()
                    .ok()
                    .map(|g| {
                        g.values()
                            .filter(|e| {
                                e.view
                                    .get("expiresAt")
                                    .and_then(Value::as_i64)
                                    .is_none_or(|exp| exp > now)
                            })
                            .map(|e| e.view.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let ver = self.elicitation_version.load(Ordering::SeqCst);
                Some(Ok(json!({ "requests": requests, "version": ver })))
            }
            "acp.elicitation.respond" => {
                let req_id = input
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let action = input
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !matches!(action, "accept" | "decline" | "cancel") {
                    return Some(Err(format!(
                        "Invalid ACP elicitation action `{action}`; expected accept, decline, or cancel"
                    )));
                }
                let content = input.get("content").cloned();
                let resolved = {
                    let mut g = self.elicitations.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(existing) = g.get(req_id) else {
                        return Some(Ok(json!({ "resolved": false })));
                    };
                    if action == "accept"
                        && let Some(ref schema) = existing.requested_schema
                        && let Err(validation_err) =
                            validate_elicitation_accept_content(schema, content.as_ref())
                    {
                        return Some(Err(validation_err));
                    }
                    if let Some(mut entry) = g.remove(req_id) {
                        let response_payload = if action == "accept" {
                            let mut obj = json!({ "action": "accept" });
                            if let Some(c) = content.filter(Value::is_object) {
                                obj["content"] = c;
                            } else {
                                obj["content"] = json!({});
                            }
                            obj
                        } else {
                            json!({ "action": action })
                        };
                        if let Some(tx) = entry.tx.take() {
                            let _ = tx.send(response_payload);
                        }
                        true
                    } else {
                        false
                    }
                };
                if resolved {
                    let ver = self.elicitation_version.fetch_add(1, Ordering::SeqCst) + 1;
                    self.emit("acp.elicitation.changed", json!({ "version": ver }));
                }
                Some(Ok(json!({ "resolved": resolved })))
            }
            "acp.extensions.inspect" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let aid = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp");
                let state = self.inspect_extension_state(sid, aid);
                Some(Ok(json!({ "state": state })))
            }
            "acp.rateLimits.refresh" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let account_id = input
                    .get("accountId")
                    .and_then(Value::as_str)
                    .map(String::from);
                let model_id = input
                    .get("modelId")
                    .and_then(Value::as_str)
                    .map(String::from);
                let rpc_res = self
                    .dispatch_bound_extension_rpc(
                        sid,
                        |caps, aid| {
                            caps.rate_limits_method.clone().ok_or_else(|| {
                                format!("ACP agent `{aid}` does not support rate limit queries")
                            })
                        },
                        |remote_sid, _method| {
                            let mut p = json!({ "sessionId": remote_sid });
                            if let Some(ref acc) = account_id {
                                p["accountId"] = json!(acc);
                            }
                            if let Some(ref mid) = model_id {
                                p["modelId"] = json!(mid);
                            }
                            p
                        },
                    )
                    .await;
                match rpc_res {
                    Ok((agent_id, res)) => {
                        let Some(arr) = res
                            .get("rateLimits")
                            .or_else(|| res.get("buckets"))
                            .and_then(Value::as_array)
                            .cloned()
                        else {
                            let err =
                                "ACP rateLimits response missing rateLimits array".to_string();
                            self.mark_rate_limits_stale(sid, &agent_id, &err);
                            return Some(Err(err));
                        };
                        let fetched_at = res
                            .get("fetchedAtEpochSeconds")
                            .and_then(Value::as_u64)
                            .unwrap_or_else(|| (now_ms() / 1000).max(0) as u64);
                        self.bump_extension_revision(sid, &agent_id, |st| {
                            st["rateLimits"] = json!({
                                "rateLimits": arr,
                                "buckets": arr,
                                "fetchedAtEpochSeconds": fetched_at,
                                "updatedAt": now_ms(),
                                "stale": false,
                            });
                            st["rateLimitsStale"] = json!(false);
                            st["rateLimitsError"] = Value::Null;
                        });
                        Some(Ok(json!({ "refreshed": true, "rateLimits": arr })))
                    }
                    Err(err) => {
                        let aid = self
                            .load_persisted_binding(sid)
                            .ok()
                            .flatten()
                            .map(|b| b.agent_id)
                            .unwrap_or_else(|| "acp".into());
                        self.mark_rate_limits_stale(sid, &aid, &err);
                        Some(Err(err))
                    }
                }
            }
            "acp.tasks.list" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let rpc_res = self
                    .dispatch_bound_extension_rpc(
                        sid,
                        |caps, aid| {
                            caps.tasks_list_method.clone().ok_or_else(|| {
                                format!("ACP agent `{aid}` does not support remote task listing")
                            })
                        },
                        |remote_sid, _method| json!({ "sessionId": remote_sid }),
                    )
                    .await;
                match rpc_res {
                    Ok((agent_id, res)) => {
                        let Some(tasks) = res.get("tasks").and_then(Value::as_array).cloned()
                        else {
                            let err = "ACP tasks list response missing tasks array".to_string();
                            self.mark_tasks_stale(sid, &agent_id, &err);
                            return Some(Err(err));
                        };
                        let fresh_ids: Vec<String> = tasks
                            .iter()
                            .filter_map(|t| {
                                t.get("taskId")
                                    .or_else(|| t.get("id"))
                                    .and_then(Value::as_str)
                                    .map(String::from)
                            })
                            .collect();
                        self.bump_extension_revision(sid, &agent_id, |st| {
                            st["remoteTasks"] = json!(tasks);
                            st["freshTaskIds"] = json!(fresh_ids);
                            st["tasksStale"] = json!(false);
                            st["tasksError"] = Value::Null;
                        });
                        Some(Ok(json!({ "refreshed": true, "tasks": tasks })))
                    }
                    Err(err) => {
                        let aid = self
                            .load_persisted_binding(sid)
                            .ok()
                            .flatten()
                            .map(|b| b.agent_id)
                            .unwrap_or_else(|| "acp".into());
                        self.mark_tasks_stale(sid, &aid, &err);
                        Some(Err(err))
                    }
                }
            }
            "acp.tasks.control" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let task_id = input
                    .get("taskId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let action = input
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let tail = input
                    .get("tail")
                    .and_then(Value::as_u64)
                    .unwrap_or(32_768)
                    .clamp(1, MAX_TASK_OUTPUT_BYTES as u64);

                if task_id.is_empty() {
                    return Some(Err("ACP task control requires a non-empty taskId".into()));
                }
                if !matches!(action.as_str(), "output" | "cancel") {
                    return Some(Err(format!(
                        "Unsupported ACP task control action `{action}`"
                    )));
                }

                let action_for_sel = action.clone();
                let task_id_for_params = task_id.clone();
                let action_for_params = action.clone();
                let rpc_res = self
                    .dispatch_bound_extension_rpc(
                        sid,
                        move |caps, aid| {
                            let method = if action_for_sel == "cancel" {
                                caps.tasks_cancel_method.clone()
                            } else {
                                caps.tasks_output_method.clone()
                            };
                            method.ok_or_else(|| {
                                format!(
                                    "ACP agent `{aid}` does not support task `{action_for_sel}`"
                                )
                            })
                        },
                        move |remote_sid, method| {
                            if method == "_lody/subagents/cancel" {
                                json!({
                                    "sessionId": remote_sid,
                                    "taskId": task_id_for_params,
                                })
                            } else if method == "_lody/subagents/output" {
                                json!({
                                    "sessionId": remote_sid,
                                    "taskId": task_id_for_params,
                                    "tail": tail,
                                })
                            } else {
                                let mut p = json!({
                                    "sessionId": remote_sid,
                                    "taskId": task_id_for_params,
                                    "action": action_for_params,
                                });
                                if action_for_params == "output" {
                                    p["tail"] = json!(tail);
                                }
                                p
                            }
                        },
                    )
                    .await;
                match rpc_res {
                    Ok((agent_id, res)) => {
                        if res.get("found").and_then(Value::as_bool) == Some(false) {
                            return Some(Err(format!("Task not found: {task_id}")));
                        }
                        if action == "cancel" {
                            if res.get("cancelled").and_then(Value::as_bool) == Some(false) {
                                let reason = res
                                    .get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Task not found or cannot be cancelled");
                                return Some(Err(format!(
                                    "Task `{task_id}` cancel rejected: {reason}"
                                )));
                            }
                            let confirmed_status = res
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("cancelled")
                                .to_string();
                            self.bump_extension_revision(sid, &agent_id, |st| {
                                if let Some(tasks) =
                                    st.get_mut("tasks").and_then(Value::as_object_mut)
                                    && let Some(t) = tasks.get_mut(&task_id)
                                {
                                    t["status"] = json!(confirmed_status);
                                }
                                if let Some(rtasks) =
                                    st.get_mut("remoteTasks").and_then(Value::as_array_mut)
                                {
                                    for t in rtasks {
                                        if t.get("taskId")
                                            .or_else(|| t.get("id"))
                                            .and_then(Value::as_str)
                                            == Some(task_id.as_str())
                                        {
                                            t["status"] = json!(confirmed_status);
                                        }
                                    }
                                }
                            });
                        }
                        let raw_out = res.get("output").and_then(Value::as_str).unwrap_or("");
                        let bounded_out =
                            truncate_utf8_suffix(raw_out, MAX_TASK_OUTPUT_BYTES).to_string();
                        Some(Ok(json!({ "output": bounded_out })))
                    }
                    Err(err) => Some(Err(err)),
                }
            }
            "acp.history.read" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.read_remote_history(sid).await.map(|snapshot| {
                    json!({
                        "read": true,
                        "verifiedComplete": snapshot.get("verifiedComplete").and_then(Value::as_bool).unwrap_or(false),
                        "digest": snapshot.get("digest").cloned().unwrap_or_else(|| json!("")),
                        "entries": snapshot.get("entries").cloned().unwrap_or_else(|| json!([])),
                    })
                }))
            }
            "acp.history.import" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(self.import_remote_history(sid).await)
            }
            "acp.goal.control" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let action = input
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let objective = input
                    .get("objective")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);

                if !matches!(action.as_str(), "set" | "resume" | "pause" | "clear") {
                    return Some(Err(format!("Unsupported ACP goal action `{action}`")));
                }
                if action == "set" && objective.is_none() {
                    return Some(Err("ACP goal `set` requires a non-empty objective".into()));
                }

                let action_for_sel = action.clone();
                let action_for_params = action.clone();
                let objective_for_params = objective.clone();
                let rpc_res = self
                    .dispatch_bound_extension_rpc(
                        sid,
                        move |caps, aid| {
                            let Some(method) = caps.goal_method.clone() else {
                                return Err(format!(
                                    "ACP agent `{aid}` does not support goal control"
                                ));
                            };
                            if !caps.goal_actions.is_empty()
                                && !caps.goal_actions.iter().any(|a| a == &action_for_sel)
                            {
                                return Err(format!(
                                    "ACP agent `{aid}` does not support goal action `{action_for_sel}`"
                                ));
                            }
                            Ok(method)
                        },
                        move |remote_sid, _method| {
                            let mut p = json!({
                                "sessionId": remote_sid,
                                "action": action_for_params,
                            });
                            if let Some(ref obj) = objective_for_params {
                                p["objective"] = json!(obj);
                            }
                            p
                        },
                    )
                    .await;
                match rpc_res {
                    Ok((agent_id, res)) => {
                        let confirmed_goal = if action == "clear" {
                            res.get("goal").cloned().unwrap_or(Value::Null)
                        } else if let Some(goal_val) = res.get("goal").filter(|v| v.is_object()) {
                            goal_val.clone()
                        } else if res.is_object() && res.get("status").is_some() {
                            res.clone()
                        } else {
                            return Some(Err(format!(
                                "ACP goal control `{action}` response missing confirmed goal state"
                            )));
                        };
                        self.bump_extension_revision(sid, &agent_id, |st| {
                            st["goal"] = confirmed_goal.clone();
                        });
                        Some(Ok(json!({ "started": true, "goal": confirmed_goal })))
                    }
                    Err(err) => Some(Err(err)),
                }
            }

            // === ACP config.* routes (16 routes — exact Zod contracts) ===
            "config.getAcpState" => {
                let (enabled, agents) = self.build_acp_state();
                Some(Ok(json!({ "enabled": enabled, "agents": agents })))
            }
            "config.setAcpEnabled" => {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "acp.enabled", &json!(enabled), false)
                });
                match res {
                    Ok(()) => {
                        self.emit_agents_changed();
                        Some(Ok(json!({ "enabled": enabled })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "config.listAcpRegistryAgents" => Some(Ok(
                json!({ "agents": self.list_hydrated_registry_agents() }),
            )),
            "config.refreshAcpRegistry" => {
                let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
                let cache_path = self.registry_cache_path();
                let should_fetch = force || !cache_path.is_file();
                if should_fetch {
                    let client = match self.http_client(15) {
                        Ok(client) => client,
                        Err(error) => return Some(Err(error)),
                    };
                    if let Ok(resp) = client.get(ACP_REGISTRY_URL).send().await
                        && resp.status().is_success()
                        && let Ok(text) = resp.text().await
                        && let Ok(v) = serde_json::from_str::<Value>(&text)
                        && v.get("agents")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty())
                    {
                        if let Some(parent) = cache_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&cache_path, text);
                    }
                }
                Some(Ok(
                    json!({ "agents": self.list_hydrated_registry_agents() }),
                ))
            }
            "config.setAcpAgentEnabled" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut manual = self.load_manual_agents();
                let mut found_manual = false;
                for m in &mut manual {
                    if m.get("id").and_then(Value::as_str) == Some(agent_id) {
                        m["enabled"] = json!(enabled);
                        found_manual = true;
                    }
                }
                let res = if found_manual {
                    self.save_manual_agents(&manual)
                } else {
                    let mut states = self.load_registry_states();
                    let entry = states
                        .entry(agent_id.to_string())
                        .or_insert_with(|| json!({}));
                    entry["enabled"] = json!(enabled);
                    self.save_registry_states(&states)
                };
                if res.is_ok() {
                    self.emit_agents_changed();
                }
                Some(res.map(|_| json!({ "ok": true })))
            }
            "config.setAcpAgentEnvOverride" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let env_val = input.get("env").cloned().unwrap_or_else(|| json!({}));
                let mut manual = self.load_manual_agents();
                let mut found_manual = false;
                for m in &mut manual {
                    if m.get("id").and_then(Value::as_str) == Some(agent_id) {
                        m["env"] = env_val.clone();
                        found_manual = true;
                    }
                }
                let res = if found_manual {
                    self.save_manual_agents(&manual)
                } else {
                    let mut states = self.load_registry_states();
                    let entry = states
                        .entry(agent_id.to_string())
                        .or_insert_with(|| json!({}));
                    entry["envOverride"] = env_val;
                    self.save_registry_states(&states)
                };
                Some(res.map(|_| json!({ "ok": true })))
            }
            "config.ensureAcpAgentInstalled" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let res = self.ensure_agent_installed_inner(agent_id, false).await;
                if res.is_ok() {
                    self.emit_agents_changed();
                }
                Some(res.map(|install_state| json!({ "installState": install_state })))
            }
            "config.repairAcpAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let res = self.ensure_agent_installed_inner(agent_id, true).await;
                if res.is_ok() {
                    self.emit_agents_changed();
                }
                Some(res.map(|install_state| json!({ "installState": install_state })))
            }
            "config.uninstallAcpRegistryAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let install_dir = self.storage.user_data_dir.join("acp-agents").join(agent_id);
                if install_dir.exists() {
                    let _ = std::fs::remove_dir_all(&install_dir);
                }
                let mut states = self.load_install_states();
                states.remove(agent_id);
                let _ = self.save_install_states(&states);
                self.emit_agents_changed();
                Some(Ok(json!({ "ok": true })))
            }
            "config.listManualAcpAgents" => {
                Some(Ok(json!({ "agents": self.load_manual_agents() })))
            }
            "config.addManualAcpAgent" => {
                let mut agent = input.get("agent").cloned().unwrap_or_else(|| input.clone());
                let Some(obj) = agent.as_object_mut() else {
                    return Some(Err("Invalid manual ACP agent payload".into()));
                };
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("acp-manual-{}", uuid::Uuid::new_v4()));
                obj.insert("id".into(), json!(id));
                obj.entry("enabled").or_insert_with(|| json!(true));
                obj.insert("source".into(), json!("manual"));

                let mut agents = self.load_manual_agents();
                agents.retain(|a| a.get("id").and_then(Value::as_str) != Some(id.as_str()));
                agents.push(agent.clone());
                let res = self.save_manual_agents(&agents).map(|_| {
                    self.emit_agents_changed();
                    json!({ "agent": agent })
                });
                Some(res)
            }
            "config.updateManualAcpAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                let mut agents = self.load_manual_agents();
                let mut updated_agent: Option<Value> = None;
                for a in &mut agents {
                    if a.get("id").and_then(Value::as_str) == Some(agent_id) {
                        if let (Some(am), Some(um)) = (a.as_object_mut(), updates.as_object()) {
                            for (k, v) in um {
                                if k != "id" && k != "source" {
                                    am.insert(k.clone(), v.clone());
                                }
                            }
                            am.insert("source".into(), json!("manual"));
                        }
                        updated_agent = Some(a.clone());
                        break;
                    }
                }
                if updated_agent.is_some() {
                    if let Err(e) = self.save_manual_agents(&agents) {
                        return Some(Err(e));
                    }
                    self.emit_agents_changed();
                }
                Some(Ok(json!({ "agent": updated_agent })))
            }
            "config.removeManualAcpAgent" => {
                let id = input
                    .get("agentId")
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut agents = self.load_manual_agents();
                let before = agents.len();
                agents.retain(|a| a.get("id").and_then(Value::as_str) != Some(id));
                let removed = agents.len() < before;
                let res = self.save_manual_agents(&agents).map(|_| {
                    if removed {
                        self.emit_agents_changed();
                    }
                    json!({ "removed": removed })
                });
                Some(res)
            }
            "config.getAcpSharedMcpSelections" => {
                let selections: Vec<String> =
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        Ok(get_app_setting(conn, "acp.sharedMcpSelections")
                            .and_then(|v| serde_json::from_value(v).ok())
                            .unwrap_or_default())
                    })
                    .unwrap_or_default();
                Some(Ok(json!({ "selections": selections })))
            }
            "config.setAcpSharedMcpSelections" => {
                let selections: Vec<String> = input
                    .get("selections")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "acp.sharedMcpSelections", &json!(selections), false)
                })
                .map(|_| json!({ "selections": selections }));
                Some(res)
            }
            "config.getAcpRegistryIconMarkup" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let icon_url = input.get("iconUrl").and_then(Value::as_str).unwrap_or("");
                if agent_id.is_empty()
                    || agent_id.contains("..")
                    || agent_id.contains('/')
                    || agent_id.contains('\\')
                {
                    return Some(Ok(json!({ "markup": "" })));
                }
                let icon_file = format!("{agent_id}.svg");
                // 1. Check bundled `resources/acp-registry/icons/<agentId>.svg`
                if let Some(p) = self.resolve_resource(&format!("acp-registry/icons/{icon_file}"))
                    && let Ok(raw) = std::fs::read_to_string(&p)
                {
                    let clean = sanitize_svg(&raw).unwrap_or_default();
                    return Some(Ok(json!({ "markup": clean })));
                }
                // 2. Check user cache
                let cache_path = self
                    .storage
                    .user_data_dir
                    .join("acp-registry")
                    .join("icons")
                    .join(&icon_file);
                if let Ok(raw) = std::fs::read_to_string(&cache_path) {
                    let clean = sanitize_svg(&raw).unwrap_or_default();
                    return Some(Ok(json!({ "markup": clean })));
                }
                // 3. Fetch allowlisted registry icon SVG if online
                if icon_url.starts_with(ACP_REGISTRY_ICON_PREFIX) && icon_url.ends_with(".svg") {
                    let client = match self.http_client(10) {
                        Ok(client) => client,
                        Err(error) => return Some(Err(error)),
                    };
                    if let Ok(resp) = client.get(icon_url).send().await
                        && resp.status().is_success()
                        && let Ok(raw) = resp.text().await
                        && let Some(clean) = sanitize_svg(&raw)
                    {
                        if let Some(parent) = cache_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&cache_path, &clean);
                        return Some(Ok(json!({ "markup": clean })));
                    }
                }
                Some(Ok(json!({ "markup": "" })))
            }
            // === A17: ACP debug, warmup & process configOptions routes (intercepted before providers.rs) ===
            "providers.runAcpDebugAction" => Some(self.handle_run_acp_debug_action(input).await),
            "providers.warmupAcpProcess" => Some(self.handle_warmup_acp_process(input).await),
            "providers.getAcpProcessConfigOptions" => {
                Some(self.handle_get_acp_process_config_options(input).await)
            }
            _ => None,
        }
    }

    async fn handle_acp_auth_inspect(
        &self,
        agent_id: &str,
        workdir: &str,
    ) -> Result<Value, String> {
        let spec = self.resolve_launch_spec(agent_id)?;
        let agent_name = spec.display_name.clone();

        // 1. If a live session is already active & healthy for this agent_id, inspect its real
        // negotiated `authMethods` without spawning a duplicate process!
        let existing_live_caps: Option<AcpNegotiatedCapabilities> = {
            let candidates: Vec<Arc<AsyncMutex<LiveAcpSession>>> = self
                .live_sessions
                .lock()
                .ok()
                .map(|g| g.values().cloned().collect())
                .unwrap_or_default();
            let mut found = None;
            for arc in candidates {
                let mut guard = arc.lock().await;
                if guard.agent_id == agent_id && guard.is_alive() {
                    found = Some(guard.capabilities.clone());
                    break;
                }
            }
            found
        };

        let (methods, auth_status, message): (Vec<Value>, &str, Option<String>) =
            if let Some(caps) = existing_live_caps {
                (caps.auth_methods, "ready", None)
            } else {
                // 2. Run a real short-lived handshake probe (`initialize` + `session/new`) to
                // discover the agent's ACTUAL `authMethods` and real auth status!
                let probe_sid = format!("acp-auth-probe-{}", uuid::Uuid::new_v4());
                match self
                    .spawn_and_initialize(&probe_sid, agent_id, workdir, None)
                    .await
                {
                    Ok((
                        mut child,
                        mut stdin,
                        mut reader,
                        _stderr_buf,
                        capabilities,
                        display_name,
                        mut next_id,
                    )) => {
                        let mcp_servers = self.resolve_shared_mcp_servers(&capabilities);
                        let new_id = next_id;
                        next_id += 1;
                        let new_req = json!({
                            "jsonrpc": "2.0",
                            "id": new_id,
                            "method": "session/new",
                            "params": {
                                "cwd": workdir,
                                "mcpServers": mcp_servers,
                            }
                        });
                        let new_res = match send_acp_line(&mut stdin, &new_req).await {
                            Ok(()) => {
                                exchange_acp_rpc(
                                    &mut stdin,
                                    &mut reader,
                                    new_id,
                                    DEFAULT_SESSION_TIMEOUT,
                                    None,
                                    &probe_sid,
                                    "",
                                    agent_id,
                                    &display_name,
                                    None,
                                    None,
                                    DEFAULT_PERMISSION_TIMEOUT,
                                    Some(&self.mismatched_session_notifications),
                                    |_, _| {},
                                )
                                .await
                            }
                            Err(e) => Err(AcpRpcError::Io(e)),
                        };

                        if let Ok(ref new_val) = new_res {
                            if let Some(cs) = normalize_acp_config_state(new_val)
                                && let Ok(mut g) = self.process_config_states.lock()
                            {
                                g.insert((agent_id.to_string(), workdir.to_string()), cs);
                            }
                            if capabilities.close_session
                                && let Some(rid) = new_val
                                    .get("sessionId")
                                    .or_else(|| new_val.get("session_id"))
                                    .and_then(Value::as_str)
                            {
                                let close_req = json!({
                                    "jsonrpc": "2.0",
                                    "id": next_id,
                                    "method": "session/close",
                                    "params": { "sessionId": rid }
                                });
                                let _ = send_acp_line(&mut stdin, &close_req).await;
                            }
                        }

                        let _ = stdin.shutdown().await;
                        if tokio::time::timeout(Duration::from_millis(200), child.wait())
                            .await
                            .is_err()
                        {
                            let _ = child.kill().await;
                            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait())
                                .await;
                        }

                        match new_res {
                            Ok(_) => (capabilities.auth_methods, "ready", None),
                            Err(ref rpc_err) if is_auth_required_rpc_error(rpc_err) => {
                                let mut m = capabilities.auth_methods;
                                let err_m = extract_auth_methods_from_error(rpc_err);
                                if m.is_empty() && !err_m.is_empty() {
                                    m = err_m;
                                }
                                let st = if m.is_empty() {
                                    "unsupported"
                                } else {
                                    "auth_required"
                                };
                                (m, st, Some(rpc_err.message()))
                            }
                            Err(rpc_err) => {
                                return Err(format!(
                                    "ACP auth probe failed for `{agent_id}`: {}",
                                    rpc_err.message()
                                ));
                            }
                        }
                    }
                    Err(AcpConnectError::AuthRequired { message, methods }) => {
                        let st = if methods.is_empty() {
                            "unsupported"
                        } else {
                            "auth_required"
                        };
                        (methods, st, Some(message))
                    }
                    Err(err) => return Err(err.into_message()),
                }
            };

        let cid = format!("acp-chal-{}", uuid::Uuid::new_v4());
        let mut challenge = json!({
            "id": cid,
            "agentId": agent_id,
            "agentName": agent_name,
            "workdir": workdir,
            "methods": methods,
            "origin": "settings_probe",
            "status": auth_status,
        });
        if let Some(msg) = message {
            challenge["message"] = json!(msg);
        }
        if let Ok(mut g) = self.challenges.lock() {
            g.insert(cid, challenge.clone());
        }
        Ok(json!({ "challenge": challenge, "status": auth_status }))
    }

    async fn handle_acp_auth_start(&self, cid: &str, method_id: &str) -> Result<Value, String> {
        let challenge = self
            .challenges
            .lock()
            .ok()
            .and_then(|g| g.get(cid).cloned());
        let Some(ch) = challenge else {
            return Err(format!("ACP auth challenge not found: {cid}"));
        };
        let agent_id = ch["agentId"].as_str().unwrap_or("acp").to_string();
        let workdir = ch["workdir"].as_str().unwrap_or("").to_string();
        let run_id = format!("acp-run-{}", uuid::Uuid::new_v4());

        let declared_methods = ch
            .get("methods")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let selected_method = declared_methods
            .iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(method_id))
            .cloned();

        let Some(method_obj) = selected_method else {
            let err_msg = format!(
                "Auth method `{method_id}` is not declared or supported by ACP agent `{agent_id}`"
            );
            let ver = self.next_auth_version();
            let fail_status = json!({
                "challengeId": cid,
                "runId": run_id,
                "state": "failed",
                "error": err_msg,
                "version": ver,
            });
            if let Ok(mut g) = self.auth_runs.lock() {
                g.insert(
                    run_id.clone(),
                    AcpAuthRunState {
                        challenge_id: cid.to_string(),
                        run_id: run_id.clone(),
                        agent_id: agent_id.clone(),
                        state: "failed".into(),
                        error: Some(err_msg),
                        reconnect_attempts: 0,
                        version: ver,
                    },
                );
            }
            self.emit("acpAuth.stateChanged", fail_status.clone());
            return Ok(fail_status);
        };

        let method_type = method_obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("agent");

        if method_type == "unsupported" {
            let err_msg =
                format!("ACP auth method `{method_id}` on `{agent_id}` is unsupported by host");
            let ver = self.next_auth_version();
            let fail_status = json!({
                "challengeId": cid,
                "runId": run_id,
                "state": "failed",
                "error": err_msg,
                "version": ver,
            });
            if let Ok(mut g) = self.auth_runs.lock() {
                g.insert(
                    run_id.clone(),
                    AcpAuthRunState {
                        challenge_id: cid.to_string(),
                        run_id: run_id.clone(),
                        agent_id: agent_id.clone(),
                        state: "failed".into(),
                        error: Some(err_msg),
                        reconnect_attempts: 0,
                        version: ver,
                    },
                );
            }
            self.emit("acpAuth.stateChanged", fail_status.clone());
            return Ok(fail_status);
        }

        // === Protocol auth method (`type == "agent"`): send real ACP `authenticate` JSON-RPC ===
        if method_type == "agent" {
            let cancel = self.shutdown_token.child_token();
            self.active_auth_procs
                .lock()
                .map_err(|e| e.to_string())?
                .insert(
                    run_id.clone(),
                    ActiveAuthProcess {
                        stdin_tx: None,
                        cancel: cancel.clone(),
                    },
                );
            let ver = self.next_auth_version();
            if let Ok(mut g) = self.auth_runs.lock() {
                g.insert(
                    run_id.clone(),
                    AcpAuthRunState {
                        challenge_id: cid.to_string(),
                        run_id: run_id.clone(),
                        agent_id: agent_id.clone(),
                        state: "running".into(),
                        error: None,
                        reconnect_attempts: 0,
                        version: ver,
                    },
                );
            }
            self.emit(
                "acpAuth.stateChanged",
                json!({
                    "challengeId": cid,
                    "runId": run_id,
                    "state": "running",
                    "version": ver,
                }),
            );

            let auth_probe_sid = format!("acp-auth-exec-{}", uuid::Uuid::new_v4());
            let (final_state, final_err) = match self
                .spawn_and_initialize(&auth_probe_sid, &agent_id, &workdir, Some(&cancel))
                .await
            {
                Ok((
                    mut child,
                    mut stdin,
                    mut reader,
                    stderr_buf,
                    _caps,
                    display_name,
                    next_id,
                )) => {
                    let auth_req = json!({
                        "jsonrpc": "2.0",
                        "id": next_id,
                        "method": "authenticate",
                        "params": {
                            "methodId": method_id,
                        }
                    });
                    let rpc_res = match send_acp_line(&mut stdin, &auth_req).await {
                        Ok(()) => {
                            exchange_acp_rpc(
                                &mut stdin,
                                &mut reader,
                                next_id,
                                DEFAULT_SESSION_TIMEOUT,
                                Some(&cancel),
                                &auth_probe_sid,
                                "",
                                &agent_id,
                                &display_name,
                                None,
                                None,
                                DEFAULT_PERMISSION_TIMEOUT,
                                Some(&self.mismatched_session_notifications),
                                |_, _| {},
                            )
                            .await
                        }
                        Err(e) => Err(AcpRpcError::Io(e)),
                    };
                    let _ = stdin.shutdown().await;
                    if tokio::time::timeout(Duration::from_millis(200), child.wait())
                        .await
                        .is_err()
                    {
                        let _ = child.kill().await;
                        let _ =
                            tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                    }
                    match rpc_res {
                        Ok(_) => ("succeeded".to_string(), None),
                        Err(rpc_err) => {
                            let stderr_note =
                                stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                            (
                                "failed".to_string(),
                                Some(format_error_with_stderr(
                                    &format!("ACP authenticate failed: {}", rpc_err.message()),
                                    stderr_note.as_deref(),
                                )),
                            )
                        }
                    }
                }
                Err(err) => ("failed".to_string(), Some(err.into_message())),
            };

            if let Ok(mut procs) = self.active_auth_procs.lock() {
                procs.remove(&run_id);
            }
            let end_ver = self.next_auth_version();
            if let Ok(mut g) = self.auth_runs.lock()
                && let Some(r) = g.get_mut(&run_id)
            {
                if r.state == "cancelled" {
                    return Ok(json!({
                        "challengeId": cid, "runId": run_id, "state": "cancelled", "version": r.version
                    }));
                }
                r.state = final_state.clone();
                r.error = final_err.clone();
                r.version = end_ver;
            }
            let mut out = json!({
                "challengeId": cid,
                "runId": run_id,
                "state": final_state,
                "version": end_ver,
            });
            if let Some(err) = final_err {
                out["error"] = json!(err);
            }
            self.emit("acpAuth.stateChanged", out.clone());
            return Ok(out);
        }

        // === Terminal auth method (`type == "terminal"`): ONLY run explicit terminal auth command!
        // NEVER fall back to running the normal stdio ACP agent command as a fake login! ===
        let spec = match self.resolve_launch_spec(&agent_id) {
            Ok(s) => s,
            Err(err) => {
                let ver = self.next_auth_version();
                let fail_status = json!({
                    "challengeId": cid,
                    "runId": run_id,
                    "state": "failed",
                    "error": err,
                    "version": ver,
                });
                self.emit("acpAuth.stateChanged", fail_status.clone());
                return Ok(fail_status);
            }
        };

        let Some((program, args, extra_env)) =
            build_terminal_auth_command(&agent_id, method_id, &method_obj, &self.tools)
        else {
            let err_msg = format!(
                "No terminal login command is configured for ACP agent `{agent_id}` method `{method_id}`"
            );
            let ver = self.next_auth_version();
            let fail_status = json!({
                "challengeId": cid,
                "runId": run_id,
                "state": "failed",
                "error": err_msg,
                "version": ver,
            });
            if let Ok(mut g) = self.auth_runs.lock() {
                g.insert(
                    run_id.clone(),
                    AcpAuthRunState {
                        challenge_id: cid.to_string(),
                        run_id: run_id.clone(),
                        agent_id: agent_id.clone(),
                        state: "failed".into(),
                        error: Some(err_msg),
                        reconnect_attempts: 0,
                        version: ver,
                    },
                );
            }
            self.emit("acpAuth.stateChanged", fail_status.clone());
            return Ok(fail_status);
        };

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !workdir.is_empty() && Path::new(&workdir).is_dir() {
            cmd.current_dir(&workdir);
        }
        let augmented_path = self.tools.augmented_path_env(
            spec.env
                .get("PATH")
                .or_else(|| spec.env.get("Path"))
                .map(String::as_str),
        );
        if !augmented_path.is_empty() {
            cmd.env("PATH", &augmented_path);
            #[cfg(windows)]
            cmd.env("Path", &augmented_path);
        }
        for (k, v) in &spec.env {
            if k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("path")) {
                continue;
            }
            cmd.env(k, v);
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let err_msg = format!("Failed starting ACP auth command `{program}`: {e}");
                let ver = self.next_auth_version();
                let fail_status = json!({
                    "challengeId": cid,
                    "runId": run_id,
                    "state": "failed",
                    "error": err_msg,
                    "version": ver,
                });
                if let Ok(mut g) = self.auth_runs.lock() {
                    g.insert(
                        run_id.clone(),
                        AcpAuthRunState {
                            challenge_id: cid.to_string(),
                            run_id: run_id.clone(),
                            agent_id: agent_id.clone(),
                            state: "failed".into(),
                            error: Some(err_msg),
                            reconnect_attempts: 0,
                            version: ver,
                        },
                    );
                }
                self.emit("acpAuth.stateChanged", fail_status.clone());
                return Ok(fail_status);
            }
        };

        let child_stdin = child.stdin.take();
        let child_stdout = child.stdout.take();
        let child_stderr = child.stderr.take();
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let cancel = self.shutdown_token.child_token();

        let ver = self.next_auth_version();
        if let Ok(mut g) = self.auth_runs.lock() {
            g.insert(
                run_id.clone(),
                AcpAuthRunState {
                    challenge_id: cid.to_string(),
                    run_id: run_id.clone(),
                    agent_id: agent_id.clone(),
                    state: "running".into(),
                    error: None,
                    reconnect_attempts: 0,
                    version: ver,
                },
            );
        }
        if let Ok(mut g) = self.active_auth_procs.lock() {
            g.insert(
                run_id.clone(),
                ActiveAuthProcess {
                    stdin_tx: Some(stdin_tx),
                    cancel: cancel.clone(),
                },
            );
        }

        let ctx_opt = self.ctx.get().cloned();
        let runs_arc = Arc::clone(&self.auth_runs);
        let procs_arc = Arc::clone(&self.active_auth_procs);
        let clock_arc = Arc::clone(&self.auth_version_clock);
        let cid_owned = cid.to_string();
        let run_id_owned = run_id.clone();

        if let Some(mut sin) = child_stdin {
            tokio::spawn(async move {
                while let Some(chunk) = stdin_rx.recv().await {
                    if sin.write_all(chunk.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = sin.flush().await;
                }
            });
        }
        if let Some(mut sout) = child_stdout {
            let ctx_c = ctx_opt.clone();
            let cid_c = cid_owned.clone();
            let rid_c = run_id_owned.clone();
            let clk_c = Arc::clone(&clock_arc);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = sout.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    if let Some(ref ctx) = ctx_c {
                        ctx.emit(
                            "acpAuth.output",
                            json!({
                                "challengeId": cid_c,
                                "runId": rid_c,
                                "data": text,
                                "version": next_monotonic_ms(&clk_c),
                            }),
                        );
                    }
                }
            });
        }
        if let Some(mut serr) = child_stderr {
            let ctx_c = ctx_opt.clone();
            let cid_c = cid_owned.clone();
            let rid_c = run_id_owned.clone();
            let clk_c = Arc::clone(&clock_arc);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = serr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    if let Some(ref ctx) = ctx_c {
                        ctx.emit(
                            "acpAuth.output",
                            json!({
                                "challengeId": cid_c,
                                "runId": rid_c,
                                "data": text,
                                "version": next_monotonic_ms(&clk_c),
                            }),
                        );
                    }
                }
            });
        }

        tokio::spawn(async move {
            let (final_state, final_err) = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    ("cancelled".to_string(), None)
                }
                status = child.wait() => {
                    match status {
                        Ok(s) if s.success() => ("succeeded".to_string(), None),
                        Ok(s) => (
                            "failed".to_string(),
                            Some(format!("Authentication process exited with code {}", s.code().unwrap_or(-1))),
                        ),
                        Err(e) => ("failed".to_string(), Some(format!("Authentication process error: {e}"))),
                    }
                }
            };
            if let Ok(mut g) = procs_arc.lock() {
                g.remove(&run_id_owned);
            }
            let next_ver = next_monotonic_ms(&clock_arc);
            if let Ok(mut g) = runs_arc.lock()
                && let Some(r) = g.get_mut(&run_id_owned)
            {
                if r.state == "cancelled" {
                    return;
                }
                r.state = final_state.clone();
                r.error = final_err.clone();
                r.version = next_ver;
            }
            if let Some(ref ctx) = ctx_opt {
                let mut ev = json!({
                    "challengeId": cid_owned,
                    "runId": run_id_owned,
                    "state": final_state,
                    "version": next_ver,
                });
                if let Some(err) = final_err {
                    ev["error"] = json!(err);
                }
                ctx.emit("acpAuth.stateChanged", ev);
            }
        });

        let start_status = json!({
            "challengeId": cid,
            "runId": run_id,
            "state": "running",
            "version": ver,
        });
        self.emit("acpAuth.stateChanged", start_status.clone());
        Ok(start_status)
    }

    /// A17: Executes a controlled ACP debug action against an active session runtime (non-destructive)
    /// or a short-lived debug connection, capturing real `AcpDebugEventEntry` events.
    async fn handle_run_acp_debug_action(&self, input: &Value) -> Result<Value, String> {
        let request_id = input
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("debug-req")
            .to_string();
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let session_id = input
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let workdir_in = input
            .get("workdir")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let payload = input.get("payload").cloned().unwrap_or_else(|| json!({}));
        let method_name = input
            .get("methodName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let mut events: Vec<Value> = Vec::new();
        let push_event = |events: &mut Vec<Value>,
                          kind: &str,
                          act: &str,
                          sid: Option<&str>,
                          pl: Option<Value>,
                          msg: Option<String>| {
            let ts = now_ms();
            let mut ev = json!({
                "id": format!("acpdbg-{}", uuid::Uuid::new_v4().simple()),
                "kind": kind,
                "action": act,
                "agentId": agent_id,
                "timestamp": ts,
            });
            if let Some(s) = sid.filter(|s| !s.is_empty()) {
                ev["sessionId"] = json!(s);
            }
            if let Some(p) = pl {
                ev["payload"] = p;
            }
            if let Some(m) = msg {
                ev["message"] = json!(m);
            }
            self.emit(
                "providers.acp.debug.event",
                json!({
                    "requestId": request_id,
                    "agentId": agent_id,
                    "event": ev,
                    "version": ts,
                }),
            );
            events.push(ev);
        };

        if agent_id.is_empty() {
            let err = "ACP debug action requires a non-empty agentId".to_string();
            push_event(&mut events, "error", &action, None, None, Some(err.clone()));
            return Ok(json!({
                "result": { "status": "error", "error": err, "events": events }
            }));
        }

        const KNOWN_ACTIONS: &[&str] = &[
            "initialize",
            "status",
            "capabilities",
            "configOptions",
            "authenticate",
            "newSession",
            "loadSession",
            "sessionList",
            "sessionResume",
            "sessionClose",
            "sessionFork",
            "prompt",
            "cancel",
            "setSessionMode",
            "setSessionModel",
            "extMethod",
            "extNotification",
        ];
        if !KNOWN_ACTIONS.contains(&action.as_str()) {
            let err = format!("Unsupported ACP debug action `{action}`");
            push_event(
                &mut events,
                "error",
                &action,
                session_id.as_deref(),
                None,
                Some(err.clone()),
            );
            return Ok(json!({
                "result": { "status": "error", "error": err, "events": events }
            }));
        }

        // Case A: Targeted existing `sessionId` -> inspect / operate on live runtime non-destructively!
        if let Some(ref local_sid) = session_id {
            let live_opt = self
                .live_sessions
                .lock()
                .ok()
                .and_then(|g| g.get(local_sid).cloned());
            let Some(sess_arc) = live_opt else {
                let err = format!(
                    "ACP session `{local_sid}` runtime is not connected (exited or closed)"
                );
                push_event(
                    &mut events,
                    "lifecycle",
                    &action,
                    Some(local_sid),
                    Some(json!({ "connected": false })),
                    Some(err.clone()),
                );
                return Ok(json!({
                    "result": { "status": "error", "sessionId": local_sid, "error": err, "events": events }
                }));
            };

            let mut sess = sess_arc.lock().await;
            if !sess.is_alive() {
                let remote_sid = sess.remote_session_id.clone();
                sess.shutdown_child().await;
                drop(sess);
                self.evict_live_session_sync(local_sid, &agent_id);
                let err = format!("ACP session `{local_sid}` child process has exited");
                push_event(
                    &mut events,
                    "lifecycle",
                    &action,
                    Some(&remote_sid),
                    Some(json!({ "connected": false })),
                    Some(err.clone()),
                );
                return Ok(json!({
                    "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events }
                }));
            }

            let remote_sid = sess.remote_session_id.clone();
            let caps = sess.capabilities.clone();
            let config_state = sess.config_state.clone();
            let agent_name = sess.agent_name.clone();

            match action.as_str() {
                "initialize" | "status" | "capabilities" => {
                    // Non-destructive inspection of live session's negotiated handshake!
                    push_event(
                        &mut events,
                        "lifecycle",
                        &action,
                        Some(&remote_sid),
                        Some(json!({
                            "connected": true,
                            "localSessionId": local_sid,
                            "remoteSessionId": remote_sid,
                            "workdir": sess.workdir,
                        })),
                        Some("Active ACP session runtime connected".into()),
                    );
                    push_event(
                        &mut events,
                        "response",
                        "initialize",
                        Some(&remote_sid),
                        Some(json!({
                            "protocolVersion": caps.protocol_version,
                            "agentInfo": caps.agent_info,
                            "agentCapabilities": caps.raw_agent_capabilities,
                            "authMethods": caps.auth_methods,
                        })),
                        None,
                    );
                    return Ok(json!({
                        "result": {
                            "status": "ok",
                            "sessionId": remote_sid,
                            "events": events,
                        }
                    }));
                }
                "configOptions" => {
                    push_event(
                        &mut events,
                        "response",
                        "configOptions",
                        Some(&remote_sid),
                        Some(config_state.unwrap_or(Value::Null)),
                        None,
                    );
                    return Ok(json!({
                        "result": {
                            "status": "ok",
                            "sessionId": remote_sid,
                            "events": events,
                        }
                    }));
                }
                "sessionList" => {
                    if !caps.list_sessions {
                        let err = format!("ACP agent `{agent_id}` does not support `session/list`");
                        push_event(
                            &mut events,
                            "error",
                            "session/list",
                            Some(&remote_sid),
                            None,
                            Some(err.clone()),
                        );
                        return Ok(json!({
                            "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events }
                        }));
                    }
                    let rpc_id = sess.next_id();
                    let req_params = json!({ "cwd": sess.workdir });
                    push_event(
                        &mut events,
                        "request",
                        "session/list",
                        Some(&remote_sid),
                        Some(req_params.clone()),
                        None,
                    );
                    let req = json!({ "jsonrpc": "2.0", "id": rpc_id, "method": "session/list", "params": req_params });
                    if let Err(e) = send_acp_line(&mut sess.stdin, &req).await {
                        push_event(
                            &mut events,
                            "error",
                            "session/list",
                            Some(&remote_sid),
                            None,
                            Some(e.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": e, "events": events } }),
                        );
                    }
                    let LiveAcpSession { stdin, reader, .. } = &mut *sess;
                    match exchange_acp_rpc(
                        stdin,
                        reader,
                        rpc_id,
                        DEFAULT_SESSION_TIMEOUT,
                        None,
                        local_sid,
                        &remote_sid,
                        &agent_id,
                        &agent_name,
                        None,
                        None,
                        DEFAULT_PERMISSION_TIMEOUT,
                        Some(&self.mismatched_session_notifications),
                        |_, _| {},
                    )
                    .await
                    {
                        Ok(res) => {
                            push_event(
                                &mut events,
                                "response",
                                "session/list",
                                Some(&remote_sid),
                                Some(res),
                                None,
                            );
                            return Ok(
                                json!({ "result": { "status": "ok", "sessionId": remote_sid, "events": events } }),
                            );
                        }
                        Err(e) => {
                            let em = e.message();
                            push_event(
                                &mut events,
                                "error",
                                "session/list",
                                Some(&remote_sid),
                                None,
                                Some(em.clone()),
                            );
                            return Ok(
                                json!({ "result": { "status": "error", "sessionId": remote_sid, "error": em, "events": events } }),
                            );
                        }
                    }
                }
                "setSessionMode" => {
                    let mode_id = payload
                        .get("modeId")
                        .or_else(|| payload.get("value"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if mode_id.is_empty() {
                        let err = "setSessionMode requires payload.modeId".to_string();
                        push_event(
                            &mut events,
                            "error",
                            "session/set_mode",
                            Some(&remote_sid),
                            None,
                            Some(err.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                        );
                    }
                    let rpc_id = sess.next_id();
                    let req_params = json!({ "sessionId": remote_sid, "modeId": mode_id });
                    push_event(
                        &mut events,
                        "request",
                        "session/set_mode",
                        Some(&remote_sid),
                        Some(req_params.clone()),
                        None,
                    );
                    let req = json!({ "jsonrpc": "2.0", "id": rpc_id, "method": "session/set_mode", "params": req_params });
                    if let Err(e) = send_acp_line(&mut sess.stdin, &req).await {
                        push_event(
                            &mut events,
                            "error",
                            "session/set_mode",
                            Some(&remote_sid),
                            None,
                            Some(e.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": e, "events": events } }),
                        );
                    }
                    let LiveAcpSession { stdin, reader, .. } = &mut *sess;
                    match exchange_acp_rpc(
                        stdin,
                        reader,
                        rpc_id,
                        DEFAULT_SESSION_TIMEOUT,
                        None,
                        local_sid,
                        &remote_sid,
                        &agent_id,
                        &agent_name,
                        None,
                        None,
                        DEFAULT_PERMISSION_TIMEOUT,
                        Some(&self.mismatched_session_notifications),
                        |_, _| {},
                    )
                    .await
                    {
                        Ok(res) => {
                            push_event(
                                &mut events,
                                "response",
                                "session/set_mode",
                                Some(&remote_sid),
                                Some(res),
                                None,
                            );
                            return Ok(
                                json!({ "result": { "status": "ok", "sessionId": remote_sid, "events": events } }),
                            );
                        }
                        Err(e) => {
                            let em = e.message();
                            push_event(
                                &mut events,
                                "error",
                                "session/set_mode",
                                Some(&remote_sid),
                                None,
                                Some(em.clone()),
                            );
                            return Ok(
                                json!({ "result": { "status": "error", "sessionId": remote_sid, "error": em, "events": events } }),
                            );
                        }
                    }
                }
                "extMethod" => {
                    let raw_m = method_name.unwrap_or_default();
                    if raw_m.is_empty() {
                        let err = "extMethod requires methodName".to_string();
                        push_event(
                            &mut events,
                            "error",
                            "extMethod",
                            Some(&remote_sid),
                            None,
                            Some(err.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                        );
                    }
                    let rpc_method = if raw_m.starts_with('_') {
                        raw_m
                    } else {
                        format!("_{raw_m}")
                    };
                    let rpc_id = sess.next_id();
                    push_event(
                        &mut events,
                        "request",
                        &rpc_method,
                        Some(&remote_sid),
                        Some(payload.clone()),
                        None,
                    );
                    let req = json!({ "jsonrpc": "2.0", "id": rpc_id, "method": rpc_method, "params": payload });
                    if let Err(e) = send_acp_line(&mut sess.stdin, &req).await {
                        push_event(
                            &mut events,
                            "error",
                            &rpc_method,
                            Some(&remote_sid),
                            None,
                            Some(e.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": e, "events": events } }),
                        );
                    }
                    let LiveAcpSession { stdin, reader, .. } = &mut *sess;
                    match exchange_acp_rpc(
                        stdin,
                        reader,
                        rpc_id,
                        DEFAULT_EXTENSION_TIMEOUT,
                        None,
                        local_sid,
                        &remote_sid,
                        &agent_id,
                        &agent_name,
                        None,
                        None,
                        DEFAULT_PERMISSION_TIMEOUT,
                        Some(&self.mismatched_session_notifications),
                        |_, _| {},
                    )
                    .await
                    {
                        Ok(res) => {
                            push_event(
                                &mut events,
                                "response",
                                &rpc_method,
                                Some(&remote_sid),
                                Some(res),
                                None,
                            );
                            return Ok(
                                json!({ "result": { "status": "ok", "sessionId": remote_sid, "events": events } }),
                            );
                        }
                        Err(e) => {
                            let em = e.message();
                            push_event(
                                &mut events,
                                "error",
                                &rpc_method,
                                Some(&remote_sid),
                                None,
                                Some(em.clone()),
                            );
                            return Ok(
                                json!({ "result": { "status": "error", "sessionId": remote_sid, "error": em, "events": events } }),
                            );
                        }
                    }
                }
                "extNotification" => {
                    let raw_m = method_name.unwrap_or_default();
                    if raw_m.is_empty() {
                        let err = "extNotification requires methodName".to_string();
                        push_event(
                            &mut events,
                            "error",
                            "extNotification",
                            Some(&remote_sid),
                            None,
                            Some(err.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                        );
                    }
                    let rpc_method = if raw_m.starts_with('_') {
                        raw_m
                    } else {
                        format!("_{raw_m}")
                    };
                    push_event(
                        &mut events,
                        "notification",
                        &rpc_method,
                        Some(&remote_sid),
                        Some(payload.clone()),
                        None,
                    );
                    let notif =
                        json!({ "jsonrpc": "2.0", "method": rpc_method, "params": payload });
                    if let Err(e) = send_acp_line(&mut sess.stdin, &notif).await {
                        push_event(
                            &mut events,
                            "error",
                            &rpc_method,
                            Some(&remote_sid),
                            None,
                            Some(e.clone()),
                        );
                        return Ok(
                            json!({ "result": { "status": "error", "sessionId": remote_sid, "error": e, "events": events } }),
                        );
                    }
                    return Ok(
                        json!({ "result": { "status": "ok", "sessionId": remote_sid, "events": events } }),
                    );
                }
                "sessionFork" if !caps.fork_session => {
                    let err = format!("ACP agent `{agent_id}` does not support `session/fork`");
                    push_event(
                        &mut events,
                        "error",
                        "session/fork",
                        Some(&remote_sid),
                        None,
                        Some(err.clone()),
                    );
                    return Ok(
                        json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                    );
                }
                "sessionResume" if !caps.resume_session => {
                    let err = format!("ACP agent `{agent_id}` does not support `session/resume`");
                    push_event(
                        &mut events,
                        "error",
                        "session/resume",
                        Some(&remote_sid),
                        None,
                        Some(err.clone()),
                    );
                    return Ok(
                        json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                    );
                }
                "loadSession" if !caps.load_session => {
                    let err = format!("ACP agent `{agent_id}` does not support `session/load`");
                    push_event(
                        &mut events,
                        "error",
                        "session/load",
                        Some(&remote_sid),
                        None,
                        Some(err.clone()),
                    );
                    return Ok(
                        json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                    );
                }
                "sessionClose" if !caps.close_session => {
                    let err = format!("ACP agent `{agent_id}` does not support `session/close`");
                    push_event(
                        &mut events,
                        "error",
                        "session/close",
                        Some(&remote_sid),
                        None,
                        Some(err.clone()),
                    );
                    return Ok(
                        json!({ "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events } }),
                    );
                }
                other => {
                    let err = format!(
                        "ACP debug action `{other}` is not supported on an active chat session without resetting it"
                    );
                    push_event(
                        &mut events,
                        "error",
                        other,
                        Some(&remote_sid),
                        None,
                        Some(err.clone()),
                    );
                    return Ok(json!({
                        "result": { "status": "error", "sessionId": remote_sid, "error": err, "events": events }
                    }));
                }
            }
        }

        // Case B: No `sessionId` provided -> short-lived isolated debug probe (never touches active chats!)
        let workdir = if !workdir_in.is_empty() && Path::new(&workdir_in).is_dir() {
            workdir_in
        } else {
            self.storage.user_data_dir.display().to_string()
        };
        let probe_sid = format!("acp-debug-{}", uuid::Uuid::new_v4());
        push_event(
            &mut events,
            "request",
            "initialize",
            None,
            Some(json!({ "protocolVersion": 1, "workdir": workdir })),
            None,
        );
        let spawned = self
            .spawn_and_initialize(&probe_sid, &agent_id, &workdir, None)
            .await;
        let (mut child, mut stdin, mut reader, _stderr_buf, caps, agent_name, mut next_id) =
            match spawned {
                Ok(v) => v,
                Err(err) => {
                    let em = err.into_message();
                    push_event(
                        &mut events,
                        "error",
                        "initialize",
                        None,
                        None,
                        Some(em.clone()),
                    );
                    return Ok(json!({
                        "result": { "status": "error", "error": em, "events": events }
                    }));
                }
            };

        push_event(
            &mut events,
            "response",
            "initialize",
            None,
            Some(json!({
                "protocolVersion": caps.protocol_version,
                "agentInfo": caps.agent_info,
                "agentCapabilities": caps.raw_agent_capabilities,
                "authMethods": caps.auth_methods,
            })),
            None,
        );

        let mut out_sid: Option<String> = None;
        let mut out_err: Option<String> = None;

        match action.as_str() {
            "initialize" | "status" | "capabilities" => {}
            "newSession" | "configOptions" => {
                let mcp_servers = self.resolve_shared_mcp_servers(&caps);
                let rpc_id = next_id;
                next_id += 1;
                let _ = next_id;
                push_event(
                    &mut events,
                    "request",
                    "session/new",
                    None,
                    Some(json!({
                        "cwd": workdir,
                        "mcpServers": summarize_mcp_servers_for_log(&mcp_servers),
                    })),
                    None,
                );
                let req = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "method": "session/new",
                    "params": { "cwd": workdir, "mcpServers": mcp_servers }
                });
                match send_acp_line(&mut stdin, &req).await {
                    Ok(()) => {
                        match exchange_acp_rpc(
                            &mut stdin,
                            &mut reader,
                            rpc_id,
                            DEFAULT_SESSION_TIMEOUT,
                            None,
                            &probe_sid,
                            "",
                            &agent_id,
                            &agent_name,
                            None,
                            None,
                            DEFAULT_PERMISSION_TIMEOUT,
                            Some(&self.mismatched_session_notifications),
                            |_, _| {},
                        )
                        .await
                        {
                            Ok(res) => {
                                out_sid = res
                                    .get("sessionId")
                                    .and_then(Value::as_str)
                                    .map(String::from);
                                if let Some(cs) = normalize_acp_config_state(&res)
                                    && let Ok(mut g) = self.process_config_states.lock()
                                {
                                    g.insert((agent_id.clone(), workdir.clone()), cs);
                                }
                                push_event(
                                    &mut events,
                                    "response",
                                    "session/new",
                                    out_sid.as_deref(),
                                    Some(res),
                                    None,
                                );
                            }
                            Err(e) => {
                                let em = e.message();
                                push_event(
                                    &mut events,
                                    "error",
                                    "session/new",
                                    None,
                                    None,
                                    Some(em.clone()),
                                );
                                out_err = Some(em);
                            }
                        }
                    }
                    Err(e) => {
                        push_event(
                            &mut events,
                            "error",
                            "session/new",
                            None,
                            None,
                            Some(e.clone()),
                        );
                        out_err = Some(e);
                    }
                }
            }
            "sessionList" => {
                if !caps.list_sessions {
                    let err = format!("ACP agent `{agent_id}` does not support `session/list`");
                    push_event(
                        &mut events,
                        "error",
                        "session/list",
                        None,
                        None,
                        Some(err.clone()),
                    );
                    out_err = Some(err);
                } else {
                    let rpc_id = next_id;
                    let req = json!({ "jsonrpc": "2.0", "id": rpc_id, "method": "session/list", "params": { "cwd": workdir } });
                    push_event(
                        &mut events,
                        "request",
                        "session/list",
                        None,
                        Some(json!({ "cwd": workdir })),
                        None,
                    );
                    match send_acp_line(&mut stdin, &req).await {
                        Ok(()) => {
                            match exchange_acp_rpc(
                                &mut stdin,
                                &mut reader,
                                rpc_id,
                                DEFAULT_SESSION_TIMEOUT,
                                None,
                                &probe_sid,
                                "",
                                &agent_id,
                                &agent_name,
                                None,
                                None,
                                DEFAULT_PERMISSION_TIMEOUT,
                                Some(&self.mismatched_session_notifications),
                                |_, _| {},
                            )
                            .await
                            {
                                Ok(res) => push_event(
                                    &mut events,
                                    "response",
                                    "session/list",
                                    None,
                                    Some(res),
                                    None,
                                ),
                                Err(e) => {
                                    let em = e.message();
                                    push_event(
                                        &mut events,
                                        "error",
                                        "session/list",
                                        None,
                                        None,
                                        Some(em.clone()),
                                    );
                                    out_err = Some(em);
                                }
                            }
                        }
                        Err(e) => {
                            push_event(
                                &mut events,
                                "error",
                                "session/list",
                                None,
                                None,
                                Some(e.clone()),
                            );
                            out_err = Some(e);
                        }
                    }
                }
            }
            "loadSession" => {
                if !caps.load_session {
                    let err = format!("ACP agent `{agent_id}` does not support `session/load`");
                    push_event(
                        &mut events,
                        "error",
                        "session/load",
                        None,
                        None,
                        Some(err.clone()),
                    );
                    out_err = Some(err);
                } else {
                    let target_sid = payload
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if target_sid.is_empty() {
                        let err = "loadSession requires payload.sessionId".to_string();
                        push_event(
                            &mut events,
                            "error",
                            "session/load",
                            None,
                            None,
                            Some(err.clone()),
                        );
                        out_err = Some(err);
                    } else {
                        let mcp_servers = self.resolve_shared_mcp_servers(&caps);
                        let rpc_id = next_id;
                        let req = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "method": "session/load",
                            "params": { "sessionId": target_sid, "cwd": workdir, "mcpServers": mcp_servers }
                        });
                        push_event(
                            &mut events,
                            "request",
                            "session/load",
                            Some(target_sid),
                            Some(
                                json!({ "sessionId": target_sid, "cwd": workdir, "mcpServers": summarize_mcp_servers_for_log(&mcp_servers) }),
                            ),
                            None,
                        );
                        match send_acp_line(&mut stdin, &req).await {
                            Ok(()) => {
                                match exchange_acp_rpc(
                                    &mut stdin,
                                    &mut reader,
                                    rpc_id,
                                    DEFAULT_SESSION_TIMEOUT,
                                    None,
                                    &probe_sid,
                                    target_sid,
                                    &agent_id,
                                    &agent_name,
                                    None,
                                    None,
                                    DEFAULT_PERMISSION_TIMEOUT,
                                    Some(&self.mismatched_session_notifications),
                                    |_, _| {},
                                )
                                .await
                                {
                                    Ok(res) => {
                                        out_sid = Some(target_sid.to_string());
                                        push_event(
                                            &mut events,
                                            "response",
                                            "session/load",
                                            Some(target_sid),
                                            Some(res),
                                            None,
                                        );
                                    }
                                    Err(e) => {
                                        let em = e.message();
                                        push_event(
                                            &mut events,
                                            "error",
                                            "session/load",
                                            Some(target_sid),
                                            None,
                                            Some(em.clone()),
                                        );
                                        out_err = Some(em);
                                    }
                                }
                            }
                            Err(e) => {
                                push_event(
                                    &mut events,
                                    "error",
                                    "session/load",
                                    Some(target_sid),
                                    None,
                                    Some(e.clone()),
                                );
                                out_err = Some(e);
                            }
                        }
                    }
                }
            }
            other => {
                let err = format!("ACP debug action `{other}` requires an active sessionId");
                push_event(&mut events, "error", other, None, None, Some(err.clone()));
                out_err = Some(err);
            }
        }

        let _ = stdin.shutdown().await;
        if tokio::time::timeout(Duration::from_millis(200), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
        }

        let mut res_obj = json!({
            "status": if out_err.is_some() { "error" } else { "ok" },
            "events": events,
        });
        if let Some(s) = out_sid {
            res_obj["sessionId"] = json!(s);
        }
        if let Some(e) = out_err {
            res_obj["error"] = json!(e);
        }
        Ok(json!({ "result": res_obj }))
    }

    async fn handle_warmup_acp_process(&self, input: &Value) -> Result<Value, String> {
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if agent_id.is_empty() {
            return Ok(json!({ "warmedUp": false }));
        }
        let workdir = input
            .get("workdir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| self.storage.user_data_dir.display().to_string());
        if !Path::new(&workdir).is_dir() {
            return Ok(json!({ "warmedUp": false }));
        }

        // Reuse live session if already connected for (agent_id, workdir)
        {
            let candidates: Vec<Arc<AsyncMutex<LiveAcpSession>>> = self
                .live_sessions
                .lock()
                .ok()
                .map(|g| g.values().cloned().collect())
                .unwrap_or_default();
            for arc in candidates {
                let mut guard = arc.lock().await;
                if guard.agent_id == agent_id && guard.workdir == workdir && guard.is_alive() {
                    if let Some(ref cs) = guard.config_state
                        && let Ok(mut g) = self.process_config_states.lock()
                    {
                        g.insert((agent_id.to_string(), workdir.clone()), cs.clone());
                    }
                    return Ok(json!({ "warmedUp": true }));
                }
            }
        }

        // Probe via real `initialize` + `session/new` to warm runtime & cache `configState`
        let probe_sid = format!("acp-warmup-{}", uuid::Uuid::new_v4());
        let Ok((mut child, mut stdin, mut reader, _stderr, caps, agent_name, mut next_id)) = self
            .spawn_and_initialize(&probe_sid, agent_id, &workdir, None)
            .await
        else {
            return Ok(json!({ "warmedUp": false }));
        };

        let mcp_servers = self.resolve_shared_mcp_servers(&caps);
        let new_id = next_id;
        next_id += 1;
        let new_req = json!({
            "jsonrpc": "2.0",
            "id": new_id,
            "method": "session/new",
            "params": { "cwd": workdir, "mcpServers": mcp_servers }
        });
        let mut probed_config: Option<Value> = None;
        let new_res = match send_acp_line(&mut stdin, &new_req).await {
            Ok(()) => {
                exchange_acp_rpc(
                    &mut stdin,
                    &mut reader,
                    new_id,
                    DEFAULT_SESSION_TIMEOUT,
                    None,
                    &probe_sid,
                    "",
                    agent_id,
                    &agent_name,
                    None,
                    None,
                    DEFAULT_PERMISSION_TIMEOUT,
                    Some(&self.mismatched_session_notifications),
                    |method, params| {
                        if method == "session/update" {
                            let mut ignored_cmds = None;
                            capture_session_metadata_update(
                                params,
                                None,
                                &mut probed_config,
                                &mut ignored_cmds,
                            );
                        }
                    },
                )
                .await
            }
            Err(e) => Err(AcpRpcError::Io(e)),
        };

        let warmed = match new_res {
            Ok(val) => {
                if let Some(cs) = normalize_acp_config_state(&val) {
                    probed_config = Some(cs);
                }
                if let Some(cs) = probed_config
                    && let Ok(mut g) = self.process_config_states.lock()
                {
                    g.insert((agent_id.to_string(), workdir.clone()), cs);
                }
                if caps.close_session
                    && let Some(rid) = val.get("sessionId").and_then(Value::as_str)
                {
                    let _ = send_acp_line(
                            &mut stdin,
                            &json!({ "jsonrpc": "2.0", "id": next_id, "method": "session/close", "params": { "sessionId": rid } }),
                        )
                        .await;
                }
                true
            }
            Err(_) => false,
        };

        let _ = stdin.shutdown().await;
        if tokio::time::timeout(Duration::from_millis(200), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
        }
        Ok(json!({ "warmedUp": warmed }))
    }

    async fn handle_get_acp_process_config_options(&self, input: &Value) -> Result<Value, String> {
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if agent_id.is_empty() {
            return Ok(json!({ "state": Value::Null }));
        }
        let workdir = input
            .get("workdir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| self.storage.user_data_dir.display().to_string());

        // 1. Check live sessions first
        {
            let candidates: Vec<Arc<AsyncMutex<LiveAcpSession>>> = self
                .live_sessions
                .lock()
                .ok()
                .map(|g| g.values().cloned().collect())
                .unwrap_or_default();
            for arc in candidates {
                let mut guard = arc.lock().await;
                if guard.agent_id == agent_id
                    && guard.workdir == workdir
                    && guard.is_alive()
                    && let Some(ref cs) = guard.config_state
                {
                    return Ok(json!({ "state": cs }));
                }
            }
        }
        // 2. Check warmed process cache
        if let Ok(g) = self.process_config_states.lock()
            && let Some(cs) = g.get(&(agent_id.to_string(), workdir.clone()))
        {
            return Ok(json!({ "state": cs }));
        }
        // 3. Check persisted acp_sessions for matching (agent_id, workdir)
        let persisted = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM acp_sessions
                     WHERE agent_id = ?1 AND workdir = ?2
                     ORDER BY updated_at DESC LIMIT 1",
                    params![agent_id, workdir],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(raw
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.get("configState").cloned())
                .filter(Value::is_object))
        })
        .ok()
        .flatten();
        if let Some(cs) = persisted {
            return Ok(json!({ "state": cs }));
        }
        // 4. Probe via warmup if agent is registered
        if self.resolve_launch_spec(agent_id).is_ok() {
            let _ = self
                .handle_warmup_acp_process(&json!({ "agentId": agent_id, "workdir": workdir }))
                .await;
            if let Ok(g) = self.process_config_states.lock()
                && let Some(cs) = g.get(&(agent_id.to_string(), workdir))
            {
                return Ok(json!({ "state": cs }));
            }
        }
        Ok(json!({ "state": Value::Null }))
    }
    fn mark_rate_limits_stale(&self, session_id: &str, agent_id: &str, error: &str) {
        let should_emit = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = g.get_mut(session_id) {
                if let Some(rl) = entry.get_mut("rateLimits").and_then(Value::as_object_mut) {
                    rl.insert("stale".into(), json!(true));
                    rl.insert("error".into(), json!(error));
                }
                entry["rateLimitsStale"] = json!(true);
                entry["rateLimitsError"] = json!(error);
                let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
                entry["revision"] = json!(next_rev);
                Some(next_rev)
            } else {
                None
            }
        };
        if let Some(rev) = should_emit {
            self.emit(
                "acp.extensions.changed",
                json!({
                    "conversationId": session_id,
                    "agentId": agent_id,
                    "revision": rev,
                }),
            );
        }
    }

    fn mark_tasks_stale(&self, session_id: &str, agent_id: &str, error: &str) {
        let should_emit = {
            let mut g = self
                .extension_states
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = g.get_mut(session_id) {
                entry["tasksStale"] = json!(true);
                entry["tasksError"] = json!(error);
                let next_rev = entry.get("revision").and_then(Value::as_u64).unwrap_or(0) + 1;
                entry["revision"] = json!(next_rev);
                Some(next_rev)
            } else {
                None
            }
        };
        if let Some(rev) = should_emit {
            self.emit(
                "acp.extensions.changed",
                json!({
                    "conversationId": session_id,
                    "agentId": agent_id,
                    "revision": rev,
                }),
            );
        }
    }
}

#[derive(Debug)]
enum AcpRpcError {
    JsonRpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    Timeout(u64),
    Cancelled,
    Eof,
    Io(String),
}

impl AcpRpcError {
    fn message(&self) -> String {
        match self {
            Self::JsonRpc { code, message, .. } => {
                if *code != 0 {
                    format!("{message} (code {code})")
                } else {
                    message.clone()
                }
            }
            Self::Timeout(id) => format!("ACP JSON-RPC request {id} timed out"),
            Self::Cancelled => "ACP prompt cancelled".into(),
            Self::Eof => "ACP agent closed stdout unexpectedly".into(),
            Self::Io(e) => e.clone(),
        }
    }
}

#[derive(Debug)]
enum AcpConnectError {
    AuthRequired {
        message: String,
        methods: Vec<Value>,
    },
    Cancelled,
    Other(String),
}

impl AcpConnectError {
    fn into_message(self) -> String {
        match self {
            Self::AuthRequired { message, .. } => {
                format!("ACP authentication required: {message}")
            }
            Self::Cancelled => "ACP connection cancelled".into(),
            Self::Other(e) => e,
        }
    }
}

fn is_auth_required_rpc_error(err: &AcpRpcError) -> bool {
    match err {
        AcpRpcError::JsonRpc {
            code,
            message,
            data,
        } => {
            if *code == ACP_AUTH_REQUIRED_CODE {
                return true;
            }
            let lower = message.to_ascii_lowercase();
            if lower.contains("auth_required") || lower.contains("authentication required") {
                return true;
            }
            if let Some(d) = data {
                if d.get("code")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.eq_ignore_ascii_case("AUTH_REQUIRED"))
                {
                    return true;
                }
                if d.get("authMethods").is_some() {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn normalize_auth_method_entry(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let has_terminal_meta = obj
        .get("_meta")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key("terminal-auth") || m.contains_key("terminalAuth"));
    let raw_type = obj.get("type").and_then(Value::as_str).map(str::trim);
    let norm_type = match raw_type {
        Some("terminal") => "terminal",
        Some("agent") => "agent",
        Some(_) => "unsupported",
        None if has_terminal_meta => "terminal",
        None => "agent",
    };
    let mut out = json!({
        "id": id,
        "name": name,
        "type": norm_type,
    });
    if let Some(desc) = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out["description"] = json!(desc);
    }
    if let Some(meta) = obj.get("_meta").filter(|v| v.is_object()) {
        out["_meta"] = meta.clone();
    }
    Some(out)
}

fn extract_auth_methods_from_array(arr: &[Value]) -> Vec<Value> {
    arr.iter().filter_map(normalize_auth_method_entry).collect()
}

fn extract_auth_methods_from_error(err: &AcpRpcError) -> Vec<Value> {
    if let AcpRpcError::JsonRpc { data: Some(d), .. } = err
        && let Some(arr) = d
            .get("authMethods")
            .or_else(|| d.get("methods"))
            .and_then(Value::as_array)
    {
        return extract_auth_methods_from_array(arr);
    }
    Vec::new()
}

const MAX_ACP_ERROR_HEADLINE_CHARS: usize = 240;

fn truncate_utf8_chars(s: &str, max_chars: usize) -> (String, bool) {
    if max_chars == 0 {
        return (String::new(), !s.is_empty());
    }
    let char_count = s.chars().count();
    if char_count <= max_chars {
        return (s.to_string(), false);
    }
    let prefix: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    (format!("{}…", prefix.trim_end()), true)
}

fn normalize_acp_error_dedup_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    out.trim_end_matches([' ', ':', '.', ';', '…']).to_string()
}

fn push_dedup_acp_segment(parts: &mut Vec<String>, candidate: &str) {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return;
    }
    let norm_new = normalize_acp_error_dedup_key(trimmed);
    if norm_new.is_empty() {
        return;
    }
    for existing in parts.iter_mut() {
        let norm_ex = normalize_acp_error_dedup_key(existing);
        if norm_ex == norm_new || norm_ex.contains(&norm_new) {
            return;
        }
        if norm_new.contains(&norm_ex) {
            *existing = trimmed.to_string();
            return;
        }
    }
    parts.push(trimmed.to_string());
}

fn is_acp_error_code_or_stack_noise(raw_line: &str, trimmed: &str) -> bool {
    static CODE_FRAME_RE: OnceLock<Regex> = OnceLock::new();
    static CARET_FRAME_RE: OnceLock<Regex> = OnceLock::new();
    static FILE_LOC_HEADER_RE: OnceLock<Regex> = OnceLock::new();
    static RUNTIME_VER_RE: OnceLock<Regex> = OnceLock::new();
    static LINE_COL_RE: OnceLock<Regex> = OnceLock::new();

    let code_frame = CODE_FRAME_RE.get_or_init(|| Regex::new(r"^\s*(?:>\s*)?\d+\s*\|").unwrap());
    let caret_frame =
        CARET_FRAME_RE.get_or_init(|| Regex::new(r"^\s*\|?\s*[\^~|=\-]{1,}\s*$").unwrap());
    let file_loc_header = FILE_LOC_HEADER_RE.get_or_init(|| {
        Regex::new(r"^(?:file://[^\s]+|/[^\s]+|[A-Za-z]:\\[^\s]+):\d+(?::\d+)?$").unwrap()
    });
    let runtime_ver =
        RUNTIME_VER_RE.get_or_init(|| Regex::new(r"^(?:Node\.js|Bun|Deno)\s+v?\d+\.\d+").unwrap());
    let line_col = LINE_COL_RE.get_or_init(|| Regex::new(r":\d+:\d+\)?$").unwrap());

    if code_frame.is_match(raw_line) || caret_frame.is_match(raw_line) {
        return true;
    }
    if file_loc_header.is_match(trimmed) || runtime_ver.is_match(trimmed) {
        return true;
    }
    if matches!(
        trimmed,
        "{" | "}" | "[" | "]" | "}," | "]," | "(" | ")" | "),"
    ) {
        return true;
    }
    if trimmed == "Traceback (most recent call last):"
        || (trimmed.starts_with("File \"") && trimmed.contains(", line "))
    {
        return true;
    }
    if trimmed.starts_with("at ") {
        let indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if indented
            || trimmed.contains("file://")
            || trimmed.contains("node:")
            || trimmed.contains("(/")
            || trimmed.contains("(\\")
            || trimmed.contains(".mjs:")
            || trimmed.contains(".cjs:")
            || trimmed.contains(".js:")
            || trimmed.contains(".ts:")
            || trimmed.contains(".tsx:")
            || trimmed.contains("<anonymous>")
            || trimmed.starts_with("at async ")
            || trimmed.starts_with("at Object.")
            || trimmed.starts_with("at Module.")
            || trimmed.starts_with("at Function.")
            || trimmed.starts_with("at new ")
            || trimmed.starts_with("at process")
            || line_col.is_match(trimmed)
        {
            return true;
        }
    }
    false
}

fn is_acp_js_error_property_line(trimmed: &str) -> bool {
    static JS_PROP_RE: OnceLock<Regex> = OnceLock::new();
    let js_prop = JS_PROP_RE.get_or_init(|| {
        Regex::new(
            r"^(?:url|requestBodyValues|statusCode|responseHeaders|responseBody|isRetryable|data|cause|code|errno|syscall|path|expose|headers|\[Symbol\([^\)]+\)\])\s*:",
        )
        .unwrap()
    });
    js_prop.is_match(trimmed)
}

fn is_actionable_acp_error_line(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    let has_error_class = trimmed.contains("AI_APICallError")
        || trimmed.contains("APICallError")
        || trimmed.contains("APIError")
        || trimmed.contains("InvalidRequestError")
        || trimmed.contains("RateLimitError")
        || trimmed.contains("AuthenticationError")
        || trimmed.contains("PermissionDeniedError")
        || trimmed.contains("BadRequestError")
        || trimmed.contains("InternalServerError")
        || trimmed.contains("Error:")
        || trimmed.contains("Exception:")
        || lower.starts_with("error:")
        || lower.starts_with("failed:")
        || lower.starts_with("message:")
        || lower.starts_with("reason:");
    if has_error_class {
        return true;
    }
    trimmed.contains("请求参数")
        || trimmed.contains("无效")
        || trimmed.contains("超限")
        || trimmed.contains("未授权")
        || trimmed.contains("配额")
        || trimmed.contains("限流")
        || trimmed.contains("余额")
        || lower.contains("max_tokens")
        || lower.contains("invalid_request")
        || lower.contains("rate limit")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("insufficient")
        || lower.contains("timed out")
        || lower.contains("refused")
}

fn extract_json_message_from_line(trimmed: &str) -> Option<String> {
    static JSON_MSG_RE: OnceLock<Regex> = OnceLock::new();
    let re = JSON_MSG_RE
        .get_or_init(|| Regex::new(r#"["']message["']\s*:\s*"([^"\\]*(?:\\.[^"\\]*)*)""#).unwrap());
    re.captures(trimmed)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .filter(|s| !s.is_empty())
}

/// A23 & A24: Splits noisy multi-line JS/TS/Python stack traces and numbered source-code frames
/// from upstream ACP error messages so the user sees a concise, deduplicated headline (<= 240
/// UTF-8 characters) while full redacted diagnostics remain in metadata/trace.
pub fn format_concise_acp_error(raw: &str) -> (String, Option<String>) {
    let cleaned = sanitize_acp_diagnostic(raw, MAX_STDERR_RING_BYTES)
        .unwrap_or_else(|| raw.trim().to_string());
    if cleaned.is_empty() {
        return (String::new(), None);
    }

    let mut priority_lines: Vec<String> = Vec::new();
    let mut other_lines: Vec<String> = Vec::new();
    let mut property_lines: Vec<String> = Vec::new();
    let mut stripped = false;

    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_acp_error_code_or_stack_noise(line, trimmed) {
            stripped = true;
            continue;
        }
        if is_acp_js_error_property_line(trimmed) {
            stripped = true;
            property_lines.push(trimmed.to_string());
            continue;
        }
        if is_actionable_acp_error_line(trimmed) {
            push_dedup_acp_segment(&mut priority_lines, trimmed);
        } else {
            push_dedup_acp_segment(&mut other_lines, trimmed);
        }
    }

    let selected: Vec<String> = if !priority_lines.is_empty() {
        if !other_lines.is_empty() {
            stripped = true;
        }
        priority_lines
    } else if let Some(msg) = property_lines
        .iter()
        .find_map(|line| extract_json_message_from_line(line))
    {
        vec![msg]
    } else if !other_lines.is_empty() {
        other_lines
    } else {
        let first = cleaned
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or(&cleaned);
        let (concise, was_trunc) = truncate_utf8_chars(first, MAX_ACP_ERROR_HEADLINE_CHARS);
        let detail = if stripped || was_trunc || cleaned != concise {
            Some(cleaned)
        } else {
            None
        };
        return (concise, detail);
    };

    let joined = selected.join(" | ");
    let (concise, was_trunc) = truncate_utf8_chars(&joined, MAX_ACP_ERROR_HEADLINE_CHARS);
    let detail = if stripped || was_trunc || cleaned != concise {
        Some(cleaned)
    } else {
        None
    };
    (concise, detail)
}

/// A24: Single-pass headline & diagnostic detail composer that keeps base error and sanitized
/// stderr strictly separated until final presentation, deduplicating overlapping segments and
/// enforcing one UTF-8-safe character limit (<= 240 chars).
pub fn compose_acp_error_summary(
    base: Option<&str>,
    stderr: Option<&str>,
    fallback: &str,
) -> (String, Option<String>) {
    let base_raw = base.map(str::trim).filter(|s| !s.is_empty());
    let stderr_raw = stderr.map(str::trim).filter(|s| !s.is_empty());

    let (base_concise, base_detail) = base_raw
        .map(format_concise_acp_error)
        .unwrap_or_else(|| (String::new(), None));
    let (stderr_concise, stderr_detail) = stderr_raw
        .map(format_concise_acp_error)
        .unwrap_or_else(|| (String::new(), None));

    let mut headline = if base_concise.is_empty() {
        fallback.trim().to_string()
    } else {
        base_concise.clone()
    };

    if !stderr_concise.is_empty() {
        let norm_h = normalize_acp_error_dedup_key(&headline);
        let norm_s = normalize_acp_error_dedup_key(&stderr_concise);
        if norm_h.is_empty() || norm_s.contains(&norm_h) {
            headline = stderr_concise.clone();
        } else if !norm_h.contains(&norm_s) {
            let mut extra_parts: Vec<String> = Vec::new();
            for seg in stderr_concise.split(" | ") {
                let norm_seg = normalize_acp_error_dedup_key(seg);
                if !norm_seg.is_empty() && !norm_h.contains(&norm_seg) {
                    push_dedup_acp_segment(&mut extra_parts, seg);
                }
            }
            if !extra_parts.is_empty() {
                headline = format!("{headline}: {}", extra_parts.join(" | "));
            }
        }
    }

    let pre_trunc = headline.clone();
    let (final_headline, was_trunc) = truncate_utf8_chars(&headline, MAX_ACP_ERROR_HEADLINE_CHARS);

    let sanitized_stderr = stderr_raw
        .and_then(|s| sanitize_acp_diagnostic(s, MAX_STDERR_RING_BYTES))
        .filter(|s| !s.is_empty());

    let mut detail_parts: Vec<String> = Vec::new();
    if let Some(bd) = base_detail.filter(|s| !s.is_empty()) {
        detail_parts.push(bd);
    }
    if let Some(ss) = sanitized_stderr {
        let include_stderr = stderr_detail.is_some()
            || ss != final_headline
            || normalize_acp_error_dedup_key(&ss) != normalize_acp_error_dedup_key(&final_headline);
        if include_stderr && !detail_parts.iter().any(|p| p.contains(&ss)) {
            detail_parts.push(ss);
        }
    }
    if detail_parts.is_empty() && was_trunc {
        detail_parts.push(pre_trunc);
    }

    let detail = if detail_parts.is_empty() {
        None
    } else {
        Some(detail_parts.join("\n\n"))
    };

    (final_headline, detail)
}

fn compute_sha256_hex(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn truncate_utf8_suffix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

pub(crate) fn sanitize_acp_diagnostic(raw: &str, max_bytes: usize) -> Option<String> {
    static ANSI_RE: OnceLock<Regex> = OnceLock::new();
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    static KV_SECRET_RE: OnceLock<Regex> = OnceLock::new();
    static TOKEN_PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static JWT_RE: OnceLock<Regex> = OnceLock::new();

    let ansi = ANSI_RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());
    let bearer =
        BEARER_RE.get_or_init(|| Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-+/=]{6,}").unwrap());
    let kv_secret = KV_SECRET_RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|token|client[_-]?secret|secret|password|authorization)(["']?\s*[:=]\s*)(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s,;]+)"#).unwrap()
    });
    let token_prefix = TOKEN_PREFIX_RE.get_or_init(|| {
        Regex::new(r"\b(?:sk-[A-Za-z0-9_\-]{8,}|ghp_[A-Za-z0-9]{10,}|gho_[A-Za-z0-9]{10,}|xox[baprs]-[A-Za-z0-9\-]{10,}|AIza[A-Za-z0-9_\-]{10,}|AKIA[0-9A-Z]{16})\b").unwrap()
    });
    let jwt = JWT_RE.get_or_init(|| {
        Regex::new(r"\beyJ[A-Za-z0-9_\-]{6,}\.eyJ[A-Za-z0-9_\-]{6,}\.[A-Za-z0-9_\-]{6,}\b").unwrap()
    });

    let stripped = ansi.replace_all(raw, "");
    let s1 = bearer.replace_all(&stripped, "${1}[REDACTED]");
    let s2 = kv_secret.replace_all(&s1, "${1}${2}[REDACTED]");
    let s3 = token_prefix.replace_all(&s2, "[REDACTED]");
    let s4 = jwt.replace_all(&s3, "[REDACTED]");
    let cleaned = s4.trim();
    if cleaned.is_empty() {
        return None;
    }
    let truncated = truncate_utf8_prefix(cleaned, max_bytes).trim();
    if truncated.is_empty() {
        None
    } else {
        Some(truncated.to_string())
    }
}

fn format_error_with_stderr(base: &str, stderr_summary: Option<&str>) -> String {
    compose_acp_error_summary(Some(base), stderr_summary, base).0
}

fn parse_negotiated_capabilities(init_val: &Value) -> AcpNegotiatedCapabilities {
    let agent_caps = init_val
        .get("agentCapabilities")
        .or_else(|| init_val.get("capabilities"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let session_caps = agent_caps
        .get("sessionCapabilities")
        .or_else(|| agent_caps.get("session"))
        .unwrap_or(&Value::Null);
    let prompt_caps = agent_caps
        .get("promptCapabilities")
        .or_else(|| agent_caps.get("prompt"))
        .unwrap_or(&Value::Null);
    let lody = agent_caps
        .pointer("/_meta/lody")
        .cloned()
        .filter(Value::is_object);
    let generic_ext = agent_caps
        .get("extensions")
        .or_else(|| init_val.get("extensions"))
        .cloned()
        .filter(Value::is_object);

    let load_session = agent_caps
        .get("loadSession")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || session_caps
            .get("load")
            .is_some_and(|v| v.as_bool() != Some(false) && !v.is_null());
    let fork_session = session_caps
        .get("fork")
        .is_some_and(|v| v.as_bool() != Some(false) && !v.is_null());
    let resume_session = session_caps
        .get("resume")
        .is_some_and(|v| v.as_bool() != Some(false) && !v.is_null());
    let list_sessions = session_caps
        .get("list")
        .is_some_and(|v| v.as_bool() != Some(false) && !v.is_null());
    let close_session = session_caps
        .get("close")
        .is_some_and(|v| v.as_bool() != Some(false) && !v.is_null());

    let prompt_image = prompt_caps
        .get("image")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prompt_audio = prompt_caps
        .get("audio")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prompt_embedded_context = prompt_caps
        .get("embeddedContext")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut extensions_obj = serde_json::Map::new();
    if let Some(Value::Object(map)) = generic_ext.as_ref() {
        for (k, v) in map {
            extensions_obj.insert(k.clone(), v.clone());
        }
    }
    if let Some(Value::Object(map)) = lody.as_ref() {
        for (k, v) in map {
            extensions_obj.insert(k.clone(), v.clone());
        }
    }

    // History capability detection (Lody `_meta.lody.sessionHistory`, or generic `session/history` / `acp/history`)
    let mut history_method: Option<String> = None;
    if let Some(sh) = lody.as_ref().and_then(|l| l.get("sessionHistory"))
        && sh.as_bool() != Some(false)
        && !sh.is_null()
    {
        history_method = Some(
            sh.get("method")
                .and_then(Value::as_str)
                .unwrap_or("_lody/session/history/read")
                .to_string(),
        );
    }
    if history_method.is_none() {
        for candidate in [
            generic_ext.as_ref().and_then(|e| e.get("history")),
            generic_ext.as_ref().and_then(|e| e.get("sessionHistory")),
            session_caps.get("history"),
            agent_caps.get("history"),
        ]
        .into_iter()
        .flatten()
        {
            if candidate.as_bool() == Some(true) {
                history_method = Some("session/history".into());
                break;
            }
            if let Some(s) = candidate.as_str().filter(|s| !s.trim().is_empty()) {
                history_method = Some(s.trim().to_string());
                break;
            }
            if let Some(obj) = candidate.as_object()
                && obj.get("supported").and_then(Value::as_bool) != Some(false)
            {
                let m = obj
                    .get("method")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("session/history");
                history_method = Some(m.to_string());
                break;
            }
        }
    }
    if history_method.is_none()
        && let Some(methods) = agent_caps
            .pointer("/_meta/methods")
            .or_else(|| agent_caps.get("methods"))
            .and_then(Value::as_array)
    {
        for m in methods.iter().filter_map(Value::as_str) {
            if m == "session/history" || m == "acp/history" || m == "_lody/session/history/read" {
                history_method = Some(m.to_string());
                break;
            }
        }
    }
    if history_method.is_some() && !extensions_obj.contains_key("sessionHistory") {
        extensions_obj.insert("sessionHistory".into(), json!({ "version": 1 }));
    }

    // Tasks / subagents capability detection
    let mut tasks_list_method: Option<String> = None;
    let mut tasks_output_method: Option<String> = None;
    let mut tasks_cancel_method: Option<String> = None;

    if let Some(sub) = lody
        .as_ref()
        .and_then(|l| l.get("subagents"))
        .and_then(Value::as_object)
    {
        if sub.get("list").and_then(Value::as_bool) == Some(true) {
            tasks_list_method = Some(
                sub.get("listMethod")
                    .and_then(Value::as_str)
                    .unwrap_or("_lody/subagents/list")
                    .to_string(),
            );
        }
        if sub.get("output").and_then(Value::as_bool) == Some(true) {
            tasks_output_method = Some(
                sub.get("outputMethod")
                    .and_then(Value::as_str)
                    .unwrap_or("_lody/subagents/output")
                    .to_string(),
            );
        }
        if sub.get("cancel").and_then(Value::as_bool) == Some(true) {
            tasks_cancel_method = Some(
                sub.get("cancelMethod")
                    .and_then(Value::as_str)
                    .unwrap_or("_lody/subagents/cancel")
                    .to_string(),
            );
        }
    }
    if tasks_list_method.is_none() && tasks_output_method.is_none() && tasks_cancel_method.is_none()
    {
        for candidate in [
            generic_ext.as_ref().and_then(|e| e.get("tasks")),
            agent_caps.get("tasks"),
        ]
        .into_iter()
        .flatten()
        {
            if candidate.as_bool() == Some(true) {
                tasks_list_method = Some("acp/tasks/list".into());
                tasks_output_method = Some("acp/tasks/control".into());
                tasks_cancel_method = Some("acp/tasks/control".into());
                break;
            }
            if let Some(obj) = candidate.as_object() {
                if obj.get("list").and_then(Value::as_bool) == Some(true) {
                    tasks_list_method = Some(
                        obj.get("listMethod")
                            .and_then(Value::as_str)
                            .unwrap_or("acp/tasks/list")
                            .to_string(),
                    );
                }
                if obj.get("output").and_then(Value::as_bool) == Some(true)
                    || obj.get("control").and_then(Value::as_bool) == Some(true)
                {
                    tasks_output_method = Some(
                        obj.get("outputMethod")
                            .or_else(|| obj.get("controlMethod"))
                            .and_then(Value::as_str)
                            .unwrap_or("acp/tasks/control")
                            .to_string(),
                    );
                }
                if obj.get("cancel").and_then(Value::as_bool) == Some(true)
                    || obj.get("control").and_then(Value::as_bool) == Some(true)
                {
                    tasks_cancel_method = Some(
                        obj.get("cancelMethod")
                            .or_else(|| obj.get("controlMethod"))
                            .and_then(Value::as_str)
                            .unwrap_or("acp/tasks/control")
                            .to_string(),
                    );
                }
                break;
            }
        }
    }

    // Rate limits capability detection
    let mut rate_limits_method: Option<String> = None;
    if let Some(rl) = lody
        .as_ref()
        .and_then(|l| l.get("rateLimits"))
        .and_then(Value::as_object)
        && rl.get("query").and_then(Value::as_bool) == Some(true)
    {
        rate_limits_method = Some(
            rl.get("method")
                .and_then(Value::as_str)
                .unwrap_or("_lody/rate_limits/get")
                .to_string(),
        );
    }
    if rate_limits_method.is_none() {
        for candidate in [
            generic_ext.as_ref().and_then(|e| e.get("rateLimits")),
            agent_caps.get("rateLimits"),
        ]
        .into_iter()
        .flatten()
        {
            if candidate.as_bool() == Some(true) {
                rate_limits_method = Some("acp/rateLimits/get".into());
                break;
            }
            if let Some(obj) = candidate.as_object()
                && obj.get("query").and_then(Value::as_bool).unwrap_or(true)
            {
                rate_limits_method = Some(
                    obj.get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("acp/rateLimits/get")
                        .to_string(),
                );
                break;
            }
        }
    }

    // Goal capability detection
    let mut goal_method: Option<String> = None;
    let mut goal_actions: Vec<String> = Vec::new();
    if let Some(g) = lody
        .as_ref()
        .and_then(|l| l.get("goal"))
        .and_then(Value::as_object)
    {
        let mut actions = HashSet::new();
        for key in ["actions", "controlActions", "promptActions"] {
            if let Some(arr) = g.get(key).and_then(Value::as_array) {
                for a in arr.iter().filter_map(Value::as_str) {
                    actions.insert(a.to_string());
                }
            }
        }
        if !actions.is_empty() {
            goal_method = Some(
                g.get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("_lody/session/goal")
                    .to_string(),
            );
            goal_actions = actions.into_iter().collect();
        }
    }
    if goal_method.is_none() {
        for candidate in [
            generic_ext.as_ref().and_then(|e| e.get("goal")),
            agent_caps.get("goal"),
        ]
        .into_iter()
        .flatten()
        {
            if candidate.as_bool() == Some(true) {
                goal_method = Some("acp/goal/control".into());
                goal_actions = vec![
                    "set".into(),
                    "pause".into(),
                    "resume".into(),
                    "clear".into(),
                ];
                break;
            }
            if let Some(obj) = candidate.as_object() {
                let actions: Vec<String> = obj
                    .get("actions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        vec![
                            "set".into(),
                            "pause".into(),
                            "resume".into(),
                            "clear".into(),
                        ]
                    });
                if !actions.is_empty() {
                    goal_method = Some(
                        obj.get("method")
                            .and_then(Value::as_str)
                            .unwrap_or("acp/goal/control")
                            .to_string(),
                    );
                    goal_actions = actions;
                    break;
                }
            }
        }
    }

    let mcp_caps = agent_caps
        .get("mcpCapabilities")
        .or_else(|| agent_caps.get("mcp"))
        .unwrap_or(&Value::Null);
    let mcp_http = mcp_caps
        .get("http")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mcp_sse = mcp_caps
        .get("sse")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let auth_methods = init_val
        .get("authMethods")
        .and_then(Value::as_array)
        .map(|arr| extract_auth_methods_from_array(arr))
        .unwrap_or_default();

    AcpNegotiatedCapabilities {
        protocol_version: init_val.get("protocolVersion").cloned(),
        agent_info: init_val.get("agentInfo").cloned(),
        load_session,
        fork_session,
        resume_session,
        list_sessions,
        close_session,
        prompt_image,
        prompt_audio,
        prompt_embedded_context,
        mcp_http,
        mcp_sse,
        auth_methods,
        raw_initialize_result: init_val.clone(),
        raw_agent_capabilities: agent_caps,
        extensions: Value::Object(extensions_obj),
        history_method,
        tasks_list_method,
        tasks_output_method,
        tasks_cancel_method,
        rate_limits_method,
        goal_method,
        goal_actions,
    }
}

fn path_to_file_uri(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.starts_with("file://") {
        return trimmed.to_string();
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

fn is_text_mime_type(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.starts_with("text/")
        || matches!(
            lower.as_str(),
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-javascript"
                | "application/typescript"
                | "application/x-yaml"
                | "application/yaml"
                | "application/toml"
                | "application/markdown"
                | "application/sql"
                | "application/x-sh"
                | "application/xhtml+xml"
        )
}

fn strip_data_url_base64(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("data:")
        && let Some((header, body)) = rest.split_once(";base64,")
    {
        let mime = header.trim();
        return (
            if mime.contains('/') { Some(mime) } else { None },
            body.trim(),
        );
    }
    (None, trimmed)
}

fn build_prompt_blocks(
    prompt: &str,
    raw_content: Option<&Value>,
    caps: &AcpNegotiatedCapabilities,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut text = prompt.to_string();
    let mut fallback_text_sections: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    if let Some(raw) = raw_content
        && let Some(files) = raw.get("files").and_then(Value::as_array)
    {
        for f in files {
            let path = f
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| path.and_then(|p| Path::new(p).file_name().and_then(|s| s.to_str())))
                .unwrap_or("attachment");
            let explicit_mime = f
                .get("mimeType")
                .or_else(|| f.get("mime"))
                .or_else(|| f.get("type"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.contains('/'));
            let inferred_mime = explicit_mime
                .map(String::from)
                .or_else(|| path.map(|p| crate::files::detect_mime_type(Path::new(p))))
                .unwrap_or_else(|| crate::files::detect_mime_type(Path::new(name)));
            let mime = inferred_mime.as_str();

            // === 1. Image attachments (A13 desktop MessageFile contract) ===
            if mime.starts_with("image/") {
                if !caps.prompt_image {
                    notes.push(format!(
                            "[Attachment `{name}` ({mime}) omitted: ACP agent does not support image attachments]"
                        ));
                    continue;
                }
                // 1a. Inline `data` or `base64`
                if let Some(inline) = f
                    .get("data")
                    .or_else(|| f.get("base64"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let (data_mime, b64) = strip_data_url_base64(inline);
                    let est_bytes = b64.len() * 3 / 4;
                    if est_bytes > MAX_ACP_IMAGE_BYTES {
                        notes.push(format!(
                                "[Attachment `{name}` ({mime}) omitted: image size exceeds limit ({MAX_ACP_IMAGE_BYTES} bytes)]"
                            ));
                        continue;
                    }
                    blocks.push(json!({
                        "type": "image",
                        "mimeType": data_mime.unwrap_or(mime),
                        "data": b64,
                    }));
                    continue;
                }
                // 1b. Read real bytes from `path` (standard desktop MessageFile!)
                if let Some(file_path) = path {
                    match std::fs::metadata(file_path) {
                        Ok(meta) => {
                            if meta.len() as usize > MAX_ACP_IMAGE_BYTES {
                                notes.push(format!(
                                        "[Attachment `{name}` ({mime}) omitted: file size ({} bytes) exceeds limit ({MAX_ACP_IMAGE_BYTES} bytes)]",
                                        meta.len()
                                    ));
                                continue;
                            }
                            match std::fs::read(file_path) {
                                Ok(bytes) => {
                                    let encoded = base64::Engine::encode(
                                        &base64::engine::general_purpose::STANDARD,
                                        &bytes,
                                    );
                                    blocks.push(json!({
                                        "type": "image",
                                        "mimeType": mime,
                                        "data": encoded,
                                    }));
                                    continue;
                                }
                                Err(err) => {
                                    notes.push(format!(
                                            "[Attachment `{name}` ({mime}) omitted: failed to read file ({err})]"
                                        ));
                                    continue;
                                }
                            }
                        }
                        Err(err) => {
                            // Only fall back to thumbnail if path wasn't provided; if an explicit
                            // path was deleted/missing, report file read failure honestly!
                            notes.push(format!(
                                    "[Attachment `{name}` ({mime}) omitted: failed to read file at `{file_path}` ({err})]"
                                ));
                            continue;
                        }
                    }
                }
                // 1c. Fallback to data-URL `thumbnail` when no path was supplied
                if let Some(thumb) = f
                    .get("thumbnail")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| s.starts_with("data:") && s.contains(";base64,"))
                {
                    let (data_mime, b64) = strip_data_url_base64(thumb);
                    let est_bytes = b64.len() * 3 / 4;
                    if est_bytes > MAX_ACP_IMAGE_BYTES {
                        notes.push(format!(
                                "[Attachment `{name}` ({mime}) omitted: thumbnail size exceeds limit ({MAX_ACP_IMAGE_BYTES} bytes)]"
                            ));
                        continue;
                    }
                    blocks.push(json!({
                        "type": "image",
                        "mimeType": data_mime.unwrap_or(mime),
                        "data": b64,
                    }));
                    continue;
                }
                notes.push(format!(
                        "[Attachment `{name}` ({mime}) omitted: no readable image file path or binary payload available]"
                    ));
                continue;
            }

            // === 2. Audio attachments ===
            if mime.starts_with("audio/") {
                if !caps.prompt_audio {
                    notes.push(format!(
                            "[Attachment `{name}` ({mime}) omitted: ACP agent does not support audio attachments]"
                        ));
                    continue;
                }
                if let Some(inline) = f
                    .get("data")
                    .or_else(|| f.get("base64"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let (data_mime, b64) = strip_data_url_base64(inline);
                    if b64.len() * 3 / 4 > MAX_ACP_IMAGE_BYTES {
                        notes.push(format!(
                                "[Attachment `{name}` ({mime}) omitted: audio size exceeds limit ({MAX_ACP_IMAGE_BYTES} bytes)]"
                            ));
                        continue;
                    }
                    blocks.push(json!({
                        "type": "audio",
                        "mimeType": data_mime.unwrap_or(mime),
                        "data": b64,
                    }));
                    continue;
                }
                if let Some(file_path) = path {
                    match std::fs::metadata(file_path) {
                        Ok(meta) if meta.len() as usize > MAX_ACP_IMAGE_BYTES => {
                            notes.push(format!(
                                    "[Attachment `{name}` ({mime}) omitted: file size ({} bytes) exceeds limit ({MAX_ACP_IMAGE_BYTES} bytes)]",
                                    meta.len()
                                ));
                            continue;
                        }
                        Ok(_) => match std::fs::read(file_path) {
                            Ok(bytes) => {
                                let encoded = base64::Engine::encode(
                                    &base64::engine::general_purpose::STANDARD,
                                    &bytes,
                                );
                                blocks.push(json!({
                                    "type": "audio",
                                    "mimeType": mime,
                                    "data": encoded,
                                }));
                                continue;
                            }
                            Err(err) => {
                                notes.push(format!(
                                        "[Attachment `{name}` ({mime}) omitted: failed to read file ({err})]"
                                    ));
                                continue;
                            }
                        },
                        Err(err) => {
                            notes.push(format!(
                                    "[Attachment `{name}` ({mime}) omitted: failed to read file at `{file_path}` ({err})]"
                                ));
                            continue;
                        }
                    }
                }
                notes.push(format!(
                        "[Attachment `{name}` ({mime}) omitted: no readable audio file path or binary payload available]"
                    ));
                continue;
            }

            // === 3. Text / code / document / embedded context attachments ===
            let inline_content = f.get("content").and_then(Value::as_str);
            let resolved_text: Option<String> = if let Some(txt) = inline_content {
                if txt.len() > MAX_ACP_TEXT_RESOURCE_BYTES {
                    notes.push(format!(
                            "[Attachment `{name}` ({mime}) omitted: text content size ({} bytes) exceeds limit ({MAX_ACP_TEXT_RESOURCE_BYTES} bytes)]",
                            txt.len()
                        ));
                    continue;
                }
                Some(txt.to_string())
            } else if let Some(file_path) = path {
                match std::fs::metadata(file_path) {
                    Ok(meta) => {
                        if meta.len() as usize > MAX_ACP_TEXT_RESOURCE_BYTES {
                            notes.push(format!(
                                    "[Attachment `{name}` ({mime}) omitted: file size ({} bytes) exceeds limit ({MAX_ACP_TEXT_RESOURCE_BYTES} bytes)]",
                                    meta.len()
                                ));
                            continue;
                        }
                        match std::fs::read(file_path) {
                            Ok(bytes) => match String::from_utf8(bytes) {
                                Ok(s) => Some(s),
                                Err(_) => {
                                    match crate::files::extract_document(Path::new(file_path)) {
                                        Ok(extracted) if !extracted.text.trim().is_empty() => {
                                            if extracted.text.len() > MAX_ACP_TEXT_RESOURCE_BYTES {
                                                notes.push(format!(
                                                    "[Attachment `{name}` ({mime}) omitted: extracted text exceeds limit ({MAX_ACP_TEXT_RESOURCE_BYTES} bytes)]"
                                                ));
                                                continue;
                                            }
                                            Some(extracted.text)
                                        }
                                        _ => {
                                            notes.push(format!(
                                                "[Attachment `{name}` ({mime}) omitted: binary file format is not supported as ACP text resource]"
                                            ));
                                            continue;
                                        }
                                    }
                                }
                            },
                            Err(err) => {
                                notes.push(format!(
                                        "[Attachment `{name}` ({mime}) omitted: failed to read file ({err})]"
                                    ));
                                continue;
                            }
                        }
                    }
                    Err(err) => {
                        notes.push(format!(
                                "[Attachment `{name}` ({mime}) omitted: failed to read file at `{file_path}` ({err})]"
                            ));
                        continue;
                    }
                }
            } else if is_text_mime_type(mime) {
                notes.push(format!(
                        "[Attachment `{name}` ({mime}) omitted: no readable file path or text content available]"
                    ));
                continue;
            } else {
                notes.push(format!(
                    "[Attachment `{name}` ({mime}) omitted: unsupported binary attachment type]"
                ));
                continue;
            };

            if let Some(body) = resolved_text {
                let eff_mime = if mime == "application/octet-stream" {
                    "text/plain"
                } else {
                    mime
                };
                if caps.prompt_embedded_context {
                    let uri = path
                        .map(path_to_file_uri)
                        .unwrap_or_else(|| path_to_file_uri(name));
                    blocks.push(json!({
                        "type": "resource",
                        "resource": {
                            "uri": uri,
                            "mimeType": eff_mime,
                            "text": body,
                        }
                    }));
                } else {
                    fallback_text_sections
                        .push(format!("[Attached file `{name}` ({eff_mime})]\n{body}"));
                }
            }
        }
    }

    if !fallback_text_sections.is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&fallback_text_sections.join("\n\n"));
    }
    if !notes.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&notes.join("\n"));
    }

    blocks.insert(0, json!({ "type": "text", "text": text }));
    blocks
}

fn extract_result_fallback_text(res: &Value) -> Option<String> {
    if let Some(txt) = res.get("text").and_then(Value::as_str)
        && !txt.is_empty()
    {
        return Some(txt.to_string());
    }
    if let Some(txt) = res.pointer("/content/text").and_then(Value::as_str)
        && !txt.is_empty()
    {
        return Some(txt.to_string());
    }
    if let Some(arr) = res.get("content").and_then(Value::as_array) {
        let joined: String = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn classify_prompt_outcome(
    rpc_res: Result<Value, AcpRpcError>,
    mut accumulated: String,
    on_chunk: Option<&AcpChunkCallback>,
    on_event: Option<&AcpEventCallback>,
    stderr_summary: Option<String>,
    remote_session_id: String,
    resumed: bool,
    resume_notice: Option<String>,
) -> AcpPromptOutcome {
    match rpc_res {
        Ok(res) => {
            if accumulated.is_empty()
                && let Some(fallback) = extract_result_fallback_text(&res)
            {
                if let Some(cb) = on_chunk {
                    cb(&fallback);
                }
                if let Some(ev_cb) = on_event {
                    ev_cb(AcpSessionEvent::MessageChunk {
                        text: fallback.clone(),
                    });
                }
                accumulated.push_str(&fallback);
            }
            let raw_stop = res
                .get("stopReason")
                .or_else(|| res.get("stop_reason"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("end_turn");
            let res_detail = res
                .get("error")
                .or_else(|| res.get("message"))
                .or_else(|| res.get("reason"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);

            match raw_stop {
                "end_turn" => AcpPromptOutcome {
                    text: accumulated,
                    stop_reason: "end_turn".into(),
                    status: AcpPromptStatus::Completed,
                    error: None,
                    stderr_summary,
                    diagnostic_detail: None,
                    remote_session_id,
                    resumed,
                    resume_notice,
                },
                "max_tokens" | "max_turn_requests" => {
                    if !accumulated.trim().is_empty() {
                        AcpPromptOutcome {
                            text: accumulated,
                            stop_reason: raw_stop.into(),
                            status: AcpPromptStatus::Completed,
                            error: None,
                            stderr_summary,
                            diagnostic_detail: None,
                            remote_session_id,
                            resumed,
                            resume_notice,
                        }
                    } else {
                        let base = res_detail.unwrap_or_else(|| {
                            format!("ACP prompt stopped with `{raw_stop}` and produced no text")
                        });
                        let (err, detail) = compose_acp_error_summary(
                            Some(&base),
                            stderr_summary.as_deref(),
                            &base,
                        );
                        AcpPromptOutcome {
                            text: accumulated,
                            stop_reason: raw_stop.into(),
                            status: AcpPromptStatus::Error,
                            error: Some(err),
                            stderr_summary,
                            diagnostic_detail: detail,
                            remote_session_id,
                            resumed,
                            resume_notice,
                        }
                    }
                }
                "refusal" | "refused" => {
                    let base = res_detail.unwrap_or_else(|| "ACP agent refused the prompt".into());
                    let (err, detail) =
                        compose_acp_error_summary(Some(&base), stderr_summary.as_deref(), &base);
                    AcpPromptOutcome {
                        text: accumulated,
                        stop_reason: "refusal".into(),
                        status: AcpPromptStatus::Refused,
                        error: Some(err),
                        stderr_summary,
                        diagnostic_detail: detail,
                        remote_session_id,
                        resumed,
                        resume_notice,
                    }
                }
                "cancelled" | "canceled" => {
                    let base = res_detail.unwrap_or_else(|| "ACP prompt was cancelled".into());
                    let (err, detail) =
                        compose_acp_error_summary(Some(&base), stderr_summary.as_deref(), &base);
                    AcpPromptOutcome {
                        text: accumulated,
                        stop_reason: "cancelled".into(),
                        status: AcpPromptStatus::Cancelled,
                        error: Some(err),
                        stderr_summary,
                        diagnostic_detail: detail,
                        remote_session_id,
                        resumed,
                        resume_notice,
                    }
                }
                other => {
                    let base = res_detail.unwrap_or_else(|| {
                        format!("ACP prompt terminated with stopReason `{other}`")
                    });
                    let (err, detail) =
                        compose_acp_error_summary(Some(&base), stderr_summary.as_deref(), &base);
                    AcpPromptOutcome {
                        text: accumulated,
                        stop_reason: other.into(),
                        status: AcpPromptStatus::Error,
                        error: Some(err),
                        stderr_summary,
                        diagnostic_detail: detail,
                        remote_session_id,
                        resumed,
                        resume_notice,
                    }
                }
            }
        }
        Err(AcpRpcError::Cancelled) => {
            let base = "ACP prompt was cancelled";
            let (err, detail) =
                compose_acp_error_summary(Some(base), stderr_summary.as_deref(), base);
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "cancelled".into(),
                status: AcpPromptStatus::Cancelled,
                error: Some(err),
                stderr_summary,
                diagnostic_detail: detail,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
        Err(AcpRpcError::Timeout(id)) => {
            let base = format!("ACP JSON-RPC request {id} timed out");
            let (err, detail) =
                compose_acp_error_summary(Some(&base), stderr_summary.as_deref(), &base);
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "timeout".into(),
                status: AcpPromptStatus::Error,
                error: Some(err),
                stderr_summary,
                diagnostic_detail: detail,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
        Err(AcpRpcError::Eof) => {
            let base = "ACP agent closed stdout unexpectedly";
            let (err, detail) =
                compose_acp_error_summary(Some(base), stderr_summary.as_deref(), base);
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "eof".into(),
                status: AcpPromptStatus::Error,
                error: Some(err),
                stderr_summary,
                diagnostic_detail: detail,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
        Err(rpc_err) => {
            let raw_msg = rpc_err.message();
            let base = if raw_msg.trim().is_empty() {
                "ACP JSON-RPC error".to_string()
            } else {
                raw_msg
            };
            let (err, detail) = compose_acp_error_summary(
                Some(&base),
                stderr_summary.as_deref(),
                "ACP JSON-RPC error",
            );
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "error".into(),
                status: AcpPromptStatus::Error,
                error: Some(err),
                stderr_summary,
                diagnostic_detail: detail,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
    }
}

fn parse_permission_prompt(
    local_session_id: &str,
    remote_session_id: &str,
    agent_id: &str,
    request_id: Value,
    params: &Value,
) -> AcpPermissionPrompt {
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let tool_call_id = tool_call
        .get("toolCallId")
        .or_else(|| tool_call.get("id"))
        .or_else(|| params.get("toolCallId"))
        .and_then(Value::as_str)
        .unwrap_or("unknown-tool-call")
        .to_string();
    let title = tool_call
        .get("title")
        .or_else(|| params.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tool_call_id)
        .to_string();
    let kind = tool_call
        .get("kind")
        .or_else(|| params.get("kind"))
        .and_then(Value::as_str)
        .map(String::from);
    let raw_input = tool_call
        .get("rawInput")
        .or_else(|| params.get("rawInput"))
        .cloned();
    let command = raw_input
        .as_ref()
        .and_then(|v| v.get("command"))
        .or_else(|| params.get("command"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let locations = tool_call
        .get("locations")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|loc| {
                    loc.get("path")
                        .and_then(Value::as_str)
                        .or_else(|| loc.as_str())
                        .map(String::from)
                })
                .collect()
        })
        .unwrap_or_default();
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| {
                    let option_id = opt
                        .get("optionId")
                        .or_else(|| opt.get("id"))
                        .and_then(Value::as_str)?
                        .to_string();
                    let kind = opt
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = opt
                        .get("name")
                        .or_else(|| opt.get("label"))
                        .and_then(Value::as_str)
                        .unwrap_or(&option_id)
                        .to_string();
                    Some(AcpPermissionOption {
                        option_id,
                        kind,
                        name,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    AcpPermissionPrompt {
        local_session_id: local_session_id.to_string(),
        remote_session_id: params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or(remote_session_id)
            .to_string(),
        agent_id: agent_id.to_string(),
        request_id,
        tool_call_id,
        title,
        kind,
        command,
        raw_input,
        content: match tool_call.get("content") {
            Some(Value::Array(parts)) => parts.clone(),
            None | Some(Value::Null) => Vec::new(),
            // Malformed content must still prevent a partial remote approval.
            Some(_) => vec![Value::Null],
        },
        locations,
        options,
    }
}

impl AcpPermissionPrompt {
    // ACP can supply the entire edit as toolCall.content, independently of rawInput.
    // Only project user-facing text. Never copy media or extension metadata into a prompt.
    pub(crate) fn display_arguments(&self) -> (String, bool) {
        let raw = self
            .raw_input
            .as_ref()
            .filter(|v| !v.is_null())
            .cloned()
            .or_else(|| self.command.as_ref().map(|cmd| json!({"command": cmd})))
            .unwrap_or_else(|| json!({}));
        if self.content.is_empty() {
            return (raw.to_string(), false);
        }
        let mut omitted = false;
        let mut parts = Vec::new();
        for part in &self.content {
            let block = &part["content"];
            let detail = match part["type"].as_str() {
                Some("diff")
                    if part["path"].as_str().is_some_and(|p| !p.trim().is_empty())
                        && (part["oldText"].is_null() || part["oldText"].is_string())
                        && part["newText"].is_string() =>
                {
                    json!({
                        "type":"diff", "path":part["path"],
                        "oldText":part["oldText"], "newText":part["newText"]
                    })
                }
                Some("content") if block["type"] == "text" && block["text"].is_string() => {
                    json!({"type":"text","text":block["text"]})
                }
                _ => {
                    omitted = true;
                    json!({"omitted":true})
                }
            };
            parts.push(detail);
        }
        (json!({"rawInput":raw,"content":parts}).to_string(), omitted)
    }
}

impl AcpPermissionDecision {
    pub(crate) fn resolve<'a>(
        &self,
        options: &'a [AcpPermissionOption],
    ) -> Option<&'a AcpPermissionOption> {
        let mut matching = options.iter().filter(|o| match self {
            Self::Selected { option_id } => o.option_id == *option_id,
            Self::AllowOnce => o.kind == "allow_once",
            Self::AllowAlways => o.kind == "allow_always",
            Self::RejectOnce => o.kind == "reject_once",
            Self::RejectAlways => o.kind == "reject_always",
            Self::Cancelled | Self::Error { .. } => false,
        });
        let option = matching.next()?;
        // A kind is only a hint. A generic choice must identify exactly one option,
        // and an explicit choice must still identify exactly one permission scope.
        if matching.next().is_some()
            || option.option_id.trim().is_empty()
            || options
                .iter()
                .filter(|o| o.option_id == option.option_id)
                .count()
                != 1
        {
            return None;
        }
        Some(option)
    }
}

fn build_permission_rpc_response(
    request_id: &Value,
    options: &[AcpPermissionOption],
    decision: AcpPermissionDecision,
) -> Value {
    if let AcpPermissionDecision::Error { code, message } = decision {
        return json!({"jsonrpc":"2.0", "id":request_id, "error":{"code":code, "message":message}});
    }
    let outcome = match decision.resolve(options) {
        Some(opt) => json!({"outcome":"selected", "optionId":opt.option_id}),
        None => json!({"outcome":"cancelled"}),
    };
    json!({"jsonrpc":"2.0", "id":request_id, "result":{"outcome":outcome}})
}

fn normalize_history_entries(raw_entries: &[Value], offset: usize) -> Result<Vec<Value>, String> {
    let mut out = Vec::with_capacity(raw_entries.len());
    for (i, item) in raw_entries.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!(
                "ACP history entry #{} is not an object",
                offset + i
            ));
        };
        let raw_role = obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("assistant")
            .trim()
            .to_ascii_lowercase();
        let role = match raw_role.as_str() {
            "user" => "user",
            "assistant" | "model" | "agent" => "assistant",
            _ => continue,
        };
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| {
                obj.get("content").and_then(|c| {
                    if let Some(s) = c.as_str() {
                        Some(s.to_string())
                    } else if let Some(arr) = c.as_array() {
                        let s: String = arr
                            .iter()
                            .filter_map(|p| p.get("text").and_then(Value::as_str))
                            .collect();
                        Some(s)
                    } else {
                        c.get("text").and_then(Value::as_str).map(String::from)
                    }
                })
            })
            .unwrap_or_default();
        let blocks = obj
            .get("blocks")
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or_else(|| json!([]));
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("hist-{}", offset + i));
        let mut entry = json!({
            "id": id,
            "role": role,
            "text": text,
            "blocks": blocks,
        });
        if let Some(turn_id) = obj
            .get("turnId")
            .or_else(|| obj.get("turn_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            entry["turnId"] = json!(turn_id);
        }
        out.push(entry);
    }
    Ok(out)
}

fn build_history_entries_from_replay(updates: &[Value], offset: usize) -> Vec<Value> {
    let mut entries: Vec<Value> = Vec::new();
    let mut cur_role: Option<&str> = None;
    let mut cur_turn_id: Option<String> = None;
    let mut cur_text = String::new();

    let flush = |entries: &mut Vec<Value>,
                 cur_role: &mut Option<&str>,
                 cur_turn_id: &mut Option<String>,
                 cur_text: &mut String| {
        if let Some(role) = cur_role.take() {
            if !cur_text.is_empty() {
                let mut e = json!({
                    "id": format!("replay-{}", offset + entries.len()),
                    "role": role,
                    "text": std::mem::take(cur_text),
                    "blocks": [],
                });
                if let Some(tid) = cur_turn_id.take() {
                    e["turnId"] = json!(tid);
                }
                entries.push(e);
            } else {
                cur_text.clear();
                *cur_turn_id = None;
            }
        }
    };

    for params in updates {
        let update = params.get("update").unwrap_or(&Value::Null);
        if update
            .pointer("/_meta/lody/task/skipTranscript")
            .and_then(Value::as_bool)
            == Some(true)
        {
            continue;
        }
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        let next_role = match kind {
            "user_message_chunk" => Some("user"),
            "agent_message_chunk" => Some("assistant"),
            _ => None,
        };
        let Some(next_role) = next_role else {
            continue;
        };
        let turn_id = update
            .pointer("/_meta/lody/turnId")
            .and_then(Value::as_str)
            .map(String::from);
        let turn_changed = match (&cur_turn_id, &turn_id) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        };
        if cur_role.is_some() && (cur_role != Some(next_role) || turn_changed) {
            flush(&mut entries, &mut cur_role, &mut cur_turn_id, &mut cur_text);
        }
        cur_role = Some(next_role);
        if turn_id.is_some() {
            cur_turn_id = turn_id;
        }
        if let Some(txt) = update
            .pointer("/content/text")
            .or_else(|| update.get("text"))
            .and_then(Value::as_str)
        {
            cur_text.push_str(txt);
        }
    }
    flush(&mut entries, &mut cur_role, &mut cur_turn_id, &mut cur_text);
    entries
}

fn next_monotonic_ms(clock: &AtomicI64) -> i64 {
    let now = now_ms();
    loop {
        let prev = clock.load(Ordering::SeqCst);
        let next = if now > prev { now } else { prev + 1 };
        if clock
            .compare_exchange(prev, next, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return next;
        }
    }
}

/// A16: Resolves an explicit terminal login command from ACP `terminal-auth` metadata or
/// known built-in CLI auth subcommands. NEVER reuses the normal stdio ACP agent launch command!
fn build_terminal_auth_command(
    agent_id: &str,
    _method_id: &str,
    method_obj: &Value,
    tools: &ToolsAndToolchainsService,
) -> Option<(String, Vec<String>, HashMap<String, String>)> {
    if let Some(ta) = method_obj
        .pointer("/_meta/terminal-auth")
        .or_else(|| method_obj.pointer("/_meta/terminalAuth"))
        .and_then(Value::as_object)
        && let Some(cmd) = ta
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        let args: Vec<String> = ta
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let mut env = HashMap::new();
        if let Some(em) = ta.get("env").and_then(Value::as_object) {
            for (k, v) in em {
                if let Some(s) = v.as_str() {
                    env.insert(k.clone(), s.to_string());
                }
            }
        }
        return Some((tools.rewrite_command(cmd), args, env));
    }
    match agent_id {
        "claude-acp" => tools.resolve_command_binary("claude").map(|b| {
            (
                b.display().to_string(),
                vec!["login".into()],
                HashMap::new(),
            )
        }),
        "codex-acp" => tools.resolve_command_binary("codex").map(|b| {
            (
                b.display().to_string(),
                vec!["login".into()],
                HashMap::new(),
            )
        }),
        "gemini" => tools.resolve_command_binary("gemini").map(|b| {
            (
                b.display().to_string(),
                vec!["auth".into(), "login".into()],
                HashMap::new(),
            )
        }),
        "dim" | "dim-acp" => tools.resolve_command_binary("dim").map(|b| {
            (
                b.display().to_string(),
                vec!["acp".into(), "--auth-setup".into()],
                HashMap::new(),
            )
        }),
        _ => None,
    }
}

fn matches_remote_session_id(params: &Value, expected_remote_sid: &str) -> bool {
    if expected_remote_sid.is_empty() {
        return true;
    }
    let incoming = params
        .get("sessionId")
        .or_else(|| params.get("session_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match incoming {
        Some(sid) => sid == expected_remote_sid,
        None => true,
    }
}

fn extract_update_text(update: &Value) -> Option<String> {
    if let Some(txt) = update
        .pointer("/content/text")
        .or_else(|| update.get("text"))
        .and_then(Value::as_str)
    {
        return Some(txt.to_string());
    }
    if let Some(arr) = update.get("content").and_then(Value::as_array) {
        let joined: String = arr
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

fn normalize_acp_available_commands(update: &Value) -> Vec<Value> {
    let Some(arr) = update
        .get("availableCommands")
        .or_else(|| update.get("commands"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let hint = item
            .pointer("/input/hint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let input_val = match hint {
            Some(h) => json!({ "hint": h }),
            None => Value::Null,
        };
        out.push(json!({
            "name": name,
            "description": description,
            "input": input_val,
        }));
    }
    out
}

fn normalize_select_options(raw_options: &Value) -> Vec<Value> {
    let Some(arr) = raw_options.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        if let Some(group_id) = entry.get("group").and_then(Value::as_str) {
            let group_label = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(group_id);
            if let Some(sub) = entry.get("options").and_then(Value::as_array) {
                for opt in sub {
                    let Some(val) = opt.get("value").and_then(Value::as_str) else {
                        continue;
                    };
                    let label = opt
                        .get("name")
                        .or_else(|| opt.get("label"))
                        .and_then(Value::as_str)
                        .unwrap_or(val);
                    let desc = opt.get("description").and_then(Value::as_str);
                    out.push(json!({
                        "value": val,
                        "label": label,
                        "description": desc,
                        "groupId": group_id,
                        "groupLabel": group_label,
                    }));
                }
            }
        } else if let Some(val) = entry.get("value").and_then(Value::as_str) {
            let label = entry
                .get("name")
                .or_else(|| entry.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(val);
            let desc = entry.get("description").and_then(Value::as_str);
            out.push(json!({
                "value": val,
                "label": label,
                "description": desc,
                "groupId": Value::Null,
                "groupLabel": Value::Null,
            }));
        }
    }
    out
}

fn normalize_acp_config_state(payload: &Value) -> Option<Value> {
    if let Some(raw_opts) = payload.get("configOptions").and_then(Value::as_array) {
        let mut normalized = Vec::with_capacity(raw_opts.len());
        for opt in raw_opts {
            let Some(id) = opt
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let label = opt
                .get("name")
                .or_else(|| opt.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id);
            let desc = opt.get("description").and_then(Value::as_str);
            let category = opt.get("category").and_then(Value::as_str);
            let opt_type = opt.get("type").and_then(Value::as_str).unwrap_or("select");
            if opt_type == "boolean" {
                let current_val = opt
                    .get("currentValue")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                normalized.push(json!({
                    "id": id,
                    "label": label,
                    "description": desc,
                    "type": "boolean",
                    "category": category,
                    "currentValue": current_val,
                }));
            } else {
                let select_opts = opt
                    .get("options")
                    .map(normalize_select_options)
                    .unwrap_or_default();
                let current_val = opt
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or_else(|| {
                        select_opts
                            .first()
                            .and_then(|o| o.get("value").and_then(Value::as_str))
                            .map(String::from)
                    })
                    .unwrap_or_default();
                normalized.push(json!({
                    "id": id,
                    "label": label,
                    "description": desc,
                    "type": "select",
                    "category": category,
                    "currentValue": current_val,
                    "options": select_opts,
                }));
            }
        }
        return Some(json!({
            "source": "configOptions",
            "options": normalized,
        }));
    }

    let mut legacy_options = Vec::new();
    if let Some(models) = payload.get("models").and_then(Value::as_object)
        && let Some(avail) = models.get("availableModels").and_then(Value::as_array)
        && !avail.is_empty()
    {
        let opts: Vec<Value> = avail
            .iter()
            .filter_map(|m| {
                let mid = m
                    .get("modelId")
                    .or_else(|| m.get("id"))
                    .and_then(Value::as_str)?;
                let name = m.get("name").and_then(Value::as_str).unwrap_or(mid);
                let desc = m.get("description").and_then(Value::as_str);
                Some(json!({
                    "value": mid,
                    "label": name,
                    "description": desc,
                    "groupId": Value::Null,
                    "groupLabel": Value::Null,
                }))
            })
            .collect();
        let cur = models
            .get("currentModelId")
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                opts.first()
                    .and_then(|o| o.get("value").and_then(Value::as_str))
                    .unwrap_or("")
            });
        legacy_options.push(json!({
            "id": LEGACY_MODEL_CONFIG_ID,
            "label": "Model",
            "description": Value::Null,
            "type": "select",
            "category": "model",
            "currentValue": cur,
            "options": opts,
        }));
    }
    if let Some(modes) = payload.get("modes").and_then(Value::as_object)
        && let Some(avail) = modes.get("availableModes").and_then(Value::as_array)
        && !avail.is_empty()
    {
        let opts: Vec<Value> = avail
            .iter()
            .filter_map(|m| {
                let mid = m.get("id").and_then(Value::as_str)?;
                let name = m.get("name").and_then(Value::as_str).unwrap_or(mid);
                let desc = m.get("description").and_then(Value::as_str);
                Some(json!({
                    "value": mid,
                    "label": name,
                    "description": desc,
                    "groupId": Value::Null,
                    "groupLabel": Value::Null,
                }))
            })
            .collect();
        let cur = modes
            .get("currentModeId")
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                opts.first()
                    .and_then(|o| o.get("value").and_then(Value::as_str))
                    .unwrap_or("")
            });
        legacy_options.push(json!({
            "id": LEGACY_MODE_CONFIG_ID,
            "label": "Mode",
            "description": Value::Null,
            "type": "select",
            "category": "mode",
            "currentValue": cur,
            "options": opts,
        }));
    }
    if !legacy_options.is_empty() {
        return Some(json!({
            "source": "legacy",
            "options": legacy_options,
        }));
    }
    None
}

fn capture_session_metadata_update(
    params: &Value,
    cached_config: Option<&Value>,
    config_state: &mut Option<Value>,
    commands: &mut Option<Vec<Value>>,
) {
    let update = params.get("update").unwrap_or(&Value::Null);
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "available_commands_update" => {
            *commands = Some(normalize_acp_available_commands(update));
        }
        "config_option_update" => {
            if let Some(cs) = normalize_acp_config_state(update) {
                *config_state = Some(cs);
            }
        }
        "current_mode_update" => {
            if let Some(mid) = update
                .get("currentModeId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                // A silent load is still unconfirmed. Only an actual notification
                // may reuse cached option definitions to describe the reported mode.
                if let Some(cur) = config_state
                    .as_ref()
                    .or(cached_config)
                    .filter(|v| v.is_object())
                {
                    *config_state = Some(update_config_state_mode_value(cur, mid));
                }
            }
        }
        _ => {}
    }
}

fn config_option_category<'a>(state: &'a Value, config_id: &str) -> Option<&'a str> {
    state
        .get("options")
        .and_then(Value::as_array)?
        .iter()
        .find(|o| o.get("id").and_then(Value::as_str) == Some(config_id))
        .and_then(|o| o.get("category").and_then(Value::as_str))
}

fn update_config_state_option_value(state: &Value, config_id: &str, value: &Value) -> Value {
    let mut next = state.clone();
    if let Some(opts) = next.get_mut("options").and_then(Value::as_array_mut) {
        for opt in opts {
            if opt.get("id").and_then(Value::as_str) == Some(config_id) {
                opt["currentValue"] = value.clone();
            }
        }
    }
    next
}

fn update_config_state_mode_value(state: &Value, mode_id: &str) -> Value {
    let mut next = state.clone();
    if let Some(opts) = next.get_mut("options").and_then(Value::as_array_mut) {
        for opt in opts {
            let is_mode = opt.get("id").and_then(Value::as_str) == Some(LEGACY_MODE_CONFIG_ID)
                || opt.get("category").and_then(Value::as_str) == Some("mode")
                || opt.get("id").and_then(Value::as_str) == Some("mode");
            if is_mode {
                opt["currentValue"] = json!(mode_id);
            }
        }
    }
    next
}

fn mode_option(config_state: &Value) -> Option<&Value> {
    config_state.get("options")?.as_array()?.iter().find(|o| {
        o.get("id").and_then(Value::as_str) == Some(LEGACY_MODE_CONFIG_ID)
            || o.get("category").and_then(Value::as_str) == Some("mode")
            || o.get("id").and_then(Value::as_str) == Some("mode")
    })
}

fn extract_mode_event_payload(config_state: &Value) -> Option<(String, Vec<Value>)> {
    let mode_opt = mode_option(config_state)?;
    let current = mode_opt
        .get("currentValue")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let available: Vec<Value> = mode_opt
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let id = entry.get("value").and_then(Value::as_str)?;
                    let name = entry.get("label").and_then(Value::as_str).unwrap_or(id);
                    let desc = entry
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    Some(json!({ "id": id, "name": name, "description": desc }))
                })
                .collect()
        })
        .unwrap_or_default();
    if current.is_empty() && available.is_empty() {
        return None;
    }
    Some((current, available))
}

fn convert_mcp_config_to_acp(
    server_name: &str,
    cfg: &Value,
    caps: &AcpNegotiatedCapabilities,
) -> Option<Value> {
    let stype = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
    match stype {
        "inmemory" => None,
        "stdio" => {
            let cmd = cfg
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let args: Vec<String> = cfg
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let mut env_arr = Vec::new();
            if let Some(env_map) = cfg
                .get("env")
                .or_else(|| cfg.get("environment"))
                .and_then(Value::as_object)
            {
                for (k, v) in env_map {
                    let key = k.trim();
                    if key.is_empty() {
                        continue;
                    }
                    let val_str = v
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string());
                    env_arr.push(json!({ "name": key, "value": val_str }));
                }
            }
            Some(json!({
                "name": server_name,
                "command": cmd,
                "args": args,
                "env": env_arr,
            }))
        }
        "http" | "sse" => {
            if (stype == "http" && !caps.mcp_http) || (stype == "sse" && !caps.mcp_sse) {
                return None;
            }
            let url = cfg
                .get("baseUrl")
                .or_else(|| cfg.get("url"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let mut headers_arr = Vec::new();
            if let Some(hmap) = cfg
                .get("customHeaders")
                .or_else(|| cfg.get("headers"))
                .and_then(Value::as_object)
            {
                for (k, v) in hmap {
                    let key = k.trim();
                    if key.is_empty() {
                        continue;
                    }
                    let val_str = v
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string());
                    headers_arr.push(json!({ "name": key, "value": val_str }));
                }
            }
            Some(json!({
                "type": stype,
                "name": server_name,
                "url": url,
                "headers": headers_arr,
            }))
        }
        _ => None,
    }
}

/// Safe log/debug summary for MCP servers that NEVER exposes raw `env` or `headers` values!
fn summarize_mcp_servers_for_log(servers: &[Value]) -> Vec<Value> {
    servers
        .iter()
        .map(|s| {
            let name = s.get("name").and_then(Value::as_str).unwrap_or("");
            let transport = s.get("type").and_then(Value::as_str).unwrap_or("stdio");
            let env_keys: Vec<&str> = s
                .get("env")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e.get("name").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            let header_keys: Vec<&str> = s
                .get("headers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e.get("name").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "name": name,
                "type": transport,
                "envKeys": env_keys,
                "headerKeys": header_keys,
            })
        })
        .collect()
}

struct ParsedElicitation {
    request_id: String,
    elicitation_id: Option<String>,
    requested_schema: Option<Value>,
    view: Value,
}

fn parse_elicitation_schema_fields(schema: &Value) -> Result<Vec<Value>, (i64, String)> {
    let props = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            (
                -32602,
                "Elicitation requestedSchema missing properties object".into(),
            )
        })?;
    if props.len() > 64 {
        return Err((-32602, "Too many elicitation fields".into()));
    }
    let required_set: HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut fields = Vec::with_capacity(props.len());
    for (name, prop) in props {
        let Some(pobj) = prop.as_object() else {
            continue;
        };
        let raw_type = pobj.get("type").and_then(Value::as_str).unwrap_or("string");
        let title = pobj.get("title").and_then(Value::as_str).unwrap_or(name);
        let desc = pobj.get("description").and_then(Value::as_str);
        let required = required_set.contains(name.as_str());

        let (field_type, options) = match raw_type {
            "boolean" => ("boolean", None),
            "number" => ("number", None),
            "integer" => ("integer", None),
            "array" => {
                let items = pobj.get("items").unwrap_or(&Value::Null);
                let opts = extract_schema_options(items);
                ("multi-select", opts)
            }
            "string" => {
                if let Some(opts) = extract_schema_options(prop) {
                    ("single-select", Some(opts))
                } else {
                    ("string", None)
                }
            }
            other => {
                return Err((
                    -32602,
                    format!("Unsupported elicitation field type `{other}`"),
                ));
            }
        };

        let mut f = json!({
            "name": name,
            "title": title,
            "type": field_type,
            "required": required,
        });
        if let Some(d) = desc {
            f["description"] = json!(d);
        }
        if let Some(opts) = options {
            f["options"] = Value::Array(opts);
        }
        if let Some(def) = pobj.get("default") {
            f["defaultValue"] = def.clone();
        }
        if let Some(fmt) = pobj
            .get("format")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "date" | "date-time" | "email" | "uri"))
        {
            f["format"] = json!(fmt);
        }
        for num_key in [
            "minLength",
            "maxLength",
            "minimum",
            "maximum",
            "minItems",
            "maxItems",
        ] {
            if let Some(v) = pobj.get(num_key).filter(|v| v.is_number()) {
                f[num_key] = v.clone();
            }
        }
        fields.push(f);
    }
    Ok(fields)
}

fn extract_schema_options(schema: &Value) -> Option<Vec<Value>> {
    if let Some(arr) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))
        .and_then(Value::as_array)
    {
        let opts: Vec<Value> = arr
            .iter()
            .filter_map(|item| {
                let val = item.get("const").and_then(Value::as_str)?;
                let title = item.get("title").and_then(Value::as_str).unwrap_or(val);
                let mut o = json!({ "value": val, "title": title });
                if let Some(d) = item.get("description").and_then(Value::as_str) {
                    o["description"] = json!(d);
                }
                Some(o)
            })
            .collect();
        if !opts.is_empty() {
            return Some(opts);
        }
    }
    if let Some(arr) = schema.get("enum").and_then(Value::as_array) {
        let names = schema.get("enumNames").and_then(Value::as_array);
        let opts: Vec<Value> = arr
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let val = item.as_str()?;
                let title = names
                    .and_then(|n| n.get(i))
                    .and_then(Value::as_str)
                    .unwrap_or(val);
                Some(json!({ "value": val, "title": title }))
            })
            .collect();
        if !opts.is_empty() {
            return Some(opts);
        }
    }
    None
}

fn parse_incoming_elicitation(
    req: &AcpElicitationRequest,
) -> Result<ParsedElicitation, (i64, String)> {
    let params = &req.params;
    let mode = params
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            if params.get("url").and_then(Value::as_str).is_some()
                && params.get("requestedSchema").is_none()
            {
                "url"
            } else {
                "form"
            }
        });
    if mode != "form" && mode != "url" {
        return Err((-32602, format!("Unsupported elicitation mode `{mode}`")));
    }

    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Agent requested input")
        .to_string();
    let requested_schema = params.get("requestedSchema").cloned();
    let fields = if mode == "form" {
        let Some(ref schema) = requested_schema else {
            return Err((-32602, "Form elicitation requires requestedSchema".into()));
        };
        parse_elicitation_schema_fields(schema)?
    } else {
        Vec::new()
    };

    let url = if mode == "url" {
        let raw_url = params
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or_else(|| (-32602, "URL elicitation requires url".into()))?;
        let parsed = url::Url::parse(raw_url)
            .map_err(|_| (-32602, "Invalid elicitation URL".to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || raw_url.len() > 8192
        {
            return Err((-32602, "Invalid or unsafe elicitation URL".into()));
        }
        Some(parsed.to_string())
    } else {
        None
    };

    let request_id = format!("elicit-{}", uuid::Uuid::new_v4());
    let elicitation_id = params
        .get("elicitationId")
        .and_then(Value::as_str)
        .map(String::from);
    let tool_call_id = params
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(String::from);

    let mut view = json!({
        "requestId": request_id,
        "agentId": req.agent_id,
        "agentName": req.agent_name,
        "conversationId": req.local_session_id,
        "mode": mode,
        "message": message,
        "fields": fields,
        "status": "pending",
    });
    if let Some(ref tc) = tool_call_id {
        view["toolCallId"] = json!(tc);
    }
    if let Some(ref u) = url {
        view["url"] = json!(u);
    }

    Ok(ParsedElicitation {
        request_id,
        elicitation_id,
        requested_schema,
        view,
    })
}

fn validate_elicitation_accept_content(
    schema: &Value,
    content: Option<&Value>,
) -> Result<(), String> {
    let empty_obj = json!({});
    let content_obj = content
        .unwrap_or(&empty_obj)
        .as_object()
        .ok_or_else(|| "Accepted elicitation content must be a JSON object".to_string())?;
    let props = schema.get("properties").and_then(Value::as_object);
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for req_field in required.iter().filter_map(Value::as_str) {
            let Some(val) = content_obj.get(req_field) else {
                return Err(format!("Missing required elicitation field `{req_field}`"));
            };
            if val.is_null() {
                return Err(format!(
                    "Required elicitation field `{req_field}` cannot be null"
                ));
            }
            if let Some(s) = val.as_str()
                && s.trim().is_empty()
            {
                return Err(format!(
                    "Required elicitation field `{req_field}` cannot be empty"
                ));
            }
        }
    }
    if let Some(props_map) = props {
        for (k, v) in content_obj {
            if let Some(prop_schema) = props_map.get(k) {
                let expected_type = prop_schema.get("type").and_then(Value::as_str);
                match expected_type {
                    Some("string") if !v.is_string() => {
                        return Err(format!("Field `{k}` must be a string"));
                    }
                    Some("boolean") if !v.is_boolean() => {
                        return Err(format!("Field `{k}` must be a boolean"));
                    }
                    Some("number") if !v.is_number() => {
                        return Err(format!("Field `{k}` must be a number"));
                    }
                    Some("integer") if !v.is_i64() && !v.is_u64() => {
                        return Err(format!("Field `{k}` must be an integer"));
                    }
                    Some("array") if !v.is_array() => {
                        return Err(format!("Field `{k}` must be an array"));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

async fn send_acp_line(stdin: &mut tokio::process::ChildStdin, msg: &Value) -> Result<(), String> {
    let encoded = format!("{msg}\n");
    stdin
        .write_all(encoded.as_bytes())
        .await
        .map_err(|e| format!("ACP stdio write failed: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("ACP stdio flush failed: {e}"))
}

/// Core single-RPC JSON-RPC exchange over ACP stdio.
/// - A12: Uses per-turn `turn_handled_server_req_ids` so same-turn duplicate deliveries are
///   deduplicated once, while subsequent turns on the same connection reusing the same request ID
///   (e.g. `id=71`) are NEVER swallowed!
/// - A15: Handles incoming `elicitation/create` / `elicitation/request` requests via `elicitation_handler`.
/// - A19: Rejects/cancels mismatched-`sessionId` server requests without showing a UI dialog.
#[allow(clippy::too_many_arguments)]
async fn exchange_acp_rpc(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    expected_id: u64,
    timeout: Duration,
    cancel: Option<&CancellationToken>,
    local_session_id: &str,
    remote_session_id: &str,
    agent_id: &str,
    agent_name: &str,
    permission_handler: Option<&AcpPermissionCallback>,
    elicitation_handler: Option<&AcpElicitationCallback>,
    permission_timeout: Duration,
    mismatch_counter: Option<&Arc<AtomicU64>>,
    mut on_notification: impl FnMut(&str, &Value),
) -> Result<Value, AcpRpcError> {
    // A12: Scoped strictly to THIS single RPC / turn exchange (reclaimed when turn ends,
    // is cancelled, times out, or reconnects!).
    let mut turn_handled_server_req_ids: HashSet<String> = HashSet::new();
    use futures_util::{StreamExt, stream::FuturesUnordered};
    let mut elicitations = FuturesUnordered::new();
    let mut deadline = tokio::time::Instant::now() + timeout;
    let mut line = Vec::new();
    let no_cancel = CancellationToken::new();
    let cancel_token = cancel.unwrap_or(&no_cancel);
    loop {
        // Keep reading notifications while a human is answering. read_until preserves a
        // partial line if the answer becomes ready in the middle of a UTF-8 sequence.
        let waiting = !elicitations.is_empty();
        let start = tokio::time::Instant::now();
        let read_outcome = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => return Err(AcpRpcError::Cancelled),
            Some(reply) = elicitations.next(), if waiting => {
                deadline += start.elapsed();
                send_acp_line(stdin, &reply).await.map_err(AcpRpcError::Io)?;
                continue;
            }
            _ = tokio::time::sleep_until(deadline), if !waiting => return Err(AcpRpcError::Timeout(expected_id)),
            res = reader.read_until(b'\n', &mut line) => res,
        };
        if waiting {
            deadline += start.elapsed();
        }
        let n = read_outcome.map_err(|e| AcpRpcError::Io(format!("ACP stdio read failed: {e}")))?;
        if n == 0 {
            return Err(AcpRpcError::Eof);
        }
        let msg = serde_json::from_slice::<Value>(&line);
        line.clear();
        let Ok(msg) = msg else {
            continue;
        };

        // 1. Distinguish server-to-client Request (`method` + `id`) vs Notification (`method`, no `id`)
        //    BEFORE checking response `id`, so a colliding server request `id` is NEVER confused
        //    with our client response!
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            let params = msg.get("params").unwrap_or(&Value::Null);
            if let Some(req_id) = msg.get("id").filter(|v| !v.is_null()) {
                // Server-to-client Request: deduplicate within THIS turn only!
                let id_key = req_id.to_string();
                if !turn_handled_server_req_ids.insert(id_key) {
                    continue;
                }

                let wait_start = tokio::time::Instant::now();
                let reply = if method == "session/request_permission"
                    || method == "request_permission"
                {
                    if !matches_remote_session_id(params, remote_session_id) {
                        if let Some(c) = mismatch_counter {
                            c.fetch_add(1, Ordering::SeqCst);
                        }
                        build_permission_rpc_response(req_id, &[], AcpPermissionDecision::Cancelled)
                    } else {
                        let prompt = parse_permission_prompt(
                            local_session_id,
                            remote_session_id,
                            agent_id,
                            req_id.clone(),
                            params,
                        );
                        let decision = if let Some(cb) = permission_handler {
                            let fut = cb(prompt.clone());
                            if let Some(tok) = cancel {
                                tokio::select! {
                                    biased;
                                    _ = tok.cancelled() => AcpPermissionDecision::Cancelled,
                                    res = tokio::time::timeout(permission_timeout, fut) => {
                                        res.unwrap_or(AcpPermissionDecision::Cancelled)
                                    }
                                }
                            } else {
                                tokio::time::timeout(permission_timeout, fut)
                                    .await
                                    .unwrap_or(AcpPermissionDecision::Cancelled)
                            }
                        } else {
                            // NEVER silently allow when no permission handler is attached!
                            AcpPermissionDecision::Cancelled
                        };
                        build_permission_rpc_response(req_id, &prompt.options, decision)
                    }
                } else if method == "elicitation/create" || method == "elicitation/request" {
                    if !matches_remote_session_id(params, remote_session_id) {
                        if let Some(c) = mismatch_counter {
                            c.fetch_add(1, Ordering::SeqCst);
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": { "action": "cancel" }
                        })
                    } else if let Some(cb) = elicitation_handler {
                        let req_obj = AcpElicitationRequest {
                            local_session_id: local_session_id.to_string(),
                            remote_session_id: params
                                .get("sessionId")
                                .and_then(Value::as_str)
                                .unwrap_or(remote_session_id)
                                .to_string(),
                            agent_id: agent_id.to_string(),
                            agent_name: agent_name.to_string(),
                            request_id: req_id.clone(),
                            params: params.clone(),
                        };
                        let fut = cb(req_obj);
                        let id = req_id.clone();
                        elicitations.push(async move {
                            match tokio::time::timeout(permission_timeout, fut).await {
                                Ok(Err((code, message))) => json!({
                                    "jsonrpc": "2.0", "id": id,
                                    "error": { "code": code, "message": message }
                                }),
                                result => json!({
                                    "jsonrpc": "2.0", "id": id,
                                    "result": result.ok().and_then(Result::ok)
                                        .unwrap_or_else(|| json!({ "action": "cancel" }))
                                }),
                            }
                        });
                        continue;
                    } else {
                        // During replay / non-interactive probes, cancel cleanly instead of -32601!
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": { "action": "cancel" }
                        })
                    }
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": -32601,
                            "message": format!("Method not supported by host: {method}"),
                        }
                    })
                };

                // Do not penalize prompt timeout for human permission/elicitation decision time.
                deadline += wait_start.elapsed();
                if let Err(e) = send_acp_line(stdin, &reply).await {
                    return Err(AcpRpcError::Io(e));
                }
            } else {
                // Pure notification (`method` without `id`): NEVER triggers permission popups!
                on_notification(method, params);
            }
            continue;
        }

        // 2. Client request Response (no `method`, matching `id`)
        if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
            if let Some(err) = msg.get("error") {
                let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                let emsg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ACP JSON-RPC error");
                let data = err.get("data").cloned();
                return Err(AcpRpcError::JsonRpc {
                    code,
                    message: emsg.to_string(),
                    data,
                });
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::open_main_db_handle;
    use std::sync::atomic::AtomicUsize;

    struct TestAcpHarness {
        _tmp: tempfile::TempDir,
        workdir: PathBuf,
        storage: Arc<StorageRuntime>,
        db_handle: String,
        acp: AcpService,
    }

    impl TestAcpHarness {
        fn new() -> Self {
            let tmp = tempfile::tempdir().expect("tempdir");
            let data_dir = tmp.path().join("data");
            let workdir = tmp.path().join("work");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::fs::create_dir_all(&workdir).unwrap();
            let storage =
                Arc::new(StorageRuntime::start_in_process(data_dir).expect("start storage"));
            let db_handle = open_main_db_handle(&storage, None, None).expect("open main db");
            let infra = Arc::new(InfraServices::new(
                storage.user_data_dir.clone(),
                None,
                Arc::new(|_| {}),
                Arc::new(|_| {}),
            ));
            let tools = Arc::new(ToolsAndToolchainsService::new(
                Arc::clone(&storage),
                db_handle.clone(),
                workdir.clone(),
            ));
            let acp = AcpService::new(
                Arc::clone(&storage),
                db_handle.clone(),
                Arc::clone(&infra),
                Arc::clone(&tools),
            );
            Self {
                _tmp: tmp,
                workdir,
                storage,
                db_handle,
                acp,
            }
        }

        fn write_mock_agent(&self, filename: &str, js_source: &str) -> PathBuf {
            let script = self._tmp.path().join(filename);
            std::fs::write(&script, js_source).expect("write mock script");
            script
        }

        async fn register_manual_node_agent(&self, agent_id: &str, script: &Path, env: Value) {
            let res = self
                .acp
                .handle_route(
                    "config.addManualAcpAgent",
                    &json!({
                        "agent": {
                            "id": agent_id,
                            "name": format!("Mock {agent_id}"),
                            "command": "node",
                            "args": [script.display().to_string()],
                            "env": env,
                            "enabled": true,
                        }
                    }),
                )
                .await
                .expect("route handled")
                .expect("manual agent added");
            assert_eq!(res["agent"]["id"], agent_id);
        }

        fn read_jsonl(&self, path: &Path) -> Vec<Value> {
            let Ok(raw) = std::fs::read_to_string(path) else {
                return Vec::new();
            };
            raw.lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .collect()
        }
    }

    #[tokio::test]
    async fn a01_typed_prompt_resolves_agent_id_validates_workdir_and_binds_local_session() {
        let h = TestAcpHarness::new();
        let log_path = h._tmp.path().join("a01.jsonl");
        let script = h.write_mock_agent(
            "mock_a01.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';

const logPath = process.env.MOCK_LOG;
const log = (ev) => fs.appendFileSync(logPath, JSON.stringify({ pid: process.pid, ...ev }) + '\n');
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  log(msg);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a01-1' } });
  } else if (msg.method === 'session/prompt') {
    const promptText = msg.params?.prompt?.[0]?.text ?? '';
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: {
        sessionId: msg.params.sessionId,
        update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `sum=${promptText}` } }
      }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-fake",
            &script,
            json!({ "MOCK_LOG": log_path.display().to_string() }),
        )
        .await;

        let wd = h.workdir.display().to_string();
        let outcome = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a01-local",
                "qa-fake",
                &wd,
                "417+306",
            ))
            .await
            .expect("prompt should succeed");

        assert_eq!(outcome.status, AcpPromptStatus::Completed);
        assert!(outcome.is_success());
        assert_eq!(outcome.stop_reason, "end_turn");
        assert_eq!(outcome.text, "sum=417+306");
        assert_eq!(outcome.remote_session_id, "rem-a01-1");
        assert!(!outcome.resumed);

        let events = h.read_jsonl(&log_path);
        let new_calls: Vec<_> = events
            .iter()
            .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/new"))
            .collect();
        assert_eq!(new_calls.len(), 1);
        assert_eq!(
            new_calls[0].pointer("/params/cwd").and_then(Value::as_str),
            Some(wd.as_str())
        );

        let prompt_calls: Vec<_> = events
            .iter()
            .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/prompt"))
            .collect();
        assert_eq!(prompt_calls.len(), 1);

        // Bound under local_session_id in SQLite `acp_sessions`
        let bound: (String, String, String) = with_main_db(&h.storage, &h.db_handle, |conn| {
            conn.query_row(
                "SELECT agent_id, workdir, remote_session_id FROM acp_sessions WHERE id = ?1",
                params!["sess-a01-local"],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| e.to_string())
        })
        .expect("bound row exists");
        assert_eq!(bound.0, "qa-fake");
        assert_eq!(bound.1, wd);
        assert_eq!(bound.2, "rem-a01-1");

        // Unknown agent MUST name actual `agent_id`, NEVER `local_session_id`!
        let err = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-never-in-agent-err",
                "nonexistent-agent-42",
                &wd,
                "hi",
            ))
            .await
            .expect_err("unknown agent must fail");
        assert!(
            err.contains("nonexistent-agent-42"),
            "error should name actual agent_id: {err}"
        );
        assert!(
            !err.contains("sess-never-in-agent-err"),
            "error must NEVER confuse local_session_id as agent_id: {err}"
        );

        // Nonexistent explicit workdir must be rejected!
        let wd_err = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-bad-wd",
                "qa-fake",
                "/path/that/definitely/does/not/exist/acp-test",
                "hi",
            ))
            .await
            .expect_err("invalid workdir must fail");
        assert!(
            wd_err.contains("workdir"),
            "unexpected workdir err: {wd_err}"
        );

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a02_stop_reason_refusal_partial_cancel_end_turn_and_redacted_stderr() {
        // Test BoundedStderrBuffer ring eviction & UTF-8 char safety first
        let mut ring = BoundedStderrBuffer::new(32);
        ring.push_bytes("前面会被挤掉的中文内容".as_bytes());
        ring.push_bytes("保留尾部🚀ok".as_bytes());
        let snap = ring.snapshot_sanitized().expect("ring snapshot");
        assert!(snap.contains("ok"));
        assert!(snap.len() <= 32);
        let args = json!({"headers":{"authorization":"fixture"},"password":"a \"quoted\" value"});
        let safe = sanitize_acp_diagnostic(&args.to_string(), 256).unwrap();
        assert_eq!(safe.matches("[REDACTED]").count(), 2);
        assert!(!safe.contains("fixture") && !safe.contains("quoted"));

        let h = TestAcpHarness::new();
        let script = h.write_mock_agent(
            "mock_a02.mjs",
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a02' } });
  } else if (msg.method === 'session/prompt') {
    const p = msg.params?.prompt?.[0]?.text ?? '';
    const emitChunk = (text) => send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } } }
    });
    if (p === 'EMPTY_REFUSAL') {
      process.stderr.write('Authorization: Bearer sk-secret9988776655 api_key=sk-proj-abcdef123456 请求参数 max_tokens 无效\n');
      setTimeout(() => send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'refusal' } }), 25);
    } else if (p === 'PARTIAL_REFUSAL') {
      emitChunk('partial before refuse');
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'refusal' } });
    } else if (p === 'CANCELLED_TURN') {
      emitChunk('halfway text');
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'cancelled' } });
    } else if (p === 'MAX_TOKENS_EMPTY') {
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'max_tokens' } });
    } else if (p === 'MAX_TOKENS_TEXT') {
      emitChunk('truncated answer');
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'max_tokens' } });
    } else if (p === 'END_TURN') {
      emitChunk('723');
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    }
  }
});
"#,
        );
        h.register_manual_node_agent("qa-a02", &script, json!({}))
            .await;
        let wd = h.workdir.display().to_string();

        // 1. Empty refusal: MUST NOT be completed; stderr captured & redacted!
        let r1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a02",
                "qa-a02",
                &wd,
                "EMPTY_REFUSAL",
            ))
            .await
            .expect("structured outcome returned");
        assert_eq!(r1.status, AcpPromptStatus::Refused);
        assert!(!r1.is_success());
        assert_eq!(r1.stop_reason, "refusal");
        assert!(r1.text.is_empty());
        let stderr = r1.stderr_summary.as_deref().unwrap_or("");
        assert!(
            stderr.contains("请求参数 max_tokens 无效"),
            "missing stderr diagnostic: {stderr}"
        );
        assert!(
            !stderr.contains("sk-secret9988776655"),
            "secret leaked in stderr: {stderr}"
        );
        assert!(
            !stderr.contains("sk-proj-abcdef123456"),
            "api_key leaked in stderr: {stderr}"
        );
        assert!(
            stderr.contains("[REDACTED]"),
            "expected [REDACTED] marker: {stderr}"
        );
        assert!(
            r1.error
                .as_deref()
                .unwrap_or("")
                .contains("请求参数 max_tokens 无效")
        );

        // Verify legacy wrapper also fails on refusal (never returns Ok(""))
        let legacy_err = h
            .acp
            .run_acp_prompt("qa-a02", &wd, "EMPTY_REFUSAL")
            .await
            .expect_err("legacy run_acp_prompt must not return Ok(\"\") on refusal");
        assert!(legacy_err.contains("refused") || legacy_err.contains("max_tokens"));

        // 2. Partial refusal preserves streamed chunks & records refused status
        let streamed = Arc::new(Mutex::new(String::new()));
        let streamed_c = Arc::clone(&streamed);
        let mut req2 = AcpSessionPromptRequest::new("sess-a02", "qa-a02", &wd, "PARTIAL_REFUSAL");
        req2.on_chunk = Some(Arc::new(move |chunk: &str| {
            streamed_c.lock().unwrap().push_str(chunk);
        }));
        let r2 = h.acp.run_acp_session_prompt(req2).await.unwrap();
        assert_eq!(r2.status, AcpPromptStatus::Refused);
        assert_eq!(r2.text, "partial before refuse");
        assert_eq!(*streamed.lock().unwrap(), "partial before refuse");

        // 3. Cancelled turn preserves partial text
        let r3 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a02",
                "qa-a02",
                &wd,
                "CANCELLED_TURN",
            ))
            .await
            .unwrap();
        assert_eq!(r3.status, AcpPromptStatus::Cancelled);
        assert_eq!(r3.stop_reason, "cancelled");
        assert_eq!(r3.text, "halfway text");

        // 4. Empty max_tokens is error; max_tokens with text is completed
        let r4 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a02",
                "qa-a02",
                &wd,
                "MAX_TOKENS_EMPTY",
            ))
            .await
            .unwrap();
        assert_eq!(r4.status, AcpPromptStatus::Error);
        let r5 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a02",
                "qa-a02",
                &wd,
                "MAX_TOKENS_TEXT",
            ))
            .await
            .unwrap();
        assert_eq!(r5.status, AcpPromptStatus::Completed);
        assert_eq!(r5.text, "truncated answer");

        // 5. Normal end_turn
        let r6 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a02", "qa-a02", &wd, "END_TURN",
            ))
            .await
            .unwrap();
        assert_eq!(r6.status, AcpPromptStatus::Completed);
        assert_eq!(r6.stop_reason, "end_turn");
        assert_eq!(r6.text, "723");

        // Inspect persisted `acp_turns` rows for `sess-a02`
        let rows: Vec<(String, String, String, Option<String>)> =
            with_main_db(&h.storage, &h.db_handle, |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, prompt, status, stop_reason FROM acp_turns WHERE acp_session_id = ?1 ORDER BY rowid ASC",
                    )
                    .map_err(|e| e.to_string())?;
                Ok(stmt
                    .query_map(params!["sess-a02"], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect())
            })
            .unwrap();
        assert_eq!(rows.len(), 6);
        assert_eq!(
            (rows[0].1.as_str(), rows[0].2.as_str(), rows[0].3.as_deref()),
            ("EMPTY_REFUSAL", "error", Some("refusal"))
        );
        assert!(
            !h.acp.can_retry_turn(&rows[0].0, 0),
            "refused turn must NEVER be retryable"
        );
        assert_eq!(
            (rows[1].1.as_str(), rows[1].2.as_str(), rows[1].3.as_deref()),
            ("PARTIAL_REFUSAL", "error", Some("refusal"))
        );
        assert_eq!(
            (rows[2].1.as_str(), rows[2].2.as_str(), rows[2].3.as_deref()),
            ("CANCELLED_TURN", "cancelled", Some("cancelled"))
        );
        assert_eq!(
            (rows[3].1.as_str(), rows[3].2.as_str(), rows[3].3.as_deref()),
            ("MAX_TOKENS_EMPTY", "error", Some("max_tokens"))
        );
        assert_eq!(
            (rows[4].1.as_str(), rows[4].2.as_str(), rows[4].3.as_deref()),
            ("MAX_TOKENS_TEXT", "completed", Some("max_tokens"))
        );
        assert_eq!(
            (rows[5].1.as_str(), rows[5].2.as_str(), rows[5].3.as_deref()),
            ("END_TURN", "completed", Some("end_turn"))
        );

        h.acp.shutdown().await;
    }

    #[test]
    fn permission_rpc_never_substitutes_scope_or_accepts_ambiguous_ids() {
        let option = |id: &str, kind: &str| AcpPermissionOption {
            option_id: id.into(),
            kind: kind.into(),
            name: kind.into(),
        };
        let mut options = vec![option("yes", "allow_always"), option("no", "reject_always")];
        let resolve = |opts: &[AcpPermissionOption], decision| {
            build_permission_rpc_response(&json!(1), opts, decision)["result"]["outcome"].clone()
        };
        for choice in [
            AcpPermissionDecision::AllowOnce,
            AcpPermissionDecision::RejectOnce,
        ] {
            assert_eq!(resolve(&options, choice)["outcome"], "cancelled");
        }
        let explicit = AcpPermissionDecision::Selected {
            option_id: "yes".into(),
        };
        assert_eq!(resolve(&options, explicit.clone())["optionId"], "yes");
        options.push(option("yes", "allow_once"));
        assert_eq!(resolve(&options, explicit)["outcome"], "cancelled");
        let mut edits = [
            option("edit-A", "allow_once"),
            option("edit-B", "allow_once"),
        ];
        for _ in 0..2 {
            assert_eq!(
                resolve(&edits, AcpPermissionDecision::AllowOnce)["outcome"],
                "cancelled"
            );
            let choice = AcpPermissionDecision::Selected {
                option_id: "edit-B".into(),
            };
            assert_eq!(resolve(&edits, choice)["optionId"], "edit-B");
            edits.reverse();
        }
    }

    #[tokio::test]
    async fn a03_bidirectional_permission_allow_reject_cancel_no_handler_dedup_and_pure_notifications()
     {
        let h = TestAcpHarness::new();
        let reply_log = h._tmp.path().join("a03_replies.jsonl");
        let script = h.write_mock_agent(
            "mock_a03.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';

const replyLog = process.env.REPLY_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const pendingPerm = new Map();

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  // Server-to-client response arriving from host!
  if (!msg.method && msg.id !== undefined) {
    fs.appendFileSync(replyLog, JSON.stringify(msg) + '\n');
    const waiter = pendingPerm.get(String(msg.id));
    if (waiter) {
      pendingPerm.delete(String(msg.id));
      waiter(msg);
    }
    return;
  }
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a03' } });
  } else if (msg.method === 'session/prompt') {
    const mode = msg.params?.prompt?.[0]?.text ?? '';
    const finish = (txt) => {
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: { sessionId: 'rem-a03', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: txt } } }
      });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    };
    const askPerm = (permId, options, dup = false) => {
      // Send pure progress notification (NO id) — MUST NOT trigger popup!
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: { sessionId: 'rem-a03', update: { sessionUpdate: 'tool_call_update', toolCallId: 'prog-1', status: 'in_progress' } }
      });
      // Send notification with permission method name but NO id — MUST NOT trigger popup!
      send({
        jsonrpc: '2.0',
        method: 'session/request_permission',
        params: { sessionId: 'rem-a03', toolCall: { toolCallId: 'fake-notif' }, options }
      });
      const req = {
        jsonrpc: '2.0',
        id: permId,
        method: 'session/request_permission',
        params: {
          sessionId: 'rem-a03',
          toolCall: { toolCallId: 'demo', title: 'Run shell', kind: 'execute', rawInput: { command: 'echo hi' } },
          options
        }
      };
      if (mode === 'REJECT_ONLY') {
        req.params.toolCall = {
          toolCallId: 'edit', title: 'Edit', kind: 'edit',
          content: [
            { type: 'diff', path: 'report.txt', oldText: 'Draft', newText: 'Final' },
            { type: 'content', content: { type: 'text', text: 'Status update' } },
            { type: 'content', content: { type: 'image', data: 'private-media' } }
          ]
        };
      }
      pendingPerm.set(String(permId), (reply) => {
        const outcome = reply.result?.outcome?.outcome ?? 'err';
        const optionId = reply.result?.outcome?.optionId ?? '';
        finish(`perm:${outcome}:${optionId}`);
      });
      send(req);
      if (dup) {
        // Send exact duplicate id immediately — MUST NOT trigger second popup or second reply!
        send(req);
      }
    };

    if (mode === 'ALLOW_ONCE') {
      askPerm(71, [
        { optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' },
        { optionId: 'reject_once', kind: 'reject_once', name: 'Reject' }
      ]);
    } else if (mode === 'REJECT_ONLY') {
      askPerm(72, [{ optionId: 'reject_once', kind: 'reject_once', name: 'Reject' }]);
    } else if (mode === 'ALLOW_WHEN_ONLY_REJECT') {
      askPerm(73, [{ optionId: 'reject_once', kind: 'reject_once', name: 'Reject' }]);
    } else if (mode === 'CLOSE_CANCEL') {
      askPerm(74, [{ optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' }]);
    } else if (mode === 'NO_HANDLER') {
      askPerm(75, [{ optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' }]);
    } else if (mode === 'TIMEOUT') {
      askPerm(76, [{ optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' }]);
    } else if (mode === 'COLLIDE_AND_DUP') {
      // Deliberately reuse msg.id as server request id AND send duplicate!
      askPerm(msg.id, [{ optionId: 'allow_once', kind: 'allow_once', name: 'Allow once' }], true);
    }
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-a03",
            &script,
            json!({ "REPLY_LOG": reply_log.display().to_string() }),
        )
        .await;
        let wd = h.workdir.display().to_string();

        // 1. allow_once + pure notifications never trigger popup
        let popup_count = Arc::new(AtomicUsize::new(0));
        let pc = Arc::clone(&popup_count);
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "ALLOW_ONCE");
        req.on_permission_request = Some(Arc::new(move |prompt| {
            pc.fetch_add(1, Ordering::SeqCst);
            assert_eq!(prompt.local_session_id, "sess-a03");
            assert_eq!(prompt.tool_call_id, "demo");
            assert_eq!(prompt.command.as_deref(), Some("echo hi"));
            assert_eq!(prompt.request_id, json!(71));
            Box::pin(async { AcpPermissionDecision::AllowOnce })
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:selected:allow_once");
        assert_eq!(popup_count.load(Ordering::SeqCst), 1);

        // 2. reject_once with reject_once-only option
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "REJECT_ONLY");
        req.on_permission_request = Some(Arc::new(|prompt| {
            let (args, omitted) = prompt.display_arguments();
            assert!(omitted && !args.contains("private-media"));
            assert!(
                args.contains("report.txt") && args.contains("Draft") && args.contains("Final")
            );
            assert!(args.contains("Status update"));
            Box::pin(async { AcpPermissionDecision::RejectOnce })
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:selected:reject_once");

        // 3. Attempting AllowOnce when agent ONLY offers reject_once -> MUST cancel, NEVER allow!
        let mut req =
            AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "ALLOW_WHEN_ONLY_REJECT");
        req.on_permission_request = Some(Arc::new(|_| {
            Box::pin(async { AcpPermissionDecision::AllowOnce })
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:cancelled:");

        // 4. User closes / cancels dialog
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "CLOSE_CANCEL");
        req.on_permission_request = Some(Arc::new(|_| {
            Box::pin(async { AcpPermissionDecision::Cancelled })
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:cancelled:");

        // 5. No handler attached -> MUST explicitly cancel, NEVER hang or silently allow!
        let req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "NO_HANDLER");
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:cancelled:");

        // 6. Permission handler timeout -> MUST cancel!
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "TIMEOUT");
        req.permission_timeout = Some(Duration::from_millis(80));
        req.on_permission_request = Some(Arc::new(|_| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                AcpPermissionDecision::AllowOnce
            })
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:cancelled:");

        // 7. Colliding server request id + duplicate request id -> AT MOST ONE popup & ONE reply!
        let dup_count = Arc::new(AtomicUsize::new(0));
        let dc = Arc::clone(&dup_count);
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "COLLIDE_AND_DUP");
        req.on_permission_request = Some(Arc::new(move |_| {
            dc.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { AcpPermissionDecision::AllowOnce })
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:selected:allow_once");
        assert_eq!(dup_count.load(Ordering::SeqCst), 1);

        // Verify each request id on sess-a03 received strictly ONE JSON-RPC response on agent stdin
        let replies_before_concurrent = h.read_jsonl(&reply_log);
        let mut seen = HashSet::new();
        for r in &replies_before_concurrent {
            let id_s = r["id"].to_string();
            assert!(
                seen.insert(id_s.clone()),
                "duplicate reply sent for request id {id_s}"
            );
        }
        assert_eq!(replies_before_concurrent.len(), 7);

        // 8. Concurrent sessions both issuing overlapping permission requests never cross-wire!
        let (out_c1, out_c2) = tokio::join!(
            async {
                let mut r =
                    AcpSessionPromptRequest::new("sess-a03-c1", "qa-a03", &wd, "ALLOW_ONCE");
                r.on_permission_request = Some(Arc::new(|p| {
                    assert_eq!(p.local_session_id, "sess-a03-c1");
                    Box::pin(async {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        AcpPermissionDecision::AllowOnce
                    })
                }));
                h.acp.run_acp_session_prompt(r).await.unwrap()
            },
            async {
                let mut r =
                    AcpSessionPromptRequest::new("sess-a03-c2", "qa-a03", &wd, "REJECT_ONLY");
                r.on_permission_request = Some(Arc::new(|p| {
                    assert_eq!(p.local_session_id, "sess-a03-c2");
                    Box::pin(async { AcpPermissionDecision::RejectOnce })
                }));
                h.acp.run_acp_session_prompt(r).await.unwrap()
            }
        );
        assert_eq!(out_c1.text, "perm:selected:allow_once");
        assert_eq!(out_c2.text, "perm:selected:reject_once");

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a04_persistent_session_reuse_isolation_restart_load_and_unsupported_fallback() {
        let h = TestAcpHarness::new();
        let log_load = h._tmp.path().join("a04_load.jsonl");
        let log_noload = h._tmp.path().join("a04_noload.jsonl");
        let script = h.write_mock_agent(
            "mock_a04.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';

const logPath = process.env.MOCK_LOG;
const supportsLoad = process.env.SUPPORTS_LOAD === '1';
const log = (ev) => fs.appendFileSync(logPath, JSON.stringify({ pid: process.pid, ...ev }) + '\n');
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
let counter = 0;
let pending;

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  log(msg);
  if (msg.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: { protocolVersion: 1, agentCapabilities: { loadSession: supportsLoad } }
    });
  } else if (msg.method === 'session/new') {
    counter += 1;
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: `rem-${process.pid}-${counter}` } });
  } else if (msg.method === 'session/load') {
    // Emit a historical replay update during session/load — MUST be suppressed from live reply!
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'STALE_REPLAY' } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: msg.params.sessionId } });
  } else if (msg.method === 'session/cancel' && pending) {
    setTimeout(() => send({ jsonrpc: '2.0', id: pending, result: { stopReason: 'cancelled' } }), 750);
  } else if (msg.method === 'session/prompt') {
    const txt = msg.params?.prompt?.[0]?.text ?? '';
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: {
        sessionId: msg.params.sessionId,
        update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `${msg.params.sessionId}:${txt}` } }
      }
    });
    if (txt === 'delayed-cancel') {
      pending = msg.id;
      return;
    }
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-load",
            &script,
            json!({ "MOCK_LOG": log_load.display().to_string(), "SUPPORTS_LOAD": "1" }),
        )
        .await;
        h.register_manual_node_agent(
            "qa-noload",
            &script,
            json!({ "MOCK_LOG": log_noload.display().to_string(), "SUPPORTS_LOAD": "0" }),
        )
        .await;
        let wd = h.workdir.display().to_string();

        // Turn 1 & Turn 2 on sess-1 reuse SAME live process & remote_session_id
        let t1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-1", "qa-load", &wd, "turn-1",
            ))
            .await
            .unwrap();
        assert!(!t1.resumed);
        assert!(t1.resume_notice.is_none());

        let t2 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-1", "qa-load", &wd, "turn-2",
            ))
            .await
            .unwrap();
        assert!(t2.resumed);
        assert_eq!(t2.remote_session_id, t1.remote_session_id);
        assert_eq!(t2.text, format!("{}:turn-2", t1.remote_session_id));

        // Distinct local session sess-2 in the SAME workdir MUST NOT merge with sess-1!
        let s2_t1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-2", "qa-load", &wd, "other-1",
            ))
            .await
            .unwrap();
        assert!(!s2_t1.resumed);
        assert_ne!(s2_t1.remote_session_id, t1.remote_session_id);

        // Simulated restart of sess-1 -> spawns fresh process -> calls session/load -> reuses rem-1 without re-sending history!
        h.acp.disconnect_session("sess-1").await;
        let t3 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-1", "qa-load", &wd, "turn-3",
            ))
            .await
            .unwrap();
        assert!(t3.resumed);
        assert!(t3.resume_notice.is_none());
        assert_eq!(t3.remote_session_id, t1.remote_session_id);
        assert_eq!(t3.text, format!("{}:turn-3", t1.remote_session_id));
        assert!(
            !t3.text.contains("STALE_REPLAY"),
            "replay during session/load leaked into live reply"
        );

        let events = h.read_jsonl(&log_load);
        let new_count = events
            .iter()
            .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/new"))
            .count();
        let load_calls: Vec<_> = events
            .iter()
            .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/load"))
            .collect();
        // Exactly 2 session/new total (1 for sess-1, 1 for sess-2), and 1 session/load on restart!
        assert_eq!(new_count, 2);
        assert_eq!(load_calls.len(), 1);
        assert_eq!(
            load_calls[0]
                .pointer("/params/sessionId")
                .and_then(Value::as_str),
            Some(t1.remote_session_id.as_str())
        );
        assert_eq!(
            load_calls[0].pointer("/params/cwd").and_then(Value::as_str),
            Some(wd.as_str())
        );

        // Agent with loadSession=false -> after restart, explicitly calls session/new + sets resume_notice!
        let nl1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-nl",
                "qa-noload",
                &wd,
                "first",
            ))
            .await
            .unwrap();
        h.acp.disconnect_session("sess-nl").await;
        let nl2 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-nl",
                "qa-noload",
                &wd,
                "second",
            ))
            .await
            .unwrap();
        assert!(!nl2.resumed);
        assert_ne!(nl2.remote_session_id, nl1.remote_session_id);
        let notice = nl2
            .resume_notice
            .expect("expected resume notice when loadSession=false");
        assert!(
            notice.contains("session/load"),
            "unexpected notice: {notice}"
        );

        let nl_events = h.read_jsonl(&log_noload);
        assert_eq!(
            nl_events
                .iter()
                .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/load"))
                .count(),
            0
        );
        assert_eq!(
            nl_events
                .iter()
                .filter(|e| e.get("method").and_then(Value::as_str) == Some("session/new"))
                .count(),
            2
        );

        // A delayed acknowledgement must not lose history on agents without session/load.
        let token = CancellationToken::new();
        let mut request =
            AcpSessionPromptRequest::new("sess-nl", "qa-noload", &wd, "delayed-cancel");
        request.cancel = Some(token.clone());
        request.on_chunk = Some(Arc::new(move |_| token.cancel()));
        let cancelled = h.acp.run_acp_session_prompt(request).await.unwrap();
        assert_eq!(cancelled.status, AcpPromptStatus::Cancelled);
        let next = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-nl",
                "qa-noload",
                &wd,
                "after",
            ))
            .await
            .unwrap();
        assert_eq!(next.remote_session_id, nl2.remote_session_id);
        assert!(next.resume_notice.is_none());

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a05_remote_history_pagination_dedup_unbound_truncated_and_unsupported() {
        let h = TestAcpHarness::new();
        let script = h.write_mock_agent(
            "mock_a05.mjs",
            r#"
import readline from 'node:readline';
const mode = process.env.HIST_MODE; // 'two_pages' | 'truncated' | 'empty' | 'unsupported'
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    const agentCapabilities = mode === 'unsupported'
      ? {}
      : { extensions: { history: { method: 'session/history' } } };
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: `rem-hist-${mode}` } });
  } else if (msg.method === 'session/prompt') {
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn', text: 'ok' } });
  } else if (msg.method === 'session/history') {
    const cursor = msg.params?.cursor ?? null;
    if (mode === 'two_pages') {
      if (!cursor) {
        send({
          jsonrpc: '2.0',
          id: msg.id,
          result: {
            entries: [
              { id: 'e1', role: 'user', text: 'ping', turnId: 't1' },
              { id: 'e2', role: 'assistant', text: 'pong 1', turnId: 't1' }
            ],
            nextCursor: 'page-2'
          }
        });
      } else if (cursor === 'page-2') {
        send({
          jsonrpc: '2.0',
          id: msg.id,
          result: {
            entries: [
              { id: 'e3', role: 'user', text: 'ping', turnId: 't2' },
              { id: 'e4', role: 'assistant', text: 'pong 2', turnId: 't2' }
            ],
            nextCursor: null
          }
        });
      }
    } else if (mode === 'malformed') {
      const result = cursor ? { entries: 'invalid' } : {
        entries: [{ id: 'e1', role: 'user', text: 'page 1' }], nextCursor: 'page-2'
      };
      send({ jsonrpc: '2.0', id: msg.id, result });
    } else if (mode === 'truncated') {
      if (!cursor) {
        send({
          jsonrpc: '2.0',
          id: msg.id,
          result: {
            entries: [{ id: 'e1', role: 'user', text: 'page 1' }],
            nextCursor: 'page-2'
          }
        });
      } else {
        send({
          jsonrpc: '2.0',
          id: msg.id,
          error: { code: -32000, message: 'upstream history page interrupted' }
        });
      }
    } else if (mode === 'truncated_flag') {
      send({
        jsonrpc: '2.0',
        id: msg.id,
        result: {
          entries: [{ id: 'e1', role: 'user', text: 'cut off' }],
          truncated: true,
          nextCursor: null
        }
      });
    } else if (mode === 'empty') {
      send({ jsonrpc: '2.0', id: msg.id, result: { entries: [], nextCursor: null } });
    }
  }
});
"#,
        );
        for (id, mode) in [
            ("qa-hist-2p", "two_pages"),
            ("qa-hist-malformed", "malformed"),
            ("qa-hist-trunc", "truncated"),
            ("qa-hist-trunc-flag", "truncated_flag"),
            ("qa-hist-empty", "empty"),
            ("qa-hist-unsup", "unsupported"),
        ] {
            h.register_manual_node_agent(id, &script, json!({ "HIST_MODE": mode }))
                .await;
        }
        let wd = h.workdir.display().to_string();

        // 1. Unbound session MUST fail and write ZERO rows to `acp_sessions` or `deepchat_messages`!
        let before_acp_rows: i64 = with_main_db(&h.storage, &h.db_handle, |conn| {
            conn.query_row("SELECT COUNT(*) FROM acp_sessions", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(
            h.acp
                .handle_route("acp.history.read", &json!({ "sessionId": "sess-unbound" }))
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            h.acp
                .handle_route(
                    "acp.history.import",
                    &json!({ "sessionId": "sess-unbound" })
                )
                .await
                .unwrap()
                .is_err()
        );
        let after_acp_rows: i64 = with_main_db(&h.storage, &h.db_handle, |conn| {
            conn.query_row("SELECT COUNT(*) FROM acp_sessions", [], |r| r.get(0))
                .map_err(|e| e.to_string())
        })
        .unwrap();
        let unbound_msgs: i64 = with_main_db(&h.storage, &h.db_handle, |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM deepchat_messages WHERE session_id = 'sess-unbound'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(
            before_acp_rows, after_acp_rows,
            "unbound history call MUST NOT fabricate acp_sessions row"
        );
        assert_eq!(unbound_msgs, 0);

        // 2. Unsupported agent MUST fail cleanly
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-unsup",
                "qa-hist-unsup",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        let unsup_err = h
            .acp
            .handle_route("acp.history.read", &json!({ "sessionId": "sess-unsup" }))
            .await
            .unwrap()
            .expect_err("unsupported agent must fail history read");
        assert!(unsup_err.contains("does not support history"));
        assert!(
            h.acp
                .handle_route("acp.history.import", &json!({ "sessionId": "sess-unsup" }))
                .await
                .unwrap()
                .is_err()
        );

        // 3. 2-page history read + transactional import + idempotent dedup
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-2p",
                "qa-hist-2p",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        let read_res = h
            .acp
            .handle_route("acp.history.read", &json!({ "sessionId": "sess-2p" }))
            .await
            .unwrap()
            .expect("2-page history read should succeed");
        assert_eq!(read_res["read"], true);
        assert_eq!(read_res["verifiedComplete"], true);
        assert_eq!(read_res["entries"].as_array().unwrap().len(), 4);

        let imp1 = h
            .acp
            .handle_route("acp.history.import", &json!({ "sessionId": "sess-2p" }))
            .await
            .unwrap()
            .expect("1st import should succeed");
        assert_eq!(imp1["imported"], true);
        assert_eq!(imp1["importedCount"], 4);
        assert_eq!(imp1["skippedCount"], 0);

        let msgs: Vec<(i64, String, String)> = with_main_db(&h.storage, &h.db_handle, |conn| {
            let mut stmt = conn
                .prepare("SELECT order_seq, role, content FROM deepchat_messages WHERE session_id = 'sess-2p' ORDER BY order_seq ASC")
                .map_err(|e| e.to_string())?;
            Ok(stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect())
        })
        .unwrap();
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0].1, "user");
        assert!(msgs[0].2.contains("ping"));
        assert_eq!(msgs[1].1, "assistant");
        assert!(msgs[1].2.contains("pong 1"));
        assert_eq!(msgs[2].1, "user");
        assert!(msgs[2].2.contains("ping"));
        assert_eq!(msgs[3].1, "assistant");
        assert!(msgs[3].2.contains("pong 2"));

        // 2nd import deduplicates all 4 entries -> ZERO new rows!
        let imp2 = h
            .acp
            .handle_route("acp.history.import", &json!({ "sessionId": "sess-2p" }))
            .await
            .unwrap()
            .expect("2nd import should deduplicate cleanly");
        assert_eq!(imp2["importedCount"], 0);
        assert_eq!(imp2["skippedCount"], 4);
        let total_after_dedup: i64 = with_main_db(&h.storage, &h.db_handle, |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM deepchat_messages WHERE session_id = 'sess-2p'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(total_after_dedup, 4);

        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-bad-page",
                "qa-hist-malformed",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        assert!(
            h.acp
                .import_remote_history("sess-bad-page")
                .await
                .unwrap_err()
                .contains("array")
        );

        // 4. Truncated / failed page 2 MUST NOT mark complete and MUST NOT import!
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-trunc",
                "qa-hist-trunc",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        let trunc_err = h
            .acp
            .handle_route("acp.history.read", &json!({ "sessionId": "sess-trunc" }))
            .await
            .unwrap()
            .expect_err("truncated history must fail");
        assert!(trunc_err.contains("page 2"));
        let inspect = h
            .acp
            .handle_route(
                "acp.extensions.inspect",
                &json!({ "sessionId": "sess-trunc", "agentId": "qa-hist-trunc" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            inspect
                .pointer("/state/history/verifiedComplete")
                .and_then(Value::as_bool),
            Some(false)
        );
        assert!(
            h.acp
                .handle_route("acp.history.import", &json!({ "sessionId": "sess-trunc" }))
                .await
                .unwrap()
                .is_err()
        );
        let trunc_msgs: i64 = with_main_db(&h.storage, &h.db_handle, |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM deepchat_messages WHERE session_id = 'sess-trunc'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(trunc_msgs, 0);

        // 4b. Explicit truncated=true page MUST NOT mark complete and MUST NOT import!
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-trunc-flag",
                "qa-hist-trunc-flag",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        assert!(
            h.acp
                .handle_route(
                    "acp.history.read",
                    &json!({ "sessionId": "sess-trunc-flag" })
                )
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            h.acp
                .handle_route(
                    "acp.history.import",
                    &json!({ "sessionId": "sess-trunc-flag" })
                )
                .await
                .unwrap()
                .is_err()
        );

        // 5. Valid empty history succeeds with verifiedComplete=true and 0 imported rows
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-empty-ok",
                "qa-hist-empty",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        let empty_read = h
            .acp
            .handle_route("acp.history.read", &json!({ "sessionId": "sess-empty-ok" }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(empty_read["verifiedComplete"], true);
        let empty_imp = h
            .acp
            .handle_route(
                "acp.history.import",
                &json!({ "sessionId": "sess-empty-ok" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(empty_imp["imported"], true);
        assert_eq!(empty_imp["importedCount"], 0);

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a06_real_remote_tasks_rate_limits_and_goal_supported_vs_unsupported() {
        let h = TestAcpHarness::new();
        let log_plain = h._tmp.path().join("a06_plain.jsonl");
        let log_ext = h._tmp.path().join("a06_ext.jsonl");
        let script = h.write_mock_agent(
            "mock_a06.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';

const logPath = process.env.MOCK_LOG;
const supported = process.env.EXT_SUPPORTED === '1';
const log = (ev) => fs.appendFileSync(logPath, JSON.stringify(ev) + '\n');
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');

let rlCalls = 0;
const tasks = new Map([
  ['task-1', { taskId: 'task-1', description: 'Run tests', status: 'running', startedAtEpochSeconds: 1700000000, endedAtEpochSeconds: null }]
]);

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  log(msg);
  if (msg.method === 'initialize') {
    const agentCapabilities = supported
      ? {
          _meta: {
            lody: {
              subagents: { version: 1, lifecycle: true, list: true, output: true, cancel: true },
              rateLimits: { version: 1, query: true },
              goal: { version: 1, actions: ['set', 'pause', 'resume', 'clear'] }
            }
          }
        }
      : {};
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: supported ? 'rem-ext' : 'rem-plain' } });
  } else if (msg.method === 'session/prompt') {
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn', text: 'ready' } });
  } else if (msg.method === '_lody/subagents/list') {
    send({ jsonrpc: '2.0', id: msg.id, result: { tasks: [...tasks.values()] } });
  } else if (msg.method === '_lody/subagents/output') {
    const tid = msg.params?.taskId;
    if (!tasks.has(tid)) {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32004, message: `Task not found: ${tid}` } });
    } else {
      send({ jsonrpc: '2.0', id: msg.id, result: { output: 'test line 1\ntest line 2' } });
    }
  } else if (msg.method === '_lody/subagents/cancel') {
    const tid = msg.params?.taskId;
    if (!tasks.has(tid)) {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32004, message: `Task not found: ${tid}` } });
    } else {
      tasks.get(tid).status = 'killed';
      send({ jsonrpc: '2.0', id: msg.id, result: { cancelled: true, status: 'killed', output: '' } });
    }
  } else if (msg.method === '_lody/rate_limits/get') {
    rlCalls += 1;
    if (rlCalls === 1) {
      send({
        jsonrpc: '2.0',
        id: msg.id,
        result: {
          fetchedAtEpochSeconds: 1700000100,
          rateLimits: [
            {
              limitId: 'tier-pro',
              scope: { providerId: 'demo' },
              windows: [{ label: '5h', usedPercent: 42, windowDurationSeconds: 18000, resetsAtEpochSeconds: 1700018000 }]
            }
          ]
        }
      });
    } else {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32000, message: 'rate limit upstream 503' } });
    }
  } else if (msg.method === '_lody/session/goal') {
    const action = msg.params?.action;
    if (action === 'clear') {
      send({ jsonrpc: '2.0', id: msg.id, result: { goal: null } });
    } else if (action === 'pause') {
      send({ jsonrpc: '2.0', id: msg.id, result: { goal: { objective: 'Ship A06', status: 'paused' } } });
    } else {
      send({ jsonrpc: '2.0', id: msg.id, result: { goal: { objective: msg.params?.objective ?? 'Ship A06', status: 'active' } } });
    }
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-plain",
            &script,
            json!({ "MOCK_LOG": log_plain.display().to_string(), "EXT_SUPPORTED": "0" }),
        )
        .await;
        h.register_manual_node_agent(
            "qa-ext",
            &script,
            json!({ "MOCK_LOG": log_ext.display().to_string(), "EXT_SUPPORTED": "1" }),
        )
        .await;
        let wd = h.workdir.display().to_string();

        // === Part 1: Unsupported agent rejects all extension controls & never fabricates local state ===
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-plain",
                "qa-plain",
                &wd,
                "hi",
            ))
            .await
            .unwrap();
        assert!(
            h.acp
                .handle_route("acp.tasks.list", &json!({ "sessionId": "sess-plain" }))
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            h.acp
                .handle_route(
                    "acp.tasks.control",
                    &json!({ "sessionId": "sess-plain", "taskId": "ghost", "action": "cancel" }),
                )
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            h.acp
                .handle_route(
                    "acp.rateLimits.refresh",
                    &json!({ "sessionId": "sess-plain" })
                )
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            h.acp
                .handle_route(
                    "acp.goal.control",
                    &json!({ "sessionId": "sess-plain", "action": "set", "objective": "Fake goal" }),
                )
                .await
                .unwrap()
                .is_err()
        );
        let plain_state = h
            .acp
            .handle_route(
                "acp.extensions.inspect",
                &json!({ "sessionId": "sess-plain", "agentId": "qa-plain" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            plain_state.pointer("/state/goal").is_none()
                || plain_state.pointer("/state/goal").unwrap().is_null(),
            "unsupported goal control must NOT flip local goal to active"
        );
        let plain_log = h.read_jsonl(&log_plain);
        assert!(
            !plain_log.iter().any(|e| e
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .starts_with("_lody/")),
            "unsupported agent must receive zero extension RPCs"
        );

        // === Part 2: Supported agent dispatches real RPCs & handles failure/stale cache/not-found ===
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-ext", "qa-ext", &wd, "hi",
            ))
            .await
            .unwrap();

        // Tasks list
        let tlist = h
            .acp
            .handle_route("acp.tasks.list", &json!({ "sessionId": "sess-ext" }))
            .await
            .unwrap()
            .expect("tasks.list should succeed");
        assert_eq!(tlist["refreshed"], true);
        assert_eq!(tlist["tasks"].as_array().unwrap().len(), 1);

        // Task output
        let tout = h
            .acp
            .handle_route(
                "acp.tasks.control",
                &json!({ "sessionId": "sess-ext", "taskId": "task-1", "action": "output" }),
            )
            .await
            .unwrap()
            .expect("task output should succeed");
        assert_eq!(tout["output"], "test line 1\ntest line 2");

        // Nonexistent task cancel -> recognizable "Task not found" error!
        let missing_err = h
            .acp
            .handle_route(
                "acp.tasks.control",
                &json!({ "sessionId": "sess-ext", "taskId": "does-not-exist", "action": "cancel" }),
            )
            .await
            .unwrap()
            .expect_err("nonexistent task cancel must fail");
        assert!(
            missing_err.contains("Task not found"),
            "expected recognizable not-found error, got: {missing_err}"
        );

        // Existing task cancel -> confirmed by agent
        let tcancel = h
            .acp
            .handle_route(
                "acp.tasks.control",
                &json!({ "sessionId": "sess-ext", "taskId": "task-1", "action": "cancel" }),
            )
            .await
            .unwrap()
            .expect("task cancel should succeed");
        assert_eq!(tcancel["output"], "");

        // Rate limits: 1st refresh succeeds -> cached
        let rl1 = h
            .acp
            .handle_route(
                "acp.rateLimits.refresh",
                &json!({ "sessionId": "sess-ext" }),
            )
            .await
            .unwrap()
            .expect("1st rateLimits.refresh should succeed");
        assert_eq!(rl1["refreshed"], true);

        // Rate limits: 2nd refresh fails -> returns Err AND preserves cached value with stale=true!
        let rl2_err = h
            .acp
            .handle_route(
                "acp.rateLimits.refresh",
                &json!({ "sessionId": "sess-ext" }),
            )
            .await
            .unwrap()
            .expect_err("2nd rateLimits.refresh must fail on upstream error");
        assert!(rl2_err.contains("503"));
        let inspect_rl = h
            .acp
            .handle_route(
                "acp.extensions.inspect",
                &json!({ "sessionId": "sess-ext", "agentId": "qa-ext" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            inspect_rl
                .pointer("/state/rateLimits/rateLimits/0/limitId")
                .and_then(Value::as_str),
            Some("tier-pro"),
            "previous cached rate limit bucket MUST be preserved on refresh failure"
        );
        assert_eq!(
            inspect_rl
                .pointer("/state/rateLimits/stale")
                .and_then(Value::as_bool),
            Some(true),
            "cached rate limits must be marked stale on refresh failure"
        );
        assert!(
            inspect_rl
                .pointer("/state/rateLimits/error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains("503")
        );

        // Goal control: set -> pause -> clear confirmed from agent responses
        let g1 = h
            .acp
            .handle_route(
                "acp.goal.control",
                &json!({ "sessionId": "sess-ext", "action": "set", "objective": "Ship A06" }),
            )
            .await
            .unwrap()
            .expect("goal set should succeed");
        assert_eq!(g1["started"], true);
        assert_eq!(
            g1.pointer("/goal/status").and_then(Value::as_str),
            Some("active")
        );

        let g2 = h
            .acp
            .handle_route(
                "acp.goal.control",
                &json!({ "sessionId": "sess-ext", "action": "pause" }),
            )
            .await
            .unwrap()
            .expect("goal pause should succeed");
        assert_eq!(
            g2.pointer("/goal/status").and_then(Value::as_str),
            Some("paused")
        );

        let g3 = h
            .acp
            .handle_route(
                "acp.goal.control",
                &json!({ "sessionId": "sess-ext", "action": "clear" }),
            )
            .await
            .unwrap()
            .expect("goal clear should succeed");
        assert!(g3["goal"].is_null());

        let ext_log = h.read_jsonl(&log_ext);
        let methods: Vec<&str> = ext_log
            .iter()
            .filter_map(|e| e.get("method").and_then(Value::as_str))
            .collect();
        assert!(methods.contains(&"_lody/subagents/list"));
        assert!(methods.contains(&"_lody/subagents/output"));
        assert!(methods.contains(&"_lody/subagents/cancel"));
        assert!(methods.contains(&"_lody/rate_limits/get"));
        assert!(methods.contains(&"_lody/session/goal"));

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a12_cross_turn_duplicate_permission_id_not_swallowed_and_same_turn_deduped() {
        let h = TestAcpHarness::new();
        let reply_log = h._tmp.path().join("a12_replies.jsonl");
        let script = h.write_mock_agent(
            "mock_a12.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';

const replyLog = process.env.REPLY_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const waiters = new Map();
let turn = 0;

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (!msg.method && msg.id !== undefined) {
    fs.appendFileSync(replyLog, JSON.stringify({ turn, ...msg }) + '\n');
    const cb = waiters.get(String(msg.id));
    if (cb) {
      waiters.delete(String(msg.id));
      cb(msg);
    }
    return;
  }
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a12' } });
  } else if (msg.method === 'session/prompt') {
    turn += 1;
    const myTurn = turn;
    const prompt = msg.params?.prompt?.[0]?.text ?? '';
    const req71 = {
      jsonrpc: '2.0',
      id: 71,
      method: 'session/request_permission',
      params: {
        sessionId: 'rem-a12',
        toolCall: { toolCallId: `tc-${myTurn}`, title: `Action ${myTurn}`, kind: 'execute' },
        options: [{ optionId: 'reject_once', kind: 'reject_once', name: 'Reject' }]
      }
    };
    waiters.set('71', (reply) => {
      const out = reply.result?.outcome?.outcome ?? 'err';
      const opt = reply.result?.outcome?.optionId ?? '';
      send({
        jsonrpc: '2.0',
        method: 'session/update',
        params: {
          sessionId: 'rem-a12',
          update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `t${myTurn}:${out}:${opt}` } }
        }
      });
      send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
    });
    send(req71);
    if (prompt === 'WITH_SAME_TURN_DUP') {
      send(req71);
    }
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-a12",
            &script,
            json!({ "REPLY_LOG": reply_log.display().to_string() }),
        )
        .await;
        let wd = h.workdir.display().to_string();

        let popup_calls = Arc::new(AtomicUsize::new(0));
        for (i, prompt) in ["TURN1", "WITH_SAME_TURN_DUP", "TURN3"].iter().enumerate() {
            let pc = Arc::clone(&popup_calls);
            let mut req = AcpSessionPromptRequest::new("sess-a12", "qa-a12", &wd, *prompt);
            req.on_permission_request = Some(Arc::new(move |p| {
                pc.fetch_add(1, Ordering::SeqCst);
                assert_eq!(p.request_id, json!(71));
                Box::pin(async { AcpPermissionDecision::RejectOnce })
            }));
            let out = h.acp.run_acp_session_prompt(req).await.expect("turn ok");
            assert_eq!(out.status, AcpPromptStatus::Completed);
            assert_eq!(out.text, format!("t{}:selected:reject_once", i + 1));
        }

        // Exactly 3 popups & 3 JSON-RPC replies across 3 turns (same-turn duplicate in turn 2 deduped!)
        assert_eq!(popup_calls.load(Ordering::SeqCst), 3);
        let replies = h.read_jsonl(&reply_log);
        assert_eq!(
            replies.len(),
            3,
            "expected 1 reply per turn for id=71: {replies:?}"
        );
        assert_eq!(replies[0]["turn"], 1);
        assert_eq!(replies[1]["turn"], 2);
        assert_eq!(replies[2]["turn"], 3);

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a13_desktop_message_file_image_and_embedded_text_attachments_and_error_distinction() {
        let h = TestAcpHarness::new();
        let prompt_log = h._tmp.path().join("a13_prompts.jsonl");
        let script_full = h.write_mock_agent(
            "mock_a13_full.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const logPath = process.env.PROMPT_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        protocolVersion: 1,
        agentCapabilities: { promptCapabilities: { image: true, embeddedContext: true } }
      }
    });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a13-full' } });
  } else if (msg.method === 'session/prompt') {
    fs.appendFileSync(logPath, JSON.stringify(msg.params.prompt) + '\n');
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'ok' } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        );
        let script_no_caps = h.write_mock_agent(
            "mock_a13_nocaps.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const logPath = process.env.PROMPT_LOG;
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: { promptCapabilities: { image: false, embeddedContext: false } } } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a13-nocaps' } });
  } else if (msg.method === 'session/prompt') {
    fs.appendFileSync(logPath, JSON.stringify(msg.params.prompt) + '\n');
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'ok-nocaps' } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-a13-full",
            &script_full,
            json!({ "PROMPT_LOG": prompt_log.display().to_string() }),
        )
        .await;
        h.register_manual_node_agent(
            "qa-a13-nocaps",
            &script_no_caps,
            json!({ "PROMPT_LOG": prompt_log.display().to_string() }),
        )
        .await;

        // Create a real tiny PNG file + real UTF-8 text file on disk
        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let png_path = h.workdir.join("tiny.png");
        std::fs::write(&png_path, png_bytes).unwrap();
        let expected_b64 =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png_bytes);

        let txt_path = h.workdir.join("notes.txt");
        std::fs::write(&txt_path, "path-only utf8 body 🚀").unwrap();

        let missing_path = h.workdir.join("deleted.png");

        let wd = h.workdir.display().to_string();

        // 1. Capable agent receives real ACP `image` (from desktop `path`) + `resource` (both inline `content` and `path`-only)
        let mut req1 = AcpSessionPromptRequest::new("sess-a13-1", "qa-a13-full", &wd, "photo");
        req1.raw_content = Some(json!({
            "text": "photo",
            "files": [
                { "name": "tiny.png", "path": png_path.display().to_string(), "mimeType": "image/png" },
                { "name": "inline.md", "path": h.workdir.join("inline.md").display().to_string(), "mimeType": "text/markdown", "content": "# Hello ACP" },
                { "name": "notes.txt", "path": txt_path.display().to_string(), "mimeType": "text/plain" },
                { "name": "deleted.png", "path": missing_path.display().to_string(), "mimeType": "image/png" },
            ]
        }));
        let out1 = h.acp.run_acp_session_prompt(req1).await.unwrap();
        assert_eq!(out1.text, "ok");

        // 2. Incapable agent gets capability-unsupported notice for image + text-block fallback for UTF-8 file
        let mut req2 = AcpSessionPromptRequest::new("sess-a13-2", "qa-a13-nocaps", &wd, "fallback");
        req2.raw_content = Some(json!({
            "text": "fallback",
            "files": [
                { "name": "tiny.png", "path": png_path.display().to_string(), "mimeType": "image/png" },
                { "name": "notes.txt", "path": txt_path.display().to_string(), "mimeType": "text/plain" },
            ]
        }));
        let out2 = h.acp.run_acp_session_prompt(req2).await.unwrap();
        assert_eq!(out2.text, "ok-nocaps");

        let logged = h.read_jsonl(&prompt_log);
        assert_eq!(logged.len(), 2);

        let p1 = logged[0].as_array().unwrap();
        let img_blk = p1
            .iter()
            .find(|b| b["type"] == "image")
            .expect("image block sent");
        assert_eq!(img_blk["mimeType"], "image/png");
        assert_eq!(img_blk["data"], expected_b64);

        let res_blks: Vec<&Value> = p1.iter().filter(|b| b["type"] == "resource").collect();
        assert_eq!(
            res_blks.len(),
            2,
            "expected 2 embedded resource blocks: {p1:?}"
        );
        assert!(res_blks.iter().any(|r| {
            r.pointer("/resource/text") == Some(&json!("# Hello ACP"))
                && r.pointer("/resource/mimeType") == Some(&json!("text/markdown"))
        }));
        assert!(res_blks.iter().any(|r| {
            r.pointer("/resource/text") == Some(&json!("path-only utf8 body 🚀"))
                && r.pointer("/resource/uri")
                    .and_then(Value::as_str)
                    .is_some_and(|u| u.starts_with("file://"))
        }));
        let p1_text = p1[0]["text"].as_str().unwrap();
        assert!(
            p1_text.contains("failed to read file"),
            "missing file must report read failure, not agent unsupport: {p1_text}"
        );
        assert!(
            !p1_text.contains("unsupported by ACP agent"),
            "must never blame ACP agent when host read failed: {p1_text}"
        );

        let p2 = logged[1].as_array().unwrap();
        assert!(p2.iter().all(|b| b["type"] == "text"));
        let p2_text = p2[0]["text"].as_str().unwrap();
        assert!(p2_text.contains("does not support image attachments"));
        assert!(p2_text.contains("path-only utf8 body 🚀"));

        // 3. Oversized attachment check via direct `build_prompt_blocks`
        let caps_full = AcpNegotiatedCapabilities {
            prompt_image: true,
            prompt_embedded_context: true,
            ..Default::default()
        };
        let huge_text = "a".repeat(MAX_ACP_TEXT_RESOURCE_BYTES + 16);
        let over_blocks = build_prompt_blocks(
            "big",
            Some(
                &json!({ "files": [{ "name": "huge.txt", "path": "", "mimeType": "text/plain", "content": huge_text }] }),
            ),
            &caps_full,
        );
        assert!(
            over_blocks[0]["text"]
                .as_str()
                .unwrap()
                .contains("exceeds limit")
        );

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a14_shared_mcp_servers_passed_on_new_load_resume_and_extension_reconnect_without_secret_leaks()
     {
        let h = TestAcpHarness::new();
        let log_path = h._tmp.path().join("a14_mcp.jsonl");
        let script = h.write_mock_agent(
            "mock_a14.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const logPath = process.env.MCP_LOG;
const mode = process.env.MODE || 'load';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    const caps = mode === 'resume'
      ? { sessionCapabilities: { resume: {} }, mcpCapabilities: { http: false, sse: false } }
      : { loadSession: true, mcpCapabilities: { http: true, sse: false }, _meta: { lody: { subagents: { list: true } } } };
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: caps } });
  } else if (msg.method === 'session/new' || msg.method === 'session/load' || msg.method === 'session/resume') {
    fs.appendFileSync(logPath, JSON.stringify({ method: msg.method, mcpServers: msg.params?.mcpServers }) + '\n');
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: msg.params?.sessionId || 'rem-a14-1' } });
  } else if (msg.method === 'session/prompt') {
    send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: msg.params.sessionId, update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'ok' } } } });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  } else if (msg.method === '_lody/subagents/list') {
    send({ jsonrpc: '2.0', id: msg.id, result: { tasks: [] } });
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-a14-load",
            &script,
            json!({ "MCP_LOG": log_path.display().to_string(), "MODE": "load" }),
        )
        .await;
        h.register_manual_node_agent(
            "qa-a14-resume",
            &script,
            json!({ "MCP_LOG": log_path.display().to_string(), "MODE": "resume" }),
        )
        .await;

        // Seed mcp_servers: selected enabled stdio, selected enabled http, selected enabled sse,
        // unselected enabled stdio, selected disabled stdio!
        let now = now_ms();
        with_main_db(&h.storage, &h.db_handle, |conn| {
            let entries = [
                ("qa-stdio", json!({ "type": "stdio", "enabled": true, "command": "echo", "args": ["QA"], "env": { "SECRET_TOKEN": "top-secret-value-123" } })),
                ("qa-http", json!({ "type": "http", "enabled": true, "baseUrl": "https://mcp.example.com/rpc", "customHeaders": { "Authorization": "Bearer hdr-secret-999" } })),
                ("qa-sse", json!({ "type": "sse", "enabled": true, "baseUrl": "https://mcp.example.com/sse" })),
                ("unselected-stdio", json!({ "type": "stdio", "enabled": true, "command": "echo", "args": ["NO"] })),
                ("disabled-stdio", json!({ "type": "stdio", "enabled": false, "command": "echo", "args": ["OFF"] })),
            ];
            for (i, (name, cfg)) in entries.iter().enumerate() {
                conn.execute(
                    "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![name, cfg.to_string(), i as i64, now],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .unwrap();

        // Select enabled stdio, enabled http, enabled sse, disabled stdio, and nonexistent/deleted server
        h.acp
            .handle_route(
                "config.setAcpSharedMcpSelections",
                &json!({ "selections": ["qa-stdio", "qa-http", "qa-sse", "disabled-stdio", "deleted-server"] }),
            )
            .await
            .unwrap()
            .unwrap();

        let wd = h.workdir.display().to_string();

        // Path 1: session/new (http=true, sse=false -> receives qa-stdio + qa-http ONLY)
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a14-1",
                "qa-a14-load",
                &wd,
                "hi",
            ))
            .await
            .unwrap();

        // Path 2: session/load after disconnect
        h.acp.disconnect_session("sess-a14-1").await;
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a14-1",
                "qa-a14-load",
                &wd,
                "hi2",
            ))
            .await
            .unwrap();

        // Path 3: extension reconnect (`acp.tasks.list` after disconnect)
        h.acp.disconnect_session("sess-a14-1").await;
        h.acp
            .handle_route("acp.tasks.list", &json!({ "sessionId": "sess-a14-1" }))
            .await
            .unwrap()
            .unwrap();

        // Path 4: session/resume (http=false, sse=false -> receives qa-stdio ONLY)
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a14-2",
                "qa-a14-resume",
                &wd,
                "r1",
            ))
            .await
            .unwrap();
        h.acp.disconnect_session("sess-a14-2").await;
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-a14-2",
                "qa-a14-resume",
                &wd,
                "r2",
            ))
            .await
            .unwrap();

        let logs = h.read_jsonl(&log_path);
        assert_eq!(
            logs.len(),
            5,
            "expected new, load, ext-load, new(resume), resume: {logs:?}"
        );
        // Calls 0, 1, 2 (qa-a14-load with http=true, sse=false)
        for idx in 0..3 {
            let names: Vec<&str> = logs[idx]["mcpServers"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["name"].as_str())
                .collect();
            assert_eq!(names, vec!["qa-stdio", "qa-http"], "call #{idx}: {logs:?}");
        }
        assert_eq!(logs[0]["method"], "session/new");
        assert_eq!(logs[1]["method"], "session/load");
        assert_eq!(logs[2]["method"], "session/load");
        // Calls 3, 4 (qa-a14-resume with http=false, sse=false -> stdio ONLY!)
        for idx in 3..5 {
            let names: Vec<&str> = logs[idx]["mcpServers"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["name"].as_str())
                .collect();
            assert_eq!(names, vec!["qa-stdio"], "call #{idx}: {logs:?}");
        }
        assert_eq!(logs[4]["method"], "session/resume");

        // Verify safe log summary NEVER exposes raw env/header values!
        let summary = serde_json::to_string(&summarize_mcp_servers_for_log(
            logs[0]["mcpServers"].as_array().unwrap(),
        ))
        .unwrap();
        assert!(summary.contains("SECRET_TOKEN"));
        assert!(!summary.contains("top-secret-value-123"));
        assert!(!summary.contains("hdr-secret-999"));

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a15_elicitation_create_list_respond_accept_decline_cancel_and_disconnect_cleanup() {
        let h = TestAcpHarness::new();
        let script = h.write_mock_agent(
            "mock_a15.mjs",
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const waiters = new Map();
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (!msg.method && msg.id !== undefined) {
    const cb = waiters.get(String(msg.id));
    if (cb) {
      waiters.delete(String(msg.id));
      cb(msg);
    }
    return;
  }
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a15' } });
  } else if (msg.method === 'session/prompt') {
    const p = msg.params?.prompt?.[0]?.text ?? '';
    if (p === 'ELICIT' || p === 'COMPLETE') {
      waiters.set('81', (reply) => {
        const res = reply.result ?? {};
        const txt = `elicit:${res.action}:${res.content?.username ?? ''}`;
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'rem-a15', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: txt } } } });
        send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
      });
      send({
        jsonrpc: '2.0',
        id: 81,
        method: 'elicitation/create',
        params: {
          sessionId: 'rem-a15',
          mode: 'form',
          elicitationId: 'form-81',
          message: 'Enter your username',
          requestedSchema: {
            type: 'object',
            required: ['username'],
            properties: {
              username: { type: 'string', title: 'Username' }
            }
          }
        }
      });
      if (p === 'COMPLETE') {
        send({ jsonrpc: '2.0', method: 'elicitation/complete', params: { sessionId: 'rem-a15', elicitationId: 'form-81' } });
      }
    } else if (p === 'PERM') {
      waiters.set('82', (reply) => {
        const out = reply.result?.outcome?.outcome ?? '';
        send({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'rem-a15', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `perm:${out}` } } } });
        send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
      });
      send({
        jsonrpc: '2.0',
        id: 82,
        method: 'session/request_permission',
        params: {
          sessionId: 'rem-a15',
          toolCall: { toolCallId: 'p1', title: 'Run' },
          options: [{ optionId: 'allow_once', kind: 'allow_once', name: 'Allow' }]
        }
      });
    }
  }
});
"#,
        );
        h.register_manual_node_agent("qa-a15", &script, json!({}))
            .await;
        let wd = h.workdir.display().to_string();

        let acp_arc = Arc::new(h.acp);

        let completed = tokio::time::timeout(
            Duration::from_secs(3),
            acp_arc.run_acp_session_prompt(AcpSessionPromptRequest::new(
                "sess-early",
                "qa-a15",
                &wd,
                "COMPLETE",
            )),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(completed.text, "elicit:cancel:");
        assert!(acp_arc.elicitations.lock().unwrap().is_empty());

        // Helper to wait for pending elicitation and respond
        for (action, content, expected) in [
            (
                "accept",
                Some(json!({ "username": "alice" })),
                "elicit:accept:alice",
            ),
            ("decline", None, "elicit:decline:"),
            ("cancel", None, "elicit:cancel:"),
        ] {
            let acp_prompt = Arc::clone(&acp_arc);
            let wd_c = wd.clone();
            let prompt_task = tokio::spawn(async move {
                acp_prompt
                    .run_acp_session_prompt(AcpSessionPromptRequest::new(
                        "sess-a15", "qa-a15", &wd_c, "ELICIT",
                    ))
                    .await
                    .unwrap()
            });

            // Poll `acp.elicitation.list` until the form appears
            let mut req_id = String::new();
            for _ in 0..80 {
                let list = acp_arc
                    .handle_route("acp.elicitation.list", &json!({}))
                    .await
                    .unwrap()
                    .unwrap();
                let reqs = list["requests"].as_array().unwrap();
                if !reqs.is_empty() {
                    assert_eq!(reqs.len(), 1);
                    assert_eq!(reqs[0]["message"], "Enter your username");
                    assert_eq!(reqs[0]["fields"][0]["name"], "username");
                    assert_eq!(reqs[0]["fields"][0]["required"], true);
                    req_id = reqs[0]["requestId"].as_str().unwrap().to_string();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            assert!(
                !req_id.is_empty(),
                "elicitation never arrived for action={action}"
            );

            let mut resp_payload = json!({ "requestId": req_id, "action": action });
            if let Some(c) = content {
                resp_payload["content"] = c;
            }
            let r = acp_arc
                .handle_route("acp.elicitation.respond", &resp_payload)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(r["resolved"], true);

            let out = prompt_task.await.unwrap();
            assert_eq!(out.text, expected);
        }

        // Normal permission request continues working cleanly on the same connection
        let mut perm_req = AcpSessionPromptRequest::new("sess-a15", "qa-a15", &wd, "PERM");
        perm_req.on_permission_request = Some(Arc::new(|_| {
            Box::pin(async { AcpPermissionDecision::AllowOnce })
        }));
        let perm_out = acp_arc.run_acp_session_prompt(perm_req).await.unwrap();
        assert_eq!(perm_out.text, "perm:selected");

        // Cancel / disconnect cleans up any pending elicitation so zero stale dialogs remain!
        let cancel_tok = CancellationToken::new();
        let acp_prompt2 = Arc::clone(&acp_arc);
        let wd_c2 = wd.clone();
        let tok_c = cancel_tok.clone();
        let task2 = tokio::spawn(async move {
            let mut r = AcpSessionPromptRequest::new("sess-a15", "qa-a15", &wd_c2, "ELICIT");
            r.cancel = Some(tok_c);
            acp_prompt2.run_acp_session_prompt(r).await.unwrap()
        });
        let mut saw_pending = false;
        for _ in 0..80 {
            let list = acp_arc
                .handle_route("acp.elicitation.list", &json!({}))
                .await
                .unwrap()
                .unwrap();
            if !list["requests"].as_array().unwrap().is_empty() {
                saw_pending = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(saw_pending);
        cancel_tok.cancel();
        let _ = task2.await.unwrap();

        let after_list = acp_arc
            .handle_route("acp.elicitation.list", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(
            after_list["requests"].as_array().unwrap().is_empty(),
            "stale elicitation must be cleared on cancel"
        );

        acp_arc.shutdown().await;
    }

    #[tokio::test]
    async fn a16_auth_inspect_and_start_use_real_agent_auth_methods_not_hardcoded_terminal() {
        let h = TestAcpHarness::new();
        let auth_log = h._tmp.path().join("a16_auth.jsonl");
        let script_custom = h.write_mock_agent(
            "mock_a16_custom.mjs",
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
const logPath = process.env.AUTH_LOG;
const requireAuth = process.env.REQUIRE_AUTH === '1';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  fs.appendFileSync(logPath, JSON.stringify(msg) + '\n');
  if (msg.method === 'initialize') {
    send({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        protocolVersion: 1,
        agentCapabilities: {},
        authMethods: [{ id: 'custom-login', name: 'QA Login', description: 'Protocol login' }]
      }
    });
  } else if (msg.method === 'session/new') {
    if (requireAuth) {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32000, message: 'Authentication required' } });
    } else {
      send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a16' } });
    }
  } else if (msg.method === 'authenticate') {
    if (msg.params?.methodId === 'custom-login') {
      if (fs.existsSync(logPath + '.delay')) {
        fs.writeFileSync(logPath + '.started', '');
        setTimeout(() => send({ jsonrpc: '2.0', id: msg.id, result: {} }), 3000);
      } else {
        send({ jsonrpc: '2.0', id: msg.id, result: {} });
      }
    } else {
      send({ jsonrpc: '2.0', id: msg.id, error: { code: -32602, message: 'Invalid auth method' } });
    }
  }
});
"#,
        );
        let script_empty = h.write_mock_agent(
            "mock_a16_empty.mjs",
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [] } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a16-empty' } });
  }
});
"#,
        );
        h.register_manual_node_agent(
            "qa-a16-custom",
            &script_custom,
            json!({ "AUTH_LOG": auth_log.display().to_string(), "REQUIRE_AUTH": "1" }),
        )
        .await;
        h.register_manual_node_agent("qa-a16-empty", &script_empty, json!({}))
            .await;

        let wd = h.workdir.display().to_string();

        // 1. Agent declaring `custom-login` + requiring auth (-32000)
        let insp1 = h
            .acp
            .handle_route(
                "acpAuth.inspect",
                &json!({ "agentId": "qa-a16-custom", "workdir": wd }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(insp1["status"], "auth_required");
        let methods1 = insp1
            .pointer("/challenge/methods")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(methods1.len(), 1);
        assert_eq!(methods1[0]["id"], "custom-login");
        assert_eq!(methods1[0]["name"], "QA Login");
        assert_eq!(methods1[0]["type"], "agent");
        assert!(
            !methods1.iter().any(|m| m["id"] == "terminal-login"),
            "must NEVER hardcode terminal-login"
        );

        let cid1 = insp1.pointer("/challenge/id").unwrap().as_str().unwrap();

        // 2. Starting undeclared `terminal-login` MUST fail, NOT run normal stdio command!
        let bad_start = h
            .acp
            .handle_route(
                "acpAuth.start",
                &json!({ "challengeId": cid1, "methodId": "terminal-login" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bad_start["state"], "failed");

        // 3. Starting real protocol method `custom-login` sends ACP `authenticate` JSON-RPC!
        let ok_start = h
            .acp
            .handle_route(
                "acpAuth.start",
                &json!({ "challengeId": cid1, "methodId": "custom-login" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ok_start["state"], "succeeded");
        let logs = h.read_jsonl(&auth_log);
        assert!(logs.iter().any(|e| {
            e.get("method").and_then(Value::as_str) == Some("authenticate")
                && e.pointer("/params/methodId").and_then(Value::as_str) == Some("custom-login")
        }));

        std::fs::write(auth_log.with_extension("jsonl.delay"), "").unwrap();
        let delayed = h.acp.handle_acp_auth_start(cid1, "custom-login");
        let stop = async {
            while !auth_log.with_extension("jsonl.started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let run = h
                .acp
                .auth_runs
                .lock()
                .unwrap()
                .values()
                .find(|r| r.state == "running")
                .unwrap()
                .run_id
                .clone();
            let res = h
                .acp
                .handle_route("acpAuth.cancel", &json!({"runId":run}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(res["cancelled"], true);
        };
        let (result, _) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(delayed, stop)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap()["state"], "cancelled");

        // 4. Agent declaring `authMethods: []` returns empty methods (NEVER `terminal-login`!)
        let insp2 = h
            .acp
            .handle_route(
                "acpAuth.inspect",
                &json!({ "agentId": "qa-a16-empty", "workdir": wd }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(insp2["status"], "ready");
        assert_eq!(
            insp2
                .pointer("/challenge/methods")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            0
        );

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a19_mismatched_remote_session_notifications_are_dropped() {
        let h = TestAcpHarness::new();
        let script = h.write_mock_agent(
            "mock_a19.mjs",
            r#"
import readline from 'node:readline';
const send = (obj) => process.stdout.write(JSON.stringify(obj) + '\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    send({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1, agentCapabilities: {} } });
  } else if (msg.method === 'session/new') {
    send({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 'rem-a19-real' } });
  } else if (msg.method === 'session/prompt') {
    // Foreign session text, tool_call, and command updates MUST all be dropped!
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: 'remote-else', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'UNRELATED' } } }
    });
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: 'remote-else', update: { sessionUpdate: 'tool_call', toolCallId: 'foreign-tc', title: 'Foreign', status: 'completed' } }
    });
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: 'remote-else', update: { sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'foreign_cmd', description: 'No' }] } }
    });
    // Real active session chunk
    send({
      jsonrpc: '2.0',
      method: 'session/update',
      params: { sessionId: 'rem-a19-real', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'answer-clean' } } }
    });
    send({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } });
  }
});
"#,
        );
        h.register_manual_node_agent("qa-a19", &script, json!({}))
            .await;
        let wd = h.workdir.display().to_string();

        let seen_tools = Arc::new(AtomicUsize::new(0));
        let st = Arc::clone(&seen_tools);
        let mut req = AcpSessionPromptRequest::new("sess-a19", "qa-a19", &wd, "check");
        req.on_event = Some(Arc::new(move |ev| {
            if matches!(ev, AcpSessionEvent::ToolCall { .. }) {
                st.fetch_add(1, Ordering::SeqCst);
            }
        }));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "answer-clean");
        assert!(!out.text.contains("UNRELATED"));
        assert_eq!(seen_tools.load(Ordering::SeqCst), 0);
        assert!(h.acp.get_session_commands("sess-a19").is_empty());
        assert_eq!(h.acp.mismatched_session_notification_count(), 3);

        h.acp.shutdown().await;
    }

    #[test]
    fn a23_concise_acp_error_strips_multiline_js_stack_trace_and_keeps_detail() {
        let raw = "AI_APICallError: 请求参数 max_tokens 无效\n    at Object.doStream (file:///Users/dev/node_modules/@ai-sdk/openai/dist/index.mjs:123:45)\n    at async runTurn (file:///Users/dev/dimcode/dist/agent.mjs:88:12)\n    at node:internal/process/task_queues:95:5";
        let (headline, detail) = format_concise_acp_error(raw);
        assert!(
            headline.contains("请求参数 max_tokens 无效"),
            "headline: {headline}"
        );
        assert!(
            !headline.contains("file:///"),
            "stack trace leaked into headline: {headline}"
        );
        assert!(
            !headline.contains("at Object.doStream"),
            "stack frame leaked into headline: {headline}"
        );
        let detail_str = detail.expect("diagnostic detail preserved");
        assert!(detail_str.contains("at Object.doStream"));
    }

    #[test]
    fn a24_single_pass_acp_error_strips_code_excerpts_dedups_and_truncates_utf8() {
        // 1. Real dim-style numbered code excerpt + caret + stack + JS props + secret + Chinese reason
        let stderr = concat!(
            "file:///Users/dev/dim/dist/index.mjs:117360\n",
            "117359 |   const err = new APICallError({\n",
            "117360 |       text: responseBody,\n",
            "              ^\n",
            "AI_APICallError: 请求参数 max_tokens 无效\n",
            "    at Object.doStream (file:///Users/dev/dim/dist/index.mjs:117360:15)\n",
            "    at async runTurn (file:///Users/dev/dim/dist/agent.mjs:88:12)\n",
            "{\n",
            "  url: 'https://api.example.com/v1/chat/completions',\n",
            "  statusCode: 400,\n",
            "  responseBody: '{\"error\":{\"message\":\"请求参数 max_tokens 无效\"}}',\n",
            "  authorization: 'Bearer sk-supersecret123456789',\n",
            "  isRetryable: false\n",
            "}\n",
            "Node.js v22.14.0"
        );
        let outcome = classify_prompt_outcome(
            Ok(json!({ "stopReason": "refusal" })),
            String::new(),
            None,
            None,
            sanitize_acp_diagnostic(stderr, MAX_STDERR_RING_BYTES),
            "rem-a24".into(),
            false,
            None,
        );
        assert_eq!(outcome.status, AcpPromptStatus::Refused);
        let headline = outcome.error.as_deref().expect("composed headline");
        assert_eq!(
            headline.matches("请求参数 max_tokens 无效").count(),
            1,
            "reason must appear exactly once: {headline}"
        );
        assert!(
            !headline.contains("117360"),
            "code line number leaked: {headline}"
        );
        assert!(
            !headline.contains("responseBody"),
            "code excerpt leaked: {headline}"
        );
        assert!(
            !headline.contains("at Object.doStream"),
            "stack leaked: {headline}"
        );
        assert!(headline.chars().count() <= MAX_ACP_ERROR_HEADLINE_CHARS);
        let detail = outcome
            .diagnostic_detail
            .as_deref()
            .expect("sanitized diagnostic detail preserved");
        assert!(detail.contains("117360"));
        assert!(!detail.contains("sk-supersecret123456789"));
        assert!(detail.contains("[REDACTED]"));

        // 2. Short no-stack error -> clean headline, no redundant detail
        let (short_h, short_d) = format_concise_acp_error("Invalid API key");
        assert_eq!(short_h, "Invalid API key");
        assert!(short_d.is_none());

        // 3. Long Chinese UTF-8 string -> safely truncated to <= 240 chars without splitting runes
        let long_cn = format!("请求参数 max_tokens 无效：{}", "参数说明".repeat(90));
        let (cn_h, cn_d) = format_concise_acp_error(&long_cn);
        assert!(cn_h.chars().count() <= MAX_ACP_ERROR_HEADLINE_CHARS);
        assert!(cn_h.ends_with('…'));
        assert!(cn_h.contains("请求参数 max_tokens 无效"));
        assert!(cn_d.is_some());

        // 4. Re-composing overlapping base + stderr is idempotent and never duplicates
        let (dedup_h, _) = compose_acp_error_summary(
            Some("ACP agent refused the prompt: AI_APICallError: 请求参数 max_tokens 无效"),
            Some("AI_APICallError: 请求参数 max_tokens 无效\n请求参数 max_tokens 无效"),
            "ACP agent refused the prompt",
        );
        assert_eq!(dedup_h.matches("请求参数 max_tokens 无效").count(), 1);
    }
}
