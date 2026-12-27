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
pub type AcpPermissionCallback =
    Arc<dyn Fn(AcpPermissionPrompt) -> AcpBoxFuture<AcpPermissionDecision> + Send + Sync>;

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
    pub on_permission_request: Option<AcpPermissionCallback>,
    pub cancel: Option<CancellationToken>,
    pub permission_timeout: Option<Duration>,
    pub prompt_timeout: Option<Duration>,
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
            on_permission_request: None,
            cancel: None,
            permission_timeout: None,
            prompt_timeout: None,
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
            self.bytes
                .extend(&chunk[chunk.len() - self.max_bytes..]);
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
    workdir: String,
    remote_session_id: String,
    #[allow(dead_code)]
    connection_id: String,
    capabilities: AcpNegotiatedCapabilities,
    next_rpc_id: u64,
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    reader: BufReader<tokio::process::ChildStdout>,
    stderr_buf: Arc<Mutex<BoundedStderrBuffer>>,
    replied_server_req_ids: HashSet<String>,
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
    stdin_tx: mpsc::UnboundedSender<String>,
    cancel_tx: Option<oneshot::Sender<()>>,
}

#[derive(Debug, Clone)]
struct AcpLaunchSpec {
    program: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    display_name: String,
}

/// External Agent Client Protocol (ACP) Runtime, Registry & Auth Governance.
pub struct AcpService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    #[allow(dead_code)]
    infra: Arc<InfraServices>,
    tools: Arc<ToolsAndToolchainsService>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    challenges: Mutex<HashMap<String, Value>>,
    auth_runs: Arc<Mutex<HashMap<String, AcpAuthRunState>>>,
    active_auth_procs: Arc<Mutex<HashMap<String, ActiveAuthProcess>>>,
    elicitations: Mutex<HashMap<String, Value>>,
    extension_states: Mutex<HashMap<String, Value>>,
    live_sessions: Mutex<HashMap<String, Arc<AsyncMutex<LiveAcpSession>>>>,
    permission_handler: RwLock<Option<AcpPermissionCallback>>,
    elicitation_version: AtomicU64,
    auth_version_clock: Arc<AtomicI64>,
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
            challenges: Mutex::new(HashMap::new()),
            auth_runs: Arc::new(Mutex::new(HashMap::new())),
            active_auth_procs: Arc::new(Mutex::new(HashMap::new())),
            elicitations: Mutex::new(HashMap::new()),
            extension_states: Mutex::new(HashMap::new()),
            live_sessions: Mutex::new(HashMap::new()),
            permission_handler: RwLock::new(None),
            elicitation_version: AtomicU64::new(1),
            auth_version_clock: Arc::new(AtomicI64::new(now_ms())),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_permission_handler(&self, handler: AcpPermissionCallback) {
        if let Ok(mut g) = self.permission_handler.write() {
            *g = Some(handler);
        }
    }

    fn http_client(&self, timeout_secs: u64) -> reqwest::Client {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .unwrap_or_default()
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
        if let Some(ctx) = self.ctx.get() {
            if let Some(p) = ctx.resolve_resource(rel) {
                return Some(p);
            }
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

    /// Checks whether a turn can be retried after reconnect: rejected/refused/completed prompts
    /// are NEVER replayed, and reconnect attempts are bounded to at-most-once (`<= 1`).
    pub fn can_retry_turn(&self, turn_id: &str, reconnect_attempts: u8) -> bool {
        if reconnect_attempts >= 1 {
            return false;
        }
        let row: Option<(String, Option<String>)> =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.query_row(
                    "SELECT status, stop_reason FROM acp_turns WHERE id = ?1",
                    params![turn_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())
            })
            .ok()
            .flatten();
        match row {
            Some((st, stop_reason)) => {
                !matches!(st.as_str(), "rejected" | "refused" | "completed")
                    && !matches!(stop_reason.as_deref(), Some("rejected" | "refusal" | "refused"))
            }
            None => true,
        }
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
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    if let Some(arr) = parsed.get("agents").and_then(Value::as_array) {
                        if !arr.is_empty() {
                            return arr.clone();
                        }
                    }
                }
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
            let dist = agent.get("distribution").cloned().unwrap_or_else(|| json!({}));

            // Check binary distribution first
            if let Some(bin_map) = dist.get("binary").and_then(Value::as_object) {
                for key in Self::current_platform_target_keys() {
                    if let Some(target) = bin_map.get(key) {
                        let cmd_rel = target
                            .get("cmd")
                            .and_then(Value::as_str)
                            .unwrap_or(agent_id);
                        let install_dir = self
                            .storage
                            .user_data_dir
                            .join("acp-agents")
                            .join(agent_id);
                        let installed_bin = install_dir.join(cmd_rel.trim_start_matches("./"));
                        let program = if installed_bin.is_file() {
                            installed_bin.display().to_string()
                        } else {
                            self.tools
                                .rewrite_command(cmd_rel.trim_start_matches("./"))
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
            if let Some(npx) = dist.get("npx").and_then(Value::as_object) {
                if let Some(pkg) = npx.get("package").and_then(Value::as_str) {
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
            }
            // Check uvx distribution
            if let Some(uvx) = dist.get("uvx").and_then(Value::as_object) {
                if let Some(pkg) = uvx.get("package").and_then(Value::as_str) {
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
        }

        Err(format!("ACP agent `{agent_id}` not found in registry or manual agents"))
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
        let dist = agent.get("distribution").cloned().unwrap_or_else(|| json!({}));
        let install_dir = self
            .storage
            .user_data_dir
            .join("acp-agents")
            .join(agent_id);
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
            .http_client(120)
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
            let mut archive = zip::ZipArchive::new(cursor)
                .map_err(|e| format!("Invalid ZIP archive: {e}"))?;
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
            if bin_path.is_file() {
                if let Ok(meta) = std::fs::metadata(&bin_path) {
                    let mut perm = meta.permissions();
                    perm.set_mode(perm.mode() | 0o755);
                    let _ = std::fs::set_permissions(&bin_path, perm);
                }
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

    /// Terminates all live ACP subprocesses cleanly (e.g. on application shutdown).
    pub async fn shutdown(&self) {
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

    fn load_persisted_binding(&self, local_session_id: &str) -> Result<Option<PersistedAcpBinding>, String> {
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
                    if workdir.is_empty() {
                        if let Some(d) = ns_dir {
                            workdir = d.trim().to_string();
                        }
                    }
                }
            }
            if agent_id.is_empty() || agent_id == "acp" {
                return Ok(None);
            }
            let config_json =
                serde_json::from_str::<Value>(&raw_cfg).unwrap_or_else(|_| json!({}));
            Ok(Some(PersistedAcpBinding {
                agent_id,
                workdir,
                remote_session_id,
                config_json,
            }))
        })
    }

    fn persist_session_binding(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
        remote_session_id: &str,
        capabilities: &AcpNegotiatedCapabilities,
        resume_notice: Option<&str>,
        status: &str,
    ) -> Result<(), String> {
        let fp = Self::session_fingerprint(agent_id, Some(workdir), remote_session_id);
        let now = now_ms();
        let caps_val = serde_json::to_value(capabilities).unwrap_or_else(|_| json!({}));
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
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
    ) -> Result<
        (
            tokio::process::Child,
            tokio::process::ChildStdin,
            BufReader<tokio::process::ChildStdout>,
            Arc<Mutex<BoundedStderrBuffer>>,
            AcpNegotiatedCapabilities,
            u64,
            HashSet<String>,
        ),
        String,
    > {
        let spec = self.resolve_launch_spec(agent_id)?;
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

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed spawning ACP agent `{agent_id}` (`{}`): {e}",
                spec.program
            )
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("ACP agent `{agent_id}` stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("ACP agent `{agent_id}` stdout unavailable"))?;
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
        let mut replied_ids = HashSet::new();

        // 1. initialize
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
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
            return Err(format_error_with_stderr(
                &format!("ACP agent `{agent_id}` initialize send failed: {err}"),
                stderr_note.as_deref(),
            ));
        }

        let init_res = exchange_acp_rpc(
            &mut stdin,
            &mut reader,
            &mut replied_ids,
            1,
            DEFAULT_INIT_TIMEOUT,
            None,
            local_session_id,
            "",
            agent_id,
            None,
            DEFAULT_PERMISSION_TIMEOUT,
            |_, _| {},
        )
        .await;
        let init_val = match init_res {
            Ok(v) => v,
            Err(rpc_err) => {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                return Err(format_error_with_stderr(
                    &format!("ACP agent `{agent_id}` initialize failed: {}", rpc_err.message()),
                    stderr_note.as_deref(),
                ));
            }
        };
        let capabilities = parse_negotiated_capabilities(&init_val);
        Ok((
            child,
            stdin,
            reader,
            stderr_buf,
            capabilities,
            2,
            replied_ids,
        ))
    }

    async fn ensure_live_session_for_prompt(
        &self,
        local_session_id: &str,
        agent_id: &str,
        workdir: &str,
    ) -> Result<(Arc<AsyncMutex<LiveAcpSession>>, bool, Option<String>), String> {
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
        let persisted = self.load_persisted_binding(local_session_id)?;
        let prev_remote_sid = persisted
            .as_ref()
            .filter(|b| {
                b.agent_id == agent_id && (b.workdir.is_empty() || b.workdir == workdir)
            })
            .map(|b| b.remote_session_id.clone());

        // 3. Spawn process & initialize (capture fresh negotiated capabilities).
        let (mut child, mut stdin, mut reader, stderr_buf, capabilities, mut next_id, mut replied_ids) =
            self.spawn_and_initialize(local_session_id, agent_id, workdir)
                .await?;

        let mut resumed = false;
        let mut resume_notice: Option<String> = None;
        let mut remote_session_id: Option<String> = None;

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
                        "mcpServers": [],
                    }
                });
                let load_result = match send_acp_line(&mut stdin, &load_req).await {
                    Ok(()) => {
                        // Suppress historical replay notifications emitted during session/load!
                        exchange_acp_rpc(
                            &mut stdin,
                            &mut reader,
                            &mut replied_ids,
                            load_id,
                            DEFAULT_SESSION_TIMEOUT,
                            None,
                            local_session_id,
                            &prev_rid,
                            agent_id,
                            None,
                            DEFAULT_PERMISSION_TIMEOUT,
                            |_, _| {},
                        )
                        .await
                        .map_err(|e| e.message())
                    }
                    Err(e) => Err(e),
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
                        remote_session_id = Some(loaded_rid);
                        resumed = true;
                    }
                    Err(err) => {
                        resume_notice = Some(format!(
                            "Failed to resume ACP session `{prev_rid}` via session/load ({err}); created a new remote session."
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
                        "mcpServers": [],
                    }
                });
                let resume_result = match send_acp_line(&mut stdin, &resume_req).await {
                    Ok(()) => exchange_acp_rpc(
                        &mut stdin,
                        &mut reader,
                        &mut replied_ids,
                        resume_id,
                        DEFAULT_SESSION_TIMEOUT,
                        None,
                        local_session_id,
                        &prev_rid,
                        agent_id,
                        None,
                        DEFAULT_PERMISSION_TIMEOUT,
                        |_, _| {},
                    )
                    .await
                    .map_err(|e| e.message()),
                    Err(e) => Err(e),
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
                        remote_session_id = Some(loaded_rid);
                        resumed = true;
                    }
                    Err(err) => {
                        resume_notice = Some(format!(
                            "Failed to resume ACP session `{prev_rid}` via session/resume ({err}); created a new remote session."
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
            let new_id = next_id;
            next_id += 1;
            let new_req = json!({
                "jsonrpc": "2.0",
                "id": new_id,
                "method": "session/new",
                "params": {
                    "cwd": workdir,
                    "mcpServers": [],
                }
            });
            if let Err(err) = send_acp_line(&mut stdin, &new_req).await {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                return Err(format_error_with_stderr(
                    &format!("ACP agent `{agent_id}` session/new send failed: {err}"),
                    stderr_note.as_deref(),
                ));
            }
            let new_res = exchange_acp_rpc(
                &mut stdin,
                &mut reader,
                &mut replied_ids,
                new_id,
                DEFAULT_SESSION_TIMEOUT,
                None,
                local_session_id,
                "",
                agent_id,
                None,
                DEFAULT_PERMISSION_TIMEOUT,
                |_, _| {},
            )
            .await;
            let new_val = match new_res {
                Ok(v) => v,
                Err(rpc_err) => {
                    let _ = child.kill().await;
                    let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let stderr_note = stderr_buf.lock().ok().and_then(|g| g.snapshot_sanitized());
                    return Err(format_error_with_stderr(
                        &format!(
                            "ACP agent `{agent_id}` session/new failed: {}",
                            rpc_err.message()
                        ),
                        stderr_note.as_deref(),
                    ));
                }
            };
            new_val
                .get("sessionId")
                .or_else(|| new_val.get("session_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .ok_or_else(|| {
                    format!(
                        "ACP agent `{agent_id}` returned session/new without a valid sessionId"
                    )
                })?
        };

        let connection_id = format!("conn-{}", uuid::Uuid::new_v4());
        self.persist_session_binding(
            local_session_id,
            agent_id,
            workdir,
            &remote_sid,
            &capabilities,
            resume_notice.as_deref(),
            "active",
        )?;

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
            workdir: workdir.to_string(),
            remote_session_id: remote_sid,
            connection_id,
            capabilities,
            next_rpc_id: next_id,
            child,
            stdin,
            reader,
            stderr_buf,
            replied_server_req_ids: replied_ids,
        }));
        if let Ok(mut g) = self.live_sessions.lock() {
            g.insert(local_session_id.to_string(), Arc::clone(&live));
        }
        Ok((live, resumed, resume_notice))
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
        let binding = self.load_persisted_binding(sid)?.ok_or_else(|| {
            format!("ACP session `{sid}` has no valid remote session binding")
        })?;
        let workdir = self.resolve_session_workdir(sid, &binding.workdir)?;

        // 3. Spawn & initialize to obtain freshly negotiated capabilities.
        let (mut child, mut stdin, mut reader, stderr_buf, capabilities, mut next_id, mut replied_ids) =
            self.spawn_and_initialize(sid, &binding.agent_id, &workdir)
                .await?;

        // 4. If agent advertises loadSession, attach to the existing remote_session_id.
        if capabilities.load_session {
            let load_id = next_id;
            next_id += 1;
            let load_req = json!({
                "jsonrpc": "2.0",
                "id": load_id,
                "method": "session/load",
                "params": {
                    "sessionId": binding.remote_session_id,
                    "cwd": workdir,
                    "mcpServers": [],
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
            if let Err(rpc_err) = exchange_acp_rpc(
                &mut stdin,
                &mut reader,
                &mut replied_ids,
                load_id,
                DEFAULT_SESSION_TIMEOUT,
                None,
                sid,
                &binding.remote_session_id,
                &binding.agent_id,
                None,
                DEFAULT_PERMISSION_TIMEOUT,
                |_, _| {},
            )
            .await
            {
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

        let connection_id = format!("conn-{}", uuid::Uuid::new_v4());
        self.persist_session_binding(
            sid,
            &binding.agent_id,
            &workdir,
            &binding.remote_session_id,
            &capabilities,
            None,
            "idle",
        )?;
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
            workdir,
            remote_session_id: binding.remote_session_id,
            connection_id,
            capabilities,
            next_rpc_id: next_id,
            child,
            stdin,
            reader,
            stderr_buf,
            replied_server_req_ids: replied_ids,
        }));
        if let Ok(mut g) = self.live_sessions.lock() {
            g.insert(sid.to_string(), Arc::clone(&live));
        }
        Ok(live)
    }

    /// Strongly-typed ACP session prompt entry point (A01–A04).
    /// Resolves the agent strictly by `req.agent_id`, validates `req.workdir`, maintains a
    /// persistent per-`local_session_id` ACP runtime with `session/load` resume across restarts,
    /// handles bidirectional `session/request_permission` requests, captures bounded redacted
    /// `stderr`, and returns a structured `AcpPromptOutcome` recorded accurately in `acp_turns`.
    pub async fn run_acp_session_prompt(
        &self,
        req: AcpSessionPromptRequest,
    ) -> Result<AcpPromptOutcome, String> {
        let local_session_id = req.local_session_id.trim().to_string();
        if local_session_id.is_empty() {
            return Err("ACP prompt requires a non-empty local_session_id".into());
        }
        let agent_id = req.agent_id.trim().to_string();
        if agent_id.is_empty() {
            return Err("ACP prompt requires a non-empty agent_id".into());
        }
        let workdir = self.resolve_session_workdir(&local_session_id, &req.workdir)?;
        // Validate agent registration up front so unknown agent errors ALWAYS name `agent_id`.
        let _ = self.resolve_launch_spec(&agent_id)?;

        let (sess_arc, resumed, resume_notice) = self
            .ensure_live_session_for_prompt(&local_session_id, &agent_id, &workdir)
            .await?;

        let effective_perm_handler = req.on_permission_request.clone().or_else(|| {
            self.permission_handler
                .read()
                .ok()
                .and_then(|g| g.clone())
        });
        let permission_timeout = req.permission_timeout.unwrap_or(DEFAULT_PERMISSION_TIMEOUT);
        let prompt_timeout = req.prompt_timeout.unwrap_or(DEFAULT_PROMPT_TIMEOUT);
        let on_chunk = req.on_chunk.clone();
        let cancel = req.cancel.clone();

        let mut ext_notifications: Vec<(String, Value)> = Vec::new();
        let mut evict_dead = false;

        let outcome = {
            let mut sess = sess_arc.lock().await;
            sess.clear_stderr();
            let remote_sid = sess.remote_session_id.clone();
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

            let send_res = send_acp_line(&mut sess.stdin, &prompt_req).await;
            let mut accumulated = String::new();

            let rpc_res = match send_res {
                Ok(()) => {
                    let LiveAcpSession {
                        stdin,
                        reader,
                        replied_server_req_ids,
                        ..
                    } = &mut *sess;
                    exchange_acp_rpc(
                        stdin,
                        reader,
                        replied_server_req_ids,
                        rpc_id,
                        prompt_timeout,
                        cancel.as_ref(),
                        &local_session_id,
                        &remote_sid,
                        &agent_id,
                        effective_perm_handler.as_ref(),
                        permission_timeout,
                        |method, params| {
                            if method == "session/update" {
                                let update = params.get("update").unwrap_or(&Value::Null);
                                let kind = update
                                    .get("sessionUpdate")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if kind == "agent_message_chunk" {
                                    if let Some(txt) = update
                                        .pointer("/content/text")
                                        .or_else(|| update.get("text"))
                                        .and_then(Value::as_str)
                                    {
                                        accumulated.push_str(txt);
                                        if let Some(ref cb) = on_chunk {
                                            cb(txt);
                                        }
                                    }
                                }
                                if update.get("_meta").is_some()
                                    || kind == "usage_update"
                                {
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

            match &rpc_res {
                Err(AcpRpcError::Cancelled) | Err(AcpRpcError::Timeout(_)) => {
                    let cancel_msg = json!({
                        "jsonrpc": "2.0",
                        "method": "session/cancel",
                        "params": { "sessionId": remote_sid }
                    });
                    let _ = send_acp_line(&mut sess.stdin, &cancel_msg).await;
                    if matches!(rpc_res, Err(AcpRpcError::Timeout(_))) {
                        sess.shutdown_child().await;
                        evict_dead = true;
                    } else {
                        // Brief grace wait for final cancelled ack; if not received cleanly, reset process.
                        let drain_res = tokio::time::timeout(Duration::from_millis(400), async {
                            let LiveAcpSession {
                                stdin,
                                reader,
                                replied_server_req_ids,
                                ..
                            } = &mut *sess;
                            exchange_acp_rpc(
                                stdin,
                                reader,
                                replied_server_req_ids,
                                rpc_id,
                                Duration::from_millis(400),
                                None,
                                &local_session_id,
                                &remote_sid,
                                &agent_id,
                                None,
                                Duration::from_millis(100),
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
                    let _ = tokio::time::timeout(Duration::from_millis(150), sess.child.wait()).await;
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
                stderr_summary,
                remote_sid,
                resumed,
                resume_notice,
            )
        };

        if evict_dead {
            self.evict_live_session_sync(&local_session_id, &agent_id);
        }

        if !ext_notifications.is_empty() {
            self.apply_extension_notifications(&local_session_id, &agent_id, &ext_notifications);
        }

        let turn_payload = json!({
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
        self.disconnect_session(&ephemeral_sid).await;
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
                            if let Some(task_val) = lody.get("task") {
                                if let Some(tid) = task_val.get("taskId").and_then(Value::as_str) {
                                    if !st.get("tasks").is_some_and(Value::is_object) {
                                        st["tasks"] = json!({});
                                    }
                                    st["tasks"][tid] = task_val.clone();
                                }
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
        if let Ok(g) = self.extension_states.lock() {
            if let Some(existing) = g.get(session_id) {
                return existing.clone();
            }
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

    fn bump_extension_revision(&self, session_id: &str, agent_id: &str, f: impl FnOnce(&mut Value)) {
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
                        replied_server_req_ids,
                        ..
                    } = &mut *sess;
                    exchange_acp_rpc(
                        stdin,
                        reader,
                        replied_server_req_ids,
                        rpc_id,
                        DEFAULT_EXTENSION_TIMEOUT,
                        None,
                        session_id,
                        &remote_sid_owned,
                        &agent_id_owned,
                        None,
                        DEFAULT_PERMISSION_TIMEOUT,
                        |method, params| {
                            if method == "session/update" {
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

                let page_entries = if let Some(arr) = res_val
                    .get("entries")
                    .or_else(|| res_val.get("messages"))
                    .or_else(|| res_val.get("items"))
                    .and_then(Value::as_array)
                {
                    normalize_history_entries(arr, all_entries.len())?
                } else if !replay_updates.is_empty() {
                    build_history_entries_from_replay(&replay_updates, all_entries.len())
                } else if res_val.is_object() {
                    Vec::new()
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
        let binding = self.load_persisted_binding(sid)?.ok_or_else(|| {
            format!("ACP session `{sid}` has no valid remote session binding")
        })?;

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
        let (imported_count, skipped_count) =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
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
                            if let Ok(meta) = serde_json::from_str::<Value>(&row.1) {
                                if let Some(fp) = meta
                                    .get("acpImportFingerprint")
                                    .and_then(Value::as_str)
                                {
                                    existing_fps.insert(fp.to_string());
                                }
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
                        let text = entry
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let entry_id = entry
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let turn_id = entry
                            .get("turnId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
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
                            if role == "assistant" {
                                if let Ok(Value::Array(blocks)) =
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
            })?;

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
                Err(format!("ACP extension request `{method}` send failed: {err}"))
            } else {
                let LiveAcpSession {
                    stdin,
                    reader,
                    replied_server_req_ids,
                    ..
                } = &mut *sess;
                match exchange_acp_rpc(
                    stdin,
                    reader,
                    replied_server_req_ids,
                    rpc_id,
                    DEFAULT_EXTENSION_TIMEOUT,
                    None,
                    session_id,
                    &remote_sid,
                    &agent_id_owned,
                    None,
                    DEFAULT_PERMISSION_TIMEOUT,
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
            // === acpAuth.* (5 routes) ===
            "acpAuth.inspect" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp-agent");
                let workdir = input
                    .get("workdir")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| self.storage.user_data_dir.display().to_string());
                let agent_name = self
                    .resolve_launch_spec(agent_id)
                    .map(|s| s.display_name)
                    .unwrap_or_else(|_| agent_id.to_string());

                let cid = format!("acp-chal-{}", uuid::Uuid::new_v4());
                let challenge = json!({
                    "id": cid,
                    "agentId": agent_id,
                    "agentName": agent_name,
                    "workdir": workdir,
                    "methods": [
                        {
                            "id": "terminal-login",
                            "name": format!("Sign in with {agent_name} CLI"),
                            "description": "Authenticate interactively using the agent CLI process",
                            "type": "terminal",
                        }
                    ],
                    "origin": "settings_probe",
                });
                if let Ok(mut g) = self.challenges.lock() {
                    g.insert(cid, challenge.clone());
                }
                Some(Ok(json!({ "challenge": challenge })))
            }
            "acpAuth.start" => {
                let cid = input
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let method_id = input
                    .get("methodId")
                    .and_then(Value::as_str)
                    .unwrap_or("terminal-login");
                let challenge = self
                    .challenges
                    .lock()
                    .ok()
                    .and_then(|g| g.get(cid).cloned());
                let Some(ch) = challenge else {
                    return Some(Err(format!("ACP auth challenge not found: {cid}")));
                };
                let agent_id = ch["agentId"].as_str().unwrap_or("acp").to_string();
                let workdir = ch["workdir"].as_str().unwrap_or("").to_string();
                let run_id = format!("acp-run-{}", uuid::Uuid::new_v4());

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
                        return Some(Ok(fail_status));
                    }
                };

                // Build auth command: prefer login subcommand for known agent CLIs when terminal-login
                let (program, args) = build_auth_command(&agent_id, method_id, &spec, &self.tools);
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
                #[cfg(unix)]
                {
                    cmd.process_group(0);
                }

                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        let err_msg = format!(
                            "Failed starting ACP auth command `{program}`: {e}"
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
                        return Some(Ok(fail_status));
                    }
                };

                let child_stdin = child.stdin.take();
                let child_stdout = child.stdout.take();
                let child_stderr = child.stderr.take();
                let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
                let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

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
                            stdin_tx,
                            cancel_tx: Some(cancel_tx),
                        },
                    );
                }

                let ctx_opt = self.ctx.get().cloned();
                let runs_arc = Arc::clone(&self.auth_runs);
                let procs_arc = Arc::clone(&self.active_auth_procs);
                let clock_arc = Arc::clone(&self.auth_version_clock);
                let cid_owned = cid.to_string();
                let run_id_owned = run_id.clone();

                // Background writer task for interactive stdin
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

                // Stream stdout chunks via `acpAuth.output`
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

                // Stream stderr chunks via `acpAuth.output`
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

                // Monitor exit or cancellation
                tokio::spawn(async move {
                    let (final_state, final_err) = tokio::select! {
                        _ = &mut cancel_rx => {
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
                    if let Ok(mut g) = runs_arc.lock() {
                        if let Some(r) = g.get_mut(&run_id_owned) {
                            r.state = final_state.clone();
                            r.error = final_err.clone();
                            r.version = next_ver;
                        }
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
                Some(Ok(start_status))
            }
            "acpAuth.input" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let data = input.get("data").and_then(Value::as_str).unwrap_or("");
                if let Ok(g) = self.active_auth_procs.lock() {
                    if let Some(proc) = g.get(run_id) {
                        let _ = proc.stdin_tx.send(data.to_string());
                    }
                }
                Some(Ok(json!({ "sent": true })))
            }
            "acpAuth.cancel" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let mut cancelled = false;
                if let Ok(mut g) = self.active_auth_procs.lock() {
                    if let Some(mut proc) = g.remove(run_id) {
                        if let Some(tx) = proc.cancel_tx.take() {
                            let _ = tx.send(());
                        }
                        cancelled = true;
                    }
                }
                if let Ok(mut g) = self.auth_runs.lock() {
                    if let Some(run) = g.get_mut(run_id) {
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
                let requests: Vec<Value> = self
                    .elicitations
                    .lock()
                    .ok()
                    .map(|g| g.values().cloned().collect())
                    .unwrap_or_default();
                let ver = self.elicitation_version.load(Ordering::SeqCst);
                Some(Ok(json!({ "requests": requests, "version": ver })))
            }
            "acp.elicitation.respond" => {
                let req_id = input
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let resolved = self
                    .elicitations
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(req_id))
                    .is_some();
                let ver = self.elicitation_version.fetch_add(1, Ordering::SeqCst) + 1;
                self.emit("acp.elicitation.changed", json!({ "version": ver }));
                Some(Ok(json!({ "resolved": resolved })))
            }
            "acp.extensions.inspect" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let aid = input.get("agentId").and_then(Value::as_str).unwrap_or("acp");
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
                                format!(
                                    "ACP agent `{aid}` does not support rate limit queries"
                                )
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
                            let err = "ACP rateLimits response missing rateLimits array".to_string();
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
                                format!(
                                    "ACP agent `{aid}` does not support remote task listing"
                                )
                            })
                        },
                        |remote_sid, _method| json!({ "sessionId": remote_sid }),
                    )
                    .await;
                match rpc_res {
                    Ok((agent_id, res)) => {
                        let Some(tasks) = res.get("tasks").and_then(Value::as_array).cloned() else {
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
                    return Some(Err(format!("Unsupported ACP task control action `{action}`")));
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
                                {
                                    if let Some(t) = tasks.get_mut(&task_id) {
                                        t["status"] = json!(confirmed_status);
                                    }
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
            "config.listAcpRegistryAgents" => {
                Some(Ok(json!({ "agents": self.list_hydrated_registry_agents() })))
            }
            "config.refreshAcpRegistry" => {
                let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
                let cache_path = self.registry_cache_path();
                let should_fetch = force || !cache_path.is_file();
                if should_fetch {
                    if let Ok(resp) = self.http_client(15).get(ACP_REGISTRY_URL).send().await {
                        if resp.status().is_success() {
                            if let Ok(text) = resp.text().await {
                                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                    if v.get("agents").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
                                        if let Some(parent) = cache_path.parent() {
                                            let _ = std::fs::create_dir_all(parent);
                                        }
                                        let _ = std::fs::write(&cache_path, text);
                                    }
                                }
                            }
                        }
                    }
                }
                Some(Ok(json!({ "agents": self.list_hydrated_registry_agents() })))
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
                Some(
                    self.ensure_agent_installed_inner(agent_id, false)
                        .await
                        .map(|install_state| json!({ "installState": install_state })),
                )
            }
            "config.repairAcpAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                Some(
                    self.ensure_agent_installed_inner(agent_id, true)
                        .await
                        .map(|install_state| json!({ "installState": install_state })),
                )
            }
            "config.uninstallAcpRegistryAgent" => {
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("");
                let install_dir = self
                    .storage
                    .user_data_dir
                    .join("acp-agents")
                    .join(agent_id);
                if install_dir.exists() {
                    let _ = std::fs::remove_dir_all(&install_dir);
                }
                let mut states = self.load_install_states();
                states.remove(agent_id);
                let _ = self.save_install_states(&states);
                Some(Ok(json!({ "ok": true })))
            }
            "config.listManualAcpAgents" => Some(Ok(json!({ "agents": self.load_manual_agents() }))),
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
                if let Some(p) = self.resolve_resource(&format!("acp-registry/icons/{icon_file}")) {
                    if let Ok(raw) = std::fs::read_to_string(&p) {
                        let clean = sanitize_svg(&raw).unwrap_or_default();
                        return Some(Ok(json!({ "markup": clean })));
                    }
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
                    if let Ok(resp) = self.http_client(10).get(icon_url).send().await {
                        if resp.status().is_success() {
                            if let Ok(raw) = resp.text().await {
                                if let Some(clean) = sanitize_svg(&raw) {
                                    if let Some(parent) = cache_path.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    let _ = std::fs::write(&cache_path, &clean);
                                    return Some(Ok(json!({ "markup": clean })));
                                }
                            }
                        }
                    }
                }
                Some(Ok(json!({ "markup": "" })))
            }
            _ => None,
        }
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
    JsonRpc { code: i64, message: String },
    Timeout(u64),
    Cancelled,
    Eof,
    Io(String),
}

impl AcpRpcError {
    fn message(&self) -> String {
        match self {
            Self::JsonRpc { code, message } => {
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

fn sanitize_acp_diagnostic(raw: &str, max_bytes: usize) -> Option<String> {
    static ANSI_RE: OnceLock<Regex> = OnceLock::new();
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    static KV_SECRET_RE: OnceLock<Regex> = OnceLock::new();
    static TOKEN_PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static JWT_RE: OnceLock<Regex> = OnceLock::new();

    let ansi = ANSI_RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());
    let bearer = BEARER_RE.get_or_init(|| Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-+/=]{6,}").unwrap());
    let kv_secret = KV_SECRET_RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|client[_-]?secret|secret|password|authorization)(\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;]+)"#).unwrap()
    });
    let token_prefix = TOKEN_PREFIX_RE.get_or_init(|| {
        Regex::new(r"\b(?:sk-[A-Za-z0-9_\-]{8,}|ghp_[A-Za-z0-9]{10,}|gho_[A-Za-z0-9]{10,}|xox[baprs]-[A-Za-z0-9\-]{10,}|AIza[A-Za-z0-9_\-]{10,}|AKIA[0-9A-Z]{16})\b").unwrap()
    });
    let jwt = JWT_RE
        .get_or_init(|| Regex::new(r"\beyJ[A-Za-z0-9_\-]{6,}\.eyJ[A-Za-z0-9_\-]{6,}\.[A-Za-z0-9_\-]{6,}\b").unwrap());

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
    match stderr_summary {
        Some(s) if !s.is_empty() && !base.contains(s) => format!("{base}: {s}"),
        _ => base.to_string(),
    }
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
    if let Some(sh) = lody.as_ref().and_then(|l| l.get("sessionHistory")) {
        if sh.as_bool() != Some(false) && !sh.is_null() {
            history_method = Some(
                sh.get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("_lody/session/history/read")
                    .to_string(),
            );
        }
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
            if let Some(obj) = candidate.as_object() {
                if obj.get("supported").and_then(Value::as_bool) != Some(false) {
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
    }
    if history_method.is_none() {
        if let Some(methods) = agent_caps
            .pointer("/_meta/methods")
            .or_else(|| agent_caps.get("methods"))
            .and_then(Value::as_array)
        {
            for m in methods.iter().filter_map(Value::as_str) {
                if m == "session/history" || m == "acp/history" || m == "_lody/session/history/read"
                {
                    history_method = Some(m.to_string());
                    break;
                }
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

    if let Some(sub) = lody.as_ref().and_then(|l| l.get("subagents")).and_then(Value::as_object) {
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
    if let Some(rl) = lody.as_ref().and_then(|l| l.get("rateLimits")).and_then(Value::as_object) {
        if rl.get("query").and_then(Value::as_bool) == Some(true) {
            rate_limits_method = Some(
                rl.get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("_lody/rate_limits/get")
                    .to_string(),
            );
        }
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
            if let Some(obj) = candidate.as_object() {
                if obj.get("query").and_then(Value::as_bool).unwrap_or(true) {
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
    }

    // Goal capability detection
    let mut goal_method: Option<String> = None;
    let mut goal_actions: Vec<String> = Vec::new();
    if let Some(g) = lody.as_ref().and_then(|l| l.get("goal")).and_then(Value::as_object) {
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
                goal_actions = vec!["set".into(), "pause".into(), "resume".into(), "clear".into()];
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
                        vec!["set".into(), "pause".into(), "resume".into(), "clear".into()]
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

fn build_prompt_blocks(
    prompt: &str,
    raw_content: Option<&Value>,
    caps: &AcpNegotiatedCapabilities,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut text = prompt.to_string();
    let mut notes: Vec<String> = Vec::new();

    if let Some(raw) = raw_content {
        if let Some(files) = raw.get("files").and_then(Value::as_array) {
            for f in files {
                let name = f
                    .get("name")
                    .or_else(|| f.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or("attachment");
                let mime = f
                    .get("mimeType")
                    .or_else(|| f.get("mime"))
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream");
                if mime.starts_with("image/") && caps.prompt_image {
                    if let Some(data) = f.get("data").or_else(|| f.get("base64")).and_then(Value::as_str)
                    {
                        blocks.push(json!({
                            "type": "image",
                            "mimeType": mime,
                            "data": data,
                        }));
                        continue;
                    }
                }
                notes.push(format!(
                    "[Attachment `{name}` ({mime}) omitted: unsupported by ACP agent]"
                ));
            }
        }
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
    if let Some(txt) = res.get("text").and_then(Value::as_str) {
        if !txt.is_empty() {
            return Some(txt.to_string());
        }
    }
    if let Some(txt) = res.pointer("/content/text").and_then(Value::as_str) {
        if !txt.is_empty() {
            return Some(txt.to_string());
        }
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

fn classify_prompt_outcome(
    rpc_res: Result<Value, AcpRpcError>,
    mut accumulated: String,
    on_chunk: Option<&AcpChunkCallback>,
    stderr_summary: Option<String>,
    remote_session_id: String,
    resumed: bool,
    resume_notice: Option<String>,
) -> AcpPromptOutcome {
    match rpc_res {
        Ok(res) => {
            if accumulated.is_empty() {
                if let Some(fallback) = extract_result_fallback_text(&res) {
                    if let Some(cb) = on_chunk {
                        cb(&fallback);
                    }
                    accumulated.push_str(&fallback);
                }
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
                .and_then(|s| sanitize_acp_diagnostic(s, MAX_STDERR_SUMMARY_BYTES));

            match raw_stop {
                "end_turn" => AcpPromptOutcome {
                    text: accumulated,
                    stop_reason: "end_turn".into(),
                    status: AcpPromptStatus::Completed,
                    error: None,
                    stderr_summary,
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
                            remote_session_id,
                            resumed,
                            resume_notice,
                        }
                    } else {
                        let base = res_detail.unwrap_or_else(|| {
                            format!("ACP prompt stopped with `{raw_stop}` and produced no text")
                        });
                        let err = format_error_with_stderr(&base, stderr_summary.as_deref());
                        AcpPromptOutcome {
                            text: accumulated,
                            stop_reason: raw_stop.into(),
                            status: AcpPromptStatus::Error,
                            error: Some(err),
                            stderr_summary,
                            remote_session_id,
                            resumed,
                            resume_notice,
                        }
                    }
                }
                "refusal" | "refused" => {
                    let base = res_detail.unwrap_or_else(|| "ACP agent refused the prompt".into());
                    let err = format_error_with_stderr(&base, stderr_summary.as_deref());
                    AcpPromptOutcome {
                        text: accumulated,
                        stop_reason: "refusal".into(),
                        status: AcpPromptStatus::Refused,
                        error: Some(err),
                        stderr_summary,
                        remote_session_id,
                        resumed,
                        resume_notice,
                    }
                }
                "cancelled" | "canceled" => {
                    let base = res_detail.unwrap_or_else(|| "ACP prompt was cancelled".into());
                    let err = format_error_with_stderr(&base, stderr_summary.as_deref());
                    AcpPromptOutcome {
                        text: accumulated,
                        stop_reason: "cancelled".into(),
                        status: AcpPromptStatus::Cancelled,
                        error: Some(err),
                        stderr_summary,
                        remote_session_id,
                        resumed,
                        resume_notice,
                    }
                }
                other => {
                    let base = res_detail.unwrap_or_else(|| {
                        format!("ACP prompt terminated with stopReason `{other}`")
                    });
                    let err = format_error_with_stderr(&base, stderr_summary.as_deref());
                    AcpPromptOutcome {
                        text: accumulated,
                        stop_reason: other.into(),
                        status: AcpPromptStatus::Error,
                        error: Some(err),
                        stderr_summary,
                        remote_session_id,
                        resumed,
                        resume_notice,
                    }
                }
            }
        }
        Err(AcpRpcError::Cancelled) => {
            let err = format_error_with_stderr("ACP prompt was cancelled", stderr_summary.as_deref());
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "cancelled".into(),
                status: AcpPromptStatus::Cancelled,
                error: Some(err),
                stderr_summary,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
        Err(AcpRpcError::Timeout(id)) => {
            let err = format_error_with_stderr(
                &format!("ACP JSON-RPC request {id} timed out"),
                stderr_summary.as_deref(),
            );
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "timeout".into(),
                status: AcpPromptStatus::Error,
                error: Some(err),
                stderr_summary,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
        Err(AcpRpcError::Eof) => {
            let err = format_error_with_stderr(
                "ACP agent closed stdout unexpectedly",
                stderr_summary.as_deref(),
            );
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "eof".into(),
                status: AcpPromptStatus::Error,
                error: Some(err),
                stderr_summary,
                remote_session_id,
                resumed,
                resume_notice,
            }
        }
        Err(rpc_err) => {
            let sanitized_msg = sanitize_acp_diagnostic(&rpc_err.message(), MAX_STDERR_SUMMARY_BYTES)
                .unwrap_or_else(|| "ACP JSON-RPC error".into());
            let err = format_error_with_stderr(&sanitized_msg, stderr_summary.as_deref());
            AcpPromptOutcome {
                text: accumulated,
                stop_reason: "error".into(),
                status: AcpPromptStatus::Error,
                error: Some(err),
                stderr_summary,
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
        locations,
        options,
    }
}

fn build_permission_rpc_response(
    request_id: &Value,
    options: &[AcpPermissionOption],
    decision: AcpPermissionDecision,
) -> Value {
    let pick_by_kinds = |kinds: &[&str]| -> Option<String> {
        for wanted in kinds {
            if let Some(opt) = options.iter().find(|o| o.kind == *wanted) {
                return Some(opt.option_id.clone());
            }
        }
        None
    };

    match decision {
        AcpPermissionDecision::Selected { option_id } => {
            // Only allow selecting an optionId that was actually offered by the agent!
            if options.iter().any(|o| o.option_id == option_id) {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": {
                            "outcome": "selected",
                            "optionId": option_id,
                        }
                    }
                })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": { "outcome": "cancelled" }
                    }
                })
            }
        }
        AcpPermissionDecision::AllowOnce => {
            if let Some(option_id) = pick_by_kinds(&["allow_once", "allow_always"]) {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": {
                            "outcome": "selected",
                            "optionId": option_id,
                        }
                    }
                })
            } else {
                // NEVER silently allow when no allow option exists!
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": { "outcome": "cancelled" }
                    }
                })
            }
        }
        AcpPermissionDecision::AllowAlways => {
            if let Some(option_id) = pick_by_kinds(&["allow_always", "allow_once"]) {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": {
                            "outcome": "selected",
                            "optionId": option_id,
                        }
                    }
                })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": { "outcome": "cancelled" }
                    }
                })
            }
        }
        AcpPermissionDecision::RejectOnce => {
            if let Some(option_id) = pick_by_kinds(&["reject_once", "reject_always"]) {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": {
                            "outcome": "selected",
                            "optionId": option_id,
                        }
                    }
                })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": { "outcome": "cancelled" }
                    }
                })
            }
        }
        AcpPermissionDecision::RejectAlways => {
            if let Some(option_id) = pick_by_kinds(&["reject_always", "reject_once"]) {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": {
                            "outcome": "selected",
                            "optionId": option_id,
                        }
                    }
                })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "outcome": { "outcome": "cancelled" }
                    }
                })
            }
        }
        AcpPermissionDecision::Cancelled => json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {
                "outcome": { "outcome": "cancelled" }
            }
        }),
        AcpPermissionDecision::Error { code, message } => json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "error": {
                "code": code,
                "message": message,
            }
        }),
    }
}

fn normalize_history_entries(raw_entries: &[Value], offset: usize) -> Result<Vec<Value>, String> {
    let mut out = Vec::with_capacity(raw_entries.len());
    for (i, item) in raw_entries.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("ACP history entry #{} is not an object", offset + i));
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

fn build_auth_command(
    agent_id: &str,
    _method_id: &str,
    spec: &AcpLaunchSpec,
    tools: &ToolsAndToolchainsService,
) -> (String, Vec<String>) {
    match agent_id {
        "claude-acp" => {
            if let Some(bin) = tools.resolve_command_binary("claude") {
                return (bin.display().to_string(), vec!["login".into()]);
            }
        }
        "codex-acp" => {
            if let Some(bin) = tools.resolve_command_binary("codex") {
                return (bin.display().to_string(), vec!["login".into()]);
            }
        }
        "gemini" => {
            if let Some(bin) = tools.resolve_command_binary("gemini") {
                return (bin.display().to_string(), vec!["auth".into(), "login".into()]);
            }
        }
        _ => {}
    }
    (spec.program.clone(), spec.args.clone())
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

#[allow(clippy::too_many_arguments)]
async fn exchange_acp_rpc(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    replied_server_req_ids: &mut HashSet<String>,
    expected_id: u64,
    timeout: Duration,
    cancel: Option<&CancellationToken>,
    local_session_id: &str,
    remote_session_id: &str,
    agent_id: &str,
    permission_handler: Option<&AcpPermissionCallback>,
    permission_timeout: Duration,
    mut on_notification: impl FnMut(&str, &Value),
) -> Result<Value, AcpRpcError> {
    let mut deadline = tokio::time::Instant::now() + timeout;
    loop {
        let mut line = String::new();
        let read_outcome = if let Some(tok) = cancel {
            tokio::select! {
                biased;
                _ = tok.cancelled() => return Err(AcpRpcError::Cancelled),
                res = tokio::time::timeout_at(deadline, reader.read_line(&mut line)) => res,
            }
        } else {
            tokio::time::timeout_at(deadline, reader.read_line(&mut line)).await
        };

        let n = match read_outcome {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => return Err(AcpRpcError::Io(format!("ACP stdio read failed: {e}"))),
            Err(_) => return Err(AcpRpcError::Timeout(expected_id)),
        };
        if n == 0 {
            return Err(AcpRpcError::Eof);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        // 1. Distinguish server-to-client Request (`method` + `id`) vs Notification (`method`, no `id`)
        //    BEFORE checking response `id`, so a colliding server request `id` is NEVER confused
        //    with our client response!
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            let params = msg.get("params").unwrap_or(&Value::Null);
            if let Some(req_id) = msg.get("id").filter(|v| !v.is_null()) {
                // Server-to-client Request: guarantee AT MOST ONE reply per request id!
                let id_key = req_id.to_string();
                if replied_server_req_ids.len() > 4096 {
                    replied_server_req_ids.clear();
                }
                if !replied_server_req_ids.insert(id_key) {
                    continue;
                }

                let wait_start = tokio::time::Instant::now();
                let reply = if method == "session/request_permission"
                    || method == "request_permission"
                {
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

                // Do not penalize prompt timeout for human permission decision time.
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
                return Err(AcpRpcError::JsonRpc {
                    code,
                    message: emsg.to_string(),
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

        async fn register_manual_node_agent(
            &self,
            agent_id: &str,
            script: &Path,
            env: Value,
        ) {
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
        assert_eq!(new_calls[0].pointer("/params/cwd").and_then(Value::as_str), Some(wd.as_str()));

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
        assert!(wd_err.contains("workdir"), "unexpected workdir err: {wd_err}");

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
        h.register_manual_node_agent("qa-a02", &script, json!({})).await;
        let wd = h.workdir.display().to_string();

        // 1. Empty refusal: MUST NOT be completed; stderr captured & redacted!
        let r1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-a02", "qa-a02", &wd, "EMPTY_REFUSAL"))
            .await
            .expect("structured outcome returned");
        assert_eq!(r1.status, AcpPromptStatus::Refused);
        assert!(!r1.is_success());
        assert_eq!(r1.stop_reason, "refusal");
        assert!(r1.text.is_empty());
        let stderr = r1.stderr_summary.as_deref().unwrap_or("");
        assert!(stderr.contains("请求参数 max_tokens 无效"), "missing stderr diagnostic: {stderr}");
        assert!(!stderr.contains("sk-secret9988776655"), "secret leaked in stderr: {stderr}");
        assert!(!stderr.contains("sk-proj-abcdef123456"), "api_key leaked in stderr: {stderr}");
        assert!(stderr.contains("[REDACTED]"), "expected [REDACTED] marker: {stderr}");
        assert!(r1.error.as_deref().unwrap_or("").contains("请求参数 max_tokens 无效"));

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
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-a02", "qa-a02", &wd, "CANCELLED_TURN"))
            .await
            .unwrap();
        assert_eq!(r3.status, AcpPromptStatus::Cancelled);
        assert_eq!(r3.stop_reason, "cancelled");
        assert_eq!(r3.text, "halfway text");

        // 4. Empty max_tokens is error; max_tokens with text is completed
        let r4 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-a02", "qa-a02", &wd, "MAX_TOKENS_EMPTY"))
            .await
            .unwrap();
        assert_eq!(r4.status, AcpPromptStatus::Error);
        let r5 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-a02", "qa-a02", &wd, "MAX_TOKENS_TEXT"))
            .await
            .unwrap();
        assert_eq!(r5.status, AcpPromptStatus::Completed);
        assert_eq!(r5.text, "truncated answer");

        // 5. Normal end_turn
        let r6 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-a02", "qa-a02", &wd, "END_TURN"))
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
        assert_eq!((rows[0].1.as_str(), rows[0].2.as_str(), rows[0].3.as_deref()), ("EMPTY_REFUSAL", "error", Some("refusal")));
        assert!(!h.acp.can_retry_turn(&rows[0].0, 0), "refused turn must NEVER be retryable");
        assert_eq!((rows[1].1.as_str(), rows[1].2.as_str(), rows[1].3.as_deref()), ("PARTIAL_REFUSAL", "error", Some("refusal")));
        assert_eq!((rows[2].1.as_str(), rows[2].2.as_str(), rows[2].3.as_deref()), ("CANCELLED_TURN", "cancelled", Some("cancelled")));
        assert_eq!((rows[3].1.as_str(), rows[3].2.as_str(), rows[3].3.as_deref()), ("MAX_TOKENS_EMPTY", "error", Some("max_tokens")));
        assert_eq!((rows[4].1.as_str(), rows[4].2.as_str(), rows[4].3.as_deref()), ("MAX_TOKENS_TEXT", "completed", Some("max_tokens")));
        assert_eq!((rows[5].1.as_str(), rows[5].2.as_str(), rows[5].3.as_deref()), ("END_TURN", "completed", Some("end_turn")));

        h.acp.shutdown().await;
    }

    #[tokio::test]
    async fn a03_bidirectional_permission_allow_reject_cancel_no_handler_dedup_and_pure_notifications() {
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
        req.on_permission_request = Some(Arc::new(|_| Box::pin(async { AcpPermissionDecision::RejectOnce })));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:selected:reject_once");

        // 3. Attempting AllowOnce when agent ONLY offers reject_once -> MUST cancel, NEVER allow!
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "ALLOW_WHEN_ONLY_REJECT");
        req.on_permission_request = Some(Arc::new(|_| Box::pin(async { AcpPermissionDecision::AllowOnce })));
        let out = h.acp.run_acp_session_prompt(req).await.unwrap();
        assert_eq!(out.text, "perm:cancelled:");

        // 4. User closes / cancels dialog
        let mut req = AcpSessionPromptRequest::new("sess-a03", "qa-a03", &wd, "CLOSE_CANCEL");
        req.on_permission_request = Some(Arc::new(|_| Box::pin(async { AcpPermissionDecision::Cancelled })));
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
                let mut r = AcpSessionPromptRequest::new("sess-a03-c1", "qa-a03", &wd, "ALLOW_ONCE");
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
                let mut r = AcpSessionPromptRequest::new("sess-a03-c2", "qa-a03", &wd, "REJECT_ONLY");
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
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-1", "qa-load", &wd, "turn-1"))
            .await
            .unwrap();
        assert!(!t1.resumed);
        assert!(t1.resume_notice.is_none());

        let t2 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-1", "qa-load", &wd, "turn-2"))
            .await
            .unwrap();
        assert!(t2.resumed);
        assert_eq!(t2.remote_session_id, t1.remote_session_id);
        assert_eq!(t2.text, format!("{}:turn-2", t1.remote_session_id));

        // Distinct local session sess-2 in the SAME workdir MUST NOT merge with sess-1!
        let s2_t1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-2", "qa-load", &wd, "other-1"))
            .await
            .unwrap();
        assert!(!s2_t1.resumed);
        assert_ne!(s2_t1.remote_session_id, t1.remote_session_id);

        // Simulated restart of sess-1 -> spawns fresh process -> calls session/load -> reuses rem-1 without re-sending history!
        h.acp.disconnect_session("sess-1").await;
        let t3 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-1", "qa-load", &wd, "turn-3"))
            .await
            .unwrap();
        assert!(t3.resumed);
        assert!(t3.resume_notice.is_none());
        assert_eq!(t3.remote_session_id, t1.remote_session_id);
        assert_eq!(t3.text, format!("{}:turn-3", t1.remote_session_id));
        assert!(!t3.text.contains("STALE_REPLAY"), "replay during session/load leaked into live reply");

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
            load_calls[0].pointer("/params/sessionId").and_then(Value::as_str),
            Some(t1.remote_session_id.as_str())
        );
        assert_eq!(
            load_calls[0].pointer("/params/cwd").and_then(Value::as_str),
            Some(wd.as_str())
        );

        // Agent with loadSession=false -> after restart, explicitly calls session/new + sets resume_notice!
        let nl1 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-nl", "qa-noload", &wd, "first"))
            .await
            .unwrap();
        h.acp.disconnect_session("sess-nl").await;
        let nl2 = h
            .acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-nl", "qa-noload", &wd, "second"))
            .await
            .unwrap();
        assert!(!nl2.resumed);
        assert_ne!(nl2.remote_session_id, nl1.remote_session_id);
        let notice = nl2.resume_notice.expect("expected resume notice when loadSession=false");
        assert!(notice.contains("session/load"), "unexpected notice: {notice}");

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
                .handle_route("acp.history.import", &json!({ "sessionId": "sess-unbound" }))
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
        assert_eq!(before_acp_rows, after_acp_rows, "unbound history call MUST NOT fabricate acp_sessions row");
        assert_eq!(unbound_msgs, 0);

        // 2. Unsupported agent MUST fail cleanly
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-unsup", "qa-hist-unsup", &wd, "hi"))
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
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-2p", "qa-hist-2p", &wd, "hi"))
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

        // 4. Truncated / failed page 2 MUST NOT mark complete and MUST NOT import!
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-trunc", "qa-hist-trunc", &wd, "hi"))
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
            inspect.pointer("/state/history/verifiedComplete").and_then(Value::as_bool),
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
                .handle_route("acp.history.read", &json!({ "sessionId": "sess-trunc-flag" }))
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            h.acp
                .handle_route("acp.history.import", &json!({ "sessionId": "sess-trunc-flag" }))
                .await
                .unwrap()
                .is_err()
        );

        // 5. Valid empty history succeeds with verifiedComplete=true and 0 imported rows
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-empty-ok", "qa-hist-empty", &wd, "hi"))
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
            .handle_route("acp.history.import", &json!({ "sessionId": "sess-empty-ok" }))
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
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-plain", "qa-plain", &wd, "hi"))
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
                .handle_route("acp.rateLimits.refresh", &json!({ "sessionId": "sess-plain" }))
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
            !plain_log
                .iter()
                .any(|e| e.get("method").and_then(Value::as_str).unwrap_or("").starts_with("_lody/")),
            "unsupported agent must receive zero extension RPCs"
        );

        // === Part 2: Supported agent dispatches real RPCs & handles failure/stale cache/not-found ===
        h.acp
            .run_acp_session_prompt(AcpSessionPromptRequest::new("sess-ext", "qa-ext", &wd, "hi"))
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
            .handle_route("acp.rateLimits.refresh", &json!({ "sessionId": "sess-ext" }))
            .await
            .unwrap()
            .expect("1st rateLimits.refresh should succeed");
        assert_eq!(rl1["refreshed"], true);

        // Rate limits: 2nd refresh fails -> returns Err AND preserves cached value with stale=true!
        let rl2_err = h
            .acp
            .handle_route("acp.rateLimits.refresh", &json!({ "sessionId": "sess-ext" }))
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
            inspect_rl.pointer("/state/rateLimits/rateLimits/0/limitId").and_then(Value::as_str),
            Some("tier-pro"),
            "previous cached rate limit bucket MUST be preserved on refresh failure"
        );
        assert_eq!(
            inspect_rl.pointer("/state/rateLimits/stale").and_then(Value::as_bool),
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
        assert_eq!(g1.pointer("/goal/status").and_then(Value::as_str), Some("active"));

        let g2 = h
            .acp
            .handle_route(
                "acp.goal.control",
                &json!({ "sessionId": "sess-ext", "action": "pause" }),
            )
            .await
            .unwrap()
            .expect("goal pause should succeed");
        assert_eq!(g2.pointer("/goal/status").and_then(Value::as_str), Some("paused"));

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
}
