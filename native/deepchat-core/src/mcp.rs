use crate::knowledge::KnowledgeService;
use crate::llm::ToolDefinition;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use crate::sessions::SessionService;
use crate::tools::ToolsAndToolchainsService;
use deepchat_storage::StorageRuntime;
use futures_util::StreamExt;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};

const MAX_SCHEMA_DEPTH: usize = 32;
const MAX_SCHEMA_NODES: usize = 2048;
const PUBLIC_MCP_LIST_MAX_ITEMS: usize = 512;
const MCP_ROUTER_LIST_ENDPOINT: &str = "https://api.mcprouter.to/v1/list-servers";
const MCP_ROUTER_GET_ENDPOINT: &str = "https://api.mcprouter.to/v1/get-server";
const DEFAULT_NPM_REGISTRY: &str = "https://registry.npmjs.org/";
const CANDIDATE_NPM_REGISTRIES: &[&str] = &[
    "https://registry.npmjs.org/",
    "https://registry.npmmirror.com/",
];
const PLUGIN_MCP_GUARD_ERR: &str =
    "Plugin-managed MCP servers must be managed from the Plugins page.";
const BRAVE_RATE_LIMIT_INTERVAL: Duration = Duration::from_millis(1100);
const BRAVE_RATE_LIMIT_PER_MONTH: u64 = 15_000;
const SUPERSEDED_MAKERSMCP_PINS: &[&str] = &[
    "makersmcp@0.2.8",
    "makersmcp@0.2.9",
    "makersmcp@0.2.10",
];
const CURRENT_MAKERSMCP_ARGS: &[&str] = &["-y", "makersmcp@0.2.12"];
const EXTERNAL_PRESET_NAMES: &[&str] = &[
    "feedmcp",
    "makersmcp",
    "claude-mem",
    "magic-hour",
    "taskade",
    "questionpunk",
    "roam-virtual-office",
    "postey",
    "loopling",
];
const MAX_MCP_LIST_PAGES: usize = 1000;

struct BraveRateLimiterState {
    monthly_count: u64,
    next_request_at: Option<tokio::time::Instant>,
}

/// Serialized rate limiter shared across Brave Search API calls so sequential/concurrent
/// web & local search requests never burst past 1 req / 1100ms or 15,000 req / month.
struct BraveRateLimiter {
    state: AsyncMutex<BraveRateLimiterState>,
    interval: Duration,
    per_month: u64,
}

impl BraveRateLimiter {
    fn new() -> Self {
        Self::with_limits(BRAVE_RATE_LIMIT_INTERVAL, BRAVE_RATE_LIMIT_PER_MONTH)
    }

    fn with_limits(interval: Duration, per_month: u64) -> Self {
        Self {
            state: AsyncMutex::new(BraveRateLimiterState {
                monthly_count: 0,
                next_request_at: None,
            }),
            interval,
            per_month,
        }
    }

    async fn wait_turn(&self) -> Result<(), String> {
        let mut guard = self.state.lock().await;
        if guard.monthly_count >= self.per_month {
            return Err("Brave Search rate limit exceeded".into());
        }
        if let Some(next_at) = guard.next_request_at {
            let now = tokio::time::Instant::now();
            if next_at > now {
                tokio::time::sleep_until(next_at).await;
            }
        }
        guard.monthly_count += 1;
        guard.next_request_at = Some(tokio::time::Instant::now() + self.interval);
        Ok(())
    }
}

/// Returns `true` if the MCP server config belongs to a plugin (either explicitly tagged via
/// `ownerPluginId` / `source == "plugin"` / `managedByPlugin`, or a known retired/official
/// DeepChat plugin server name).
pub fn is_plugin_owned_mcp_config(name: &str, cfg: &Value) -> bool {
    if cfg
        .get("ownerPluginId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    if cfg
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("plugin"))
    {
        return true;
    }
    if cfg
        .get("managedByPlugin")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    if matches!(name, "cua-driver" | "deepchat/computer-use") {
        return true;
    }
    if matches!(
        name,
        "freefall" | "feishu-tools" | "nowledge-mem-connection" | "memcode-connection"
    ) {
        let source = cfg.get("source").and_then(Value::as_str).unwrap_or("");
        if source.is_empty()
            || source.eq_ignore_ascii_case("plugin")
            || source.eq_ignore_ascii_case("deepchat")
            || source.eq_ignore_ascii_case("builtin")
        {
            return true;
        }
    }
    false
}

/// Callback injected by `ext/deepchat-native` so `McpAppHost` registers interactive app HTML
/// directly into `SandboxHttpServer` with ZERO Node hop!
pub type SandboxRegistrar =
    Arc<dyn Fn(&str, &str, Option<&str>) -> Result<Value, String> + Send + Sync + 'static>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NegotiatedProtocolEra {
    StreamableHttp,
    LegacySse,
    Stdio,
    Inmemory,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerIdentity {
    pub server_id: String,
    pub config_generation: u64,
    pub binding_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppBinding {
    pub view_id: String,
    pub server_name: String,
    pub server_id: String,
    pub config_generation: u64,
    pub binding_hash: String,
    pub origin: String,
    pub url: String,
    pub polling_suspended: bool,
}

#[derive(Debug, Clone)]
struct McpAppViewSession {
    binding: McpAppBinding,
    is_host_view: bool,
    expires_at: i64,
    approved_context_hash: Option<String>,
}

#[derive(Debug, Clone)]
struct ServerDiagRecord {
    connection_state: String,
    lifecycle_status: String,
    last_error: Option<String>,
    era: String,
    protocol_version: Option<String>,
    server_impl: Option<(String, String)>,
    probe_outcome: String,
    probe_reason_code: Option<String>,
    updated_at: i64,
}

impl Default for ServerDiagRecord {
    fn default() -> Self {
        Self {
            connection_state: "stopped".into(),
            lifecycle_status: "stopped".into(),
            last_error: None,
            era: "unknown".into(),
            protocol_version: None,
            server_impl: None,
            probe_outcome: "not-run".into(),
            probe_reason_code: None,
            updated_at: now_ms(),
        }
    }
}

struct StdioProcessHandle {
    child: Child,
    pid: Option<u32>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl StdioProcessHandle {
    async fn send_rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let encoded = format!("{req}\n");
        self.stdin
            .write_all(encoded.as_bytes())
            .await
            .map_err(|e| format!("mcp stdio write failed: {e}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| format!("mcp stdio flush failed: {e}"))?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let mut line = String::new();
            let read_res =
                tokio::time::timeout_at(deadline, self.stdout.read_line(&mut line)).await;
            let n = match read_res {
                Ok(Ok(n)) => n,
                Ok(Err(e)) => return Err(format!("mcp stdio read failed: {e}")),
                Err(_) => return Err(format!("mcp stdio RPC timeout for `{method}`")),
            };
            if n == 0 {
                return Err("mcp stdio server closed stdout unexpectedly".into());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = msg.get("error") {
                    let emsg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("MCP JSON-RPC error");
                    return Err(emsg.to_string());
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    async fn send_notification(&mut self, method: &str, params: Value) {
        let notif = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let _ = self.stdin.write_all(format!("{notif}\n").as_bytes()).await;
        let _ = self.stdin.flush().await;
    }

    async fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let pgid = format!("-{pid}");
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pgid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let waited = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        if waited.is_err() {
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                let pgid = format!("-{pid}");
                let _ = std::process::Command::new("kill")
                    .args(["-9", &pgid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = self.child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        }
    }
}

struct RunningServerState {
    name: String,
    identity: McpServerIdentity,
    era: NegotiatedProtocolEra,
    protocol_version: Option<String>,
    server_impl: Option<(String, String)>,
    session_id: Option<String>,
    sse_endpoint: Option<String>,
    base_url: Option<String>,
    headers: HashMap<String, String>,
    env: Value,
    icons: String,
    descriptions: String,
    stdio: Option<Arc<AsyncMutex<StdioProcessHandle>>>,
    tools: Vec<Value>,
    prompts: Vec<Value>,
    resources: Vec<Value>,
    resource_templates: Vec<Value>,
    #[allow(dead_code)]
    started_at: i64,
}

#[derive(Debug, Clone)]
pub struct PendingInteraction {
    pub request_id: String,
    pub server_name: String,
    pub kind: String,
    pub payload: Value,
}

/// Plugin-owned MCP server registered by `PluginSupervisor` (e.g. `freefall` on macOS,
/// `cua-driver` on Windows/Linux). Advertises its `tool-catalog.json` immediately on enable
/// without spawning the helper at idle, and lazily boots stdio on the first tool call.
#[derive(Debug, Clone)]
pub struct ManagedPluginMcpServer {
    pub plugin_id: String,
    pub server_id: String,
    pub tool_prefix: Option<String>,
    pub config: Value,
    pub catalog_tools: Vec<Value>,
    pub tool_policies: HashMap<String, String>,
    pub start_mode: String,
}

/// Unified Rust MCP Client & App Host (Phase 4 Wave 5 + Electron 1.2.x Full Parity).
pub struct McpService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    tools: Arc<ToolsAndToolchainsService>,
    knowledge: Arc<KnowledgeService>,
    sessions: Arc<SessionService>,
    master_key: Option<[u8; 32]>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    sandbox_registrar: Mutex<Option<SandboxRegistrar>>,
    http: reqwest::Client,
    running: AsyncMutex<HashMap<String, RunningServerState>>,
    managed_plugin_servers: Mutex<HashMap<String, ManagedPluginMcpServer>>,
    app_bindings: Mutex<HashMap<String, McpAppBinding>>,
    app_views: Mutex<HashMap<String, McpAppViewSession>>,
    diagnostics: Mutex<HashMap<String, ServerDiagRecord>>,
    pending_decisions: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    memory_tokens: Mutex<HashMap<String, String>>,
    memory_credentials: Mutex<HashMap<String, String>>,
    auth_states: Mutex<HashMap<String, String>>,
    enterprise_auth_states: Mutex<HashMap<String, Value>>,
    brave_rate_limiter: Arc<BraveRateLimiter>,
    next_rpc_id: AtomicU64,
    event_version: AtomicU64,
}

impl McpService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        tools: Arc<ToolsAndToolchainsService>,
        knowledge: Arc<KnowledgeService>,
        sessions: Arc<SessionService>,
        master_key: Option<[u8; 32]>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_default();
        let svc = Self {
            storage,
            main_db_handle,
            tools,
            knowledge,
            sessions,
            master_key,
            ctx: OnceLock::new(),
            sandbox_registrar: Mutex::new(None),
            http,
            running: AsyncMutex::new(HashMap::new()),
            managed_plugin_servers: Mutex::new(HashMap::new()),
            app_bindings: Mutex::new(HashMap::new()),
            app_views: Mutex::new(HashMap::new()),
            diagnostics: Mutex::new(HashMap::new()),
            pending_decisions: Mutex::new(HashMap::new()),
            memory_tokens: Mutex::new(HashMap::new()),
            memory_credentials: Mutex::new(HashMap::new()),
            auth_states: Mutex::new(HashMap::new()),
            enterprise_auth_states: Mutex::new(HashMap::new()),
            brave_rate_limiter: Arc::new(BraveRateLimiter::new()),
            next_rpc_id: AtomicU64::new(1),
            event_version: AtomicU64::new(1),
        };
        svc.seed_builtin_inmemory_servers();
        svc.seed_builtin_external_presets();
        svc.update_stock_makersmcp_version();
        svc
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_sandbox_registrar(&self, registrar: SandboxRegistrar) {
        if let Ok(mut g) = self.sandbox_registrar.lock() {
            *g = Some(registrar);
        }
    }

    fn http_client(&self, timeout_secs: u64) -> reqwest::Client {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            self.http.clone()
        }
    }

    fn next_version(&self) -> u64 {
        self.event_version.fetch_add(1, Ordering::SeqCst)
    }

    fn emit(&self, name: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(name, payload);
        }
    }

    fn emit_config_changed(&self) {
        let servers = self.list_non_plugin_server_configs().unwrap_or_default();
        let enabled = self.get_mcp_enabled_sync();
        self.emit(
            "mcp.config.changed",
            json!({
                "mcpServers": servers,
                "mcpEnabled": enabled,
                "version": self.next_version(),
            }),
        );
    }

    fn emit_server_status(
        &self,
        server_name: &str,
        lifecycle_status: &str,
        is_running: bool,
        phase: Option<&str>,
        reason: Option<&str>,
        message: Option<&str>,
    ) {
        let mut payload = json!({
            "serverName": server_name,
            "name": server_name,
            "lifecycleStatus": lifecycle_status,
            "status": if is_running { "running" } else { lifecycle_status },
            "isRunning": is_running,
            "version": self.next_version(),
        });
        if let Some(p) = phase {
            payload["phase"] = json!(p);
        }
        if let Some(r) = reason {
            payload["reason"] = json!(r);
        }
        if let Some(m) = message {
            payload["message"] = json!(redact_sensitive_text(m));
        }
        self.emit("mcp.server.status.changed", payload);
    }

    fn get_mcp_setting(&self, key: &str) -> Option<Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT value_json FROM mcp_settings WHERE key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
        })
        .ok()
        .flatten()
    }

    fn set_mcp_setting(&self, key: &str, val: &Value) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO mcp_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![key, val.to_string(), now_ms()],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    fn delete_mcp_setting(&self, key: &str) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute("DELETE FROM mcp_settings WHERE key = ?1", params![key])
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    fn get_mcp_enabled_sync(&self) -> bool {
        if let Some(v) = self.get_mcp_setting("mcpEnabled").and_then(|v| v.as_bool()) {
            return v;
        }
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "mcp.enabled")
                .as_ref()
                .and_then(Value::as_bool)
                .unwrap_or(true))
        })
        .unwrap_or(true)
    }

    fn set_mcp_enabled_sync(&self, enabled: bool) -> Result<(), String> {
        self.set_mcp_setting("mcpEnabled", &json!(enabled))?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "mcp.enabled", &json!(enabled), false)
        })
    }

    fn seed_builtin_inmemory_servers(&self) {
        let removed: HashSet<String> = self
            .get_mcp_setting("removedBuiltInServers")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
            .unwrap_or_default()
            .into_iter()
            .collect();

        let mut builtins: Vec<(&str, &str, &str, Value)> = vec![
            (
                "bochaSearch",
                "DeepChat内置博查搜索服务",
                "🔍",
                json!({ "apiKey": "YOUR_BOCHA_API_KEY" }),
            ),
            (
                "braveSearch",
                "DeepChat内置Brave搜索服务",
                "🦁",
                json!({ "apiKey": "YOUR_BRAVE_API_KEY" }),
            ),
            (
                "contextSearch",
                "Context.dev Search API https://docs.context.dev/api-reference/web-scraping/search",
                "🔎",
                json!({ "apiKey": "" }),
            ),
            (
                "difyKnowledge",
                "DeepChat内置Dify知识库检索服务",
                "📚",
                json!({ "configs": [] }),
            ),
            (
                "ragflowKnowledge",
                "DeepChat内置RAGFlow知识库检索服务",
                "📚",
                json!({ "configs": [] }),
            ),
            (
                "fastGptKnowledge",
                "DeepChat内置FastGPT知识库检索服务",
                "📚",
                json!({ "configs": [] }),
            ),
            (
                "builtinKnowledge",
                "DeepChat内置知识库检索服务",
                "📚",
                json!({}),
            ),
            (
                "deepchat-inmemory/deep-research-server",
                "DeepChat内置深度研究服务",
                "🔬",
                json!({ "BOCHA_API_KEY": "YOUR_BOCHA_API_KEY" }),
            ),
            (
                "deepchat-inmemory/auto-prompting-server",
                "DeepChat内置自动模板提示词服务",
                "📜",
                json!({}),
            ),
            (
                "deepchat-inmemory/conversation-search-server",
                "DeepChat built-in conversation history search service",
                "🔍",
                json!({}),
            ),
        ];
        #[cfg(target_os = "macos")]
        builtins.push((
            "deepchat/apple-server",
            "DeepChat内置Apple系统集成服务 (仅macOS)",
            "🍎",
            json!({}),
        ));

        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            for (idx, (name, desc, icon, env)) in builtins.iter().enumerate() {
                if removed.contains(*name) {
                    continue;
                }
                let exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM mcp_servers WHERE name = ?1",
                        params![name],
                        |_| Ok(true),
                    )
                    .optional()
                    .unwrap_or(None)
                    .unwrap_or(false);
                if !exists {
                    let mut cfg = json!({
                        "command": name,
                        "args": [],
                        "env": env,
                        "descriptions": desc,
                        "icons": icon,
                        "enabled": false,
                        "disable": false,
                        "type": "inmemory",
                        "source": "builtin",
                    });
                    attach_identity_metadata(&mut cfg, None);
                    let _ = conn.execute(
                        "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)",
                        params![name, cfg.to_string(), idx as i64, now],
                    );
                }
            }
            Ok(())
        });
    }

    fn seed_builtin_external_presets(&self) {
        let removed: HashSet<String> = self
            .get_mcp_setting("removedBuiltInServers")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
            .unwrap_or_default()
            .into_iter()
            .collect();

        // Seed external presets without `source: "builtin"` so users can edit API keys / headers
        // (such as `magic-hour`'s Authorization header) and remove them cleanly.
        let presets: Vec<(&str, Value)> = vec![
            (
                "feedmcp",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "FeedMCP MCP: read-only public data from 21 social platforms, including Xiaohongshu, Douyin, WeChat Official Accounts, Weibo, Bilibili, Zhihu, Kuaishou, TikTok, YouTube, X, Instagram and Reddit: posts, comments, creator profiles, trends, video transcripts and ad libraries. Four tools: find picks an endpoint, describe shows its parameters and price, call runs it, account shows the balance. Sign in with your FeedMCP account in the browser (OAuth); no API key needed. To use an API key instead, add the header Authorization: Bearer YOUR_FEEDMCP_API_KEY (keys at https://feedmcp.com/console/keys/). Only call is billed, to your FeedMCP balance; failed calls are free, and new accounts get $0.10 of trial credit. Docs: https://feedmcp.com/docs/mcp/",
                    "icons": "📡",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.feedmcp.com/mcp/login",
                }),
            ),
            (
                "makersmcp",
                json!({
                    "command": "npx",
                    "args": CURRENT_MAKERSMCP_ARGS,
                    "env": { "MAKERSMCP_OUT": "~/makersmcp" },
                    "descriptions": "MakersMCP: free, open source kits for makers, run on this computer with no account or key: easybrandkit, easyfontkit, easyscreenshotkit, launch-film, reframekit, easycaptionkit, musicfit, voiceoverfit and easysfxkit, for brand kits, site fonts, screenshots and demo videos, launch films, reframed videos, captions, music or a voice fitted to a video, and sound effects on its moments. Most kits need Chrome, Chromium, Edge or Brave, and the video, music, voice and sound effect kits ffmpeg 4.4 or newer. Files go to ~/makersmcp, or next to the video a tool changes. The hosted server at https://mcp.makersmcp.com/v1 needs nothing installed, only a free account. Docs: https://makersmcp.com/setup/",
                    "icons": "🧰",
                    "enabled": false,
                    "disable": false,
                    "type": "stdio",
                }),
            ),
            (
                "claude-mem",
                json!({
                    "command": "npx",
                    "args": ["-y", "claude-mem@17.18.1", "mcp"],
                    "env": {},
                    "descriptions": "Claude-Mem MCP: local-first persistent memory stored on your machine (no cloud account or API key); requires the local worker from npx claude-mem install. Search, browse timeline context, fetch observations and save memories across sessions (search, timeline, get_observations, save_memory). Runs locally via npx. Docs: https://github.com/thedotmack/claude-mem#readme",
                    "icons": "🧠",
                    "enabled": false,
                    "disable": false,
                    "type": "stdio",
                }),
            ),
            (
                "magic-hour",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Magic Hour MCP: create and edit images, video and audio, including text to video, image to video, lip sync and voice generation. Requires a Magic Hour API key from https://magichour.ai/developer. Set the Authorization header to Bearer YOUR_MAGIC_HOUR_API_KEY. Creating media uses your Magic Hour credits. Docs: https://docs.magichour.ai/integration/model-context-protocol",
                    "icons": "🎬",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://mcp.magichour.ai/?profile=core",
                    "customHeaders": {
                        "Authorization": "Bearer YOUR_MAGIC_HOUR_API_KEY"
                    },
                }),
            ),
            (
                "taskade",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Taskade MCP: read and update projects, tasks, AI agents and automations in your Taskade workspace. Sign in with your Taskade account in the browser (OAuth). No API key needed. Works on every Taskade plan, Free included. Docs: https://www.taskade.com/docs/mcp",
                    "icons": "✅",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://www.taskade.com/mcp",
                }),
            ),
            (
                "questionpunk",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "QuestionPunk MCP: create and edit surveys and AI-moderated interviews, publish them, and read responses, reports and cross-tabs. Sign in with your QuestionPunk account in the browser (OAuth); no API key needed. Voice interviews, premium AI models, AI persona tests and AI analysis use your QuestionPunk credits. Docs: https://www.questionpunk.com/features/mcp-server",
                    "icons": "📋",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://app.questionpunk.com/api/v1",
                }),
            ),
            (
                "roam-virtual-office",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Roam Virtual Office MCP: search and read your Roam meetings, transcripts and chats, check your calendar, and post messages or create events as you. Sign in with your Roam account in the browser (OAuth). No API key needed. A Roam admin may have to approve the connection before tools return data. Docs: https://developer.ro.am/docs/integrations/mcp",
                    "icons": "🏢",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.ro.am/mcp",
                }),
            ),
            (
                "postey",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Postey MCP: draft, schedule and publish posts to X, LinkedIn, Instagram, TikTok, YouTube, Threads, Bluesky, Facebook and Pinterest, with separate text for each network. It can also send a link by DM to people who comment on an Instagram or X post, answer comments and read analytics. Sign in with your Postey account in the browser (OAuth); no API key needed. Needs a paid Postey plan or the 7-day free trial. Docs: https://postey.ai/mcp",
                    "icons": "📮",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://mcp.postey.ai/mcp",
                }),
            ),
            (
                "loopling",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "loopling MCP: make AI video clips, or order a finished short film. Sign in with your loopling account in the browser (OAuth); no API key needed. A clip is quoted first and charged to your prepaid clip balance; clip_make is the only tool that spends. Films are paid for on a page in your own browser. Docs: https://github.com/loopling-ai/loopling-plugins/tree/main/mcp",
                    "icons": "🎥",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://loopling.ai/mcp",
                }),
            ),
        ];

        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            for (idx, (name, mut cfg)) in presets.into_iter().enumerate() {
                if removed.contains(name) {
                    continue;
                }
                let exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM mcp_servers WHERE name = ?1",
                        params![name],
                        |_| Ok(true),
                    )
                    .optional()
                    .unwrap_or(None)
                    .unwrap_or(false);
                if !exists {
                    attach_identity_metadata(&mut cfg, None);
                    let _ = conn.execute(
                        "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)",
                        params![name, cfg.to_string(), (100 + idx) as i64, now],
                    );
                }
            }
            Ok(())
        });
    }

    fn update_stock_makersmcp_version(&self) {
        let Ok(mut configs) = self.list_server_configs() else {
            return;
        };
        let Some(mut current) = configs.remove("makersmcp") else {
            return;
        };
        let is_npx = current.get("command").and_then(Value::as_str) == Some("npx");
        let args_match = current
            .get("args")
            .and_then(Value::as_array)
            .is_some_and(|args| {
                args.len() == 2
                    && args[0].as_str() == Some("-y")
                    && args[1]
                        .as_str()
                        .is_some_and(|pin| SUPERSEDED_MAKERSMCP_PINS.contains(&pin))
            });
        if !is_npx || !args_match {
            return;
        }
        if let Some(m) = current.as_object_mut() {
            m.insert("args".into(), json!(CURRENT_MAKERSMCP_ARGS));
        }
        let _ = self.save_server_config("makersmcp", current);
    }

    /// Computes non-secret binding hash covering transport, endpoint/command, and auth identity.
    pub fn compute_binding_hash(cfg: &Value) -> String {
        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let base_url = cfg.get("baseUrl").and_then(Value::as_str).unwrap_or("");
        let command = cfg.get("command").and_then(Value::as_str).unwrap_or("");
        let args = cfg.get("args").map(|a| a.to_string()).unwrap_or_default();
        let auth_mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let issuer = cfg
            .pointer("/authorization/authorizationServerIssuer")
            .and_then(Value::as_str)
            .unwrap_or("");
        let client_id = cfg
            .pointer("/authorization/clientId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw =
            format!("{server_type}|{base_url}|{command}|{args}|{auth_mode}|{issuer}|{client_id}");
        Sha256::digest(raw.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Validates an arbitrary JSON Schema without stripping/compressing fields.
    pub fn validate_json_schema(schema: &Value) -> Result<(), String> {
        let mut node_count = 0usize;
        validate_schema_walk(schema, 0, &mut node_count)
    }

    pub fn list_server_configs(&self) -> Result<HashMap<String, Value>, String> {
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
                if let Ok(mut val) = serde_json::from_str::<Value>(&row.1) {
                    normalize_server_config_in_place(&mut val);
                    out.insert(row.0, val);
                }
            }
            Ok(out)
        })
    }

    pub fn list_non_plugin_server_configs(&self) -> Result<HashMap<String, Value>, String> {
        let managed_names: HashSet<String> = self
            .managed_plugin_servers
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        let mut configs = self.list_server_configs()?;
        configs.retain(|name, cfg| {
            !managed_names.contains(name) && !is_plugin_owned_mcp_config(name, cfg)
        });
        Ok(configs)
    }

    fn is_plugin_owned_server(&self, name: &str) -> bool {
        if self
            .managed_plugin_servers
            .lock()
            .ok()
            .is_some_and(|g| g.contains_key(name))
        {
            return true;
        }
        if matches!(name, "cua-driver" | "deepchat/computer-use") {
            return true;
        }
        if let Ok(configs) = self.list_server_configs() {
            if let Some(cfg) = configs.get(name) {
                if is_plugin_owned_mcp_config(name, cfg) {
                    return true;
                }
            }
        }
        false
    }

    fn guard_not_plugin_owned(
        &self,
        name: &str,
        incoming_cfg: Option<&Value>,
    ) -> Result<(), String> {
        if self.is_plugin_owned_server(name) {
            return Err(PLUGIN_MCP_GUARD_ERR.to_string());
        }
        if let Some(cfg) = incoming_cfg {
            if is_plugin_owned_mcp_config(name, cfg) {
                return Err(PLUGIN_MCP_GUARD_ERR.to_string());
            }
        }
        Ok(())
    }

    fn find_server_by_id(&self, server_id: &str) -> Result<Option<(String, Value)>, String> {
        let configs = self.list_server_configs()?;
        Ok(configs
            .into_iter()
            .find(|(_, cfg)| cfg.get("serverId").and_then(Value::as_str) == Some(server_id)))
    }

    pub fn save_server_config(&self, name: &str, mut cfg: Value) -> Result<Value, String> {
        if name.trim().is_empty() {
            return Err("MCP server name cannot be empty".into());
        }
        let prev = self.list_server_configs()?.remove(name);
        normalize_server_config_in_place(&mut cfg);
        let invalidated = attach_identity_metadata(&mut cfg, prev.as_ref());
        if invalidated {
            if let Some(sid) = cfg.get("serverId").and_then(Value::as_str) {
                self.invalidate_bindings_for_server(sid);
            }
        }
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                 VALUES (?1, ?2, 0, ?3, ?3)
                 ON CONFLICT(name) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                params![name, cfg.to_string(), now],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(cfg)
    }

    /// Renames a server while strictly preserving its immutable `serverId`.
    pub fn rename_server(&self, old_name: &str, new_name: &str) -> Result<Value, String> {
        let mut configs = self.list_server_configs()?;
        let cfg = configs
            .remove(old_name)
            .ok_or_else(|| format!("MCP server not found: {old_name}"))?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM mcp_servers WHERE name = ?1", params![old_name])
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                 VALUES (?1, ?2, 0, ?3, ?3)",
                params![new_name, cfg.to_string(), now_ms()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(cfg)
    }

    fn invalidate_bindings_for_server(&self, server_id: &str) {
        if let Ok(mut g) = self.app_bindings.lock() {
            g.retain(|_, b| b.server_id != server_id);
        }
        if let Ok(mut g) = self.app_views.lock() {
            g.retain(|_, v| v.binding.server_id != server_id);
        }
        if let Ok(mut g) = self.memory_tokens.lock() {
            g.remove(server_id);
        }
        let _ = self.delete_mcp_setting(&format!("oauth:{server_id}"));
    }

    fn record_diag(&self, server_name: &str, update: impl FnOnce(&mut ServerDiagRecord)) {
        if let Ok(mut g) = self.diagnostics.lock() {
            let entry = g.entry(server_name.to_string()).or_default();
            update(entry);
            entry.updated_at = now_ms();
        }
    }

    /// Starts an MCP server (`inmemory`, `stdio`, `http`, or `sse`).
    /// For `http`/`sse`, attempts Streamable HTTP first and ONLY falls back to legacy SSE
    /// on explicit old-protocol signals (404 / 405) — NEVER on 401/403/5xx/timeout!
    pub async fn start_server(&self, name: &str) -> Result<Value, String> {
        let configs = self.list_server_configs()?;
        let (effective_name, cfg) = if let Some(c) = configs.get(name).cloned() {
            (name.to_string(), c)
        } else if name == "conversationSearch" {
            if let Some(c) = configs.get("deepchat-inmemory/conversation-search-server").cloned() {
                (name.to_string(), c)
            } else {
                let mut c = json!({
                    "command": "deepchat-inmemory/conversation-search-server",
                    "args": [],
                    "env": {},
                    "descriptions": "In-memory SQLite conversation history search server",
                    "icons": "🔍",
                    "enabled": false,
                    "type": "inmemory",
                    "source": "builtin"
                });
                attach_identity_metadata(&mut c, None);
                (name.to_string(), c)
            }
        } else if name == "customPrompts" {
            if let Some(c) = configs.get("deepchat-inmemory/auto-prompting-server").cloned() {
                (name.to_string(), c)
            } else {
                return Err(format!("MCP server not configured: {name}"));
            }
        } else {
            return Err(format!("MCP server not configured: {name}"));
        };

        let identity = McpServerIdentity {
            server_id: cfg
                .get("serverId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            config_generation: cfg
                .get("configGeneration")
                .and_then(Value::as_u64)
                .unwrap_or(1),
            binding_hash: cfg
                .get("bindingHash")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };

        // Stop any existing instance first
        let _ = self.stop_server(&effective_name).await;

        self.record_diag(&effective_name, |d| {
            d.connection_state = "starting".into();
            d.lifecycle_status = "connecting".into();
            d.last_error = None;
        });
        self.emit_server_status(&effective_name, "connecting", false, Some("manual"), None, None);

        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let start_res = match server_type {
            "inmemory" => Ok(self.start_inmemory_server(&effective_name, &cfg, identity)),
            "stdio" => self.start_stdio_server(&effective_name, &cfg, identity).await,
            "http" | "sse" => self.start_remote_server(&effective_name, &cfg, identity).await,
            other => Err(format!("Unsupported MCP server type: {other}")),
        };

        let state = match start_res {
            Ok(s) => s,
            Err(err) => {
                let is_timeout = err.to_ascii_lowercase().contains("timeout");
                let lc = if is_timeout { "timeout" } else { "failed" };
                let reason = if is_timeout {
                    "hard-timeout"
                } else {
                    "connect-error"
                };
                self.record_diag(&effective_name, |d| {
                    d.connection_state = "error".into();
                    d.lifecycle_status = lc.into();
                    d.last_error = Some(redact_sensitive_text(&err));
                });
                self.emit_server_status(
                    &effective_name,
                    lc,
                    false,
                    Some("manual"),
                    Some(reason),
                    Some(&err),
                );
                return Err(err);
            }
        };

        let tool_count = state.tools.len();
        let era = state.era.clone();
        let era_diag = match era {
            NegotiatedProtocolEra::StreamableHttp => "modern",
            NegotiatedProtocolEra::LegacySse => "legacy",
            NegotiatedProtocolEra::Stdio | NegotiatedProtocolEra::Inmemory => "modern",
        };
        let proto = state.protocol_version.clone();
        let impl_info = state.server_impl.clone();
        self.running
            .lock()
            .await
            .insert(effective_name.clone(), state);

        self.record_diag(&effective_name, |d| {
            d.connection_state = "running".into();
            d.lifecycle_status = "connected".into();
            d.last_error = None;
            d.era = era_diag.into();
            d.protocol_version = proto;
            d.server_impl = impl_info;
        });
        self.emit_server_status(&effective_name, "connected", true, Some("manual"), None, None);
        self.emit(
            "mcp.server.started",
            json!({
                "serverName": effective_name,
                "version": self.next_version(),
            }),
        );

        Ok(json!({
            "started": true,
            "name": effective_name,
            "protocolEra": era,
            "toolCount": tool_count,
        }))
    }

    fn start_inmemory_server(
        &self,
        name: &str,
        cfg: &Value,
        identity: McpServerIdentity,
    ) -> RunningServerState {
        let icons = cfg
            .get("icons")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let descriptions = cfg
            .get("descriptions")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let env = cfg.get("env").cloned().unwrap_or_else(|| json!({}));

        let tools = match name {
            "builtinKnowledge" => vec![json!({
                "name": "query_knowledge",
                "description": "Search indexed documents in DeepChat local knowledge bases",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "knowledgeBaseId": { "type": "string", "description": "Knowledge base identifier" },
                        "query": { "type": "string", "description": "Search query" }
                    },
                    "required": ["query"]
                }
            })],
            "conversationSearch" | "deepchat-inmemory/conversation-search-server" => vec![json!({
                "name": "search_conversations",
                "description": "Search past DeepChat messages stored in local SQLite",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Keyword search query" },
                        "limit": { "type": "integer", "description": "Maximum number of hits" }
                    },
                    "required": ["query"]
                }
            })],
            "customPrompts" | "deepchat-inmemory/auto-prompting-server" => vec![json!({
                "name": "list_custom_prompts",
                "description": "List user custom prompts configured in DeepChat",
                "inputSchema": { "type": "object", "properties": {} }
            })],
            "bochaSearch" => vec![json!({
                "name": "bocha_web_search",
                "description": "Search the web using Bocha Search API",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "count": { "type": "integer" }
                    },
                    "required": ["query"]
                }
            })],
            "braveSearch" => vec![
                json!({
                    "name": "brave_web_search",
                    "description": "Performs a web search using the Brave Search API, ideal for general queries, news, articles, and online content. Maximum 20 results per request, with offset for pagination.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Search query (max 400 chars, 50 words)" },
                            "count": { "type": "integer", "description": "Number of results (1-20, default 10)" },
                            "offset": { "type": "integer", "description": "Pagination offset (max 9, default 0)" }
                        },
                        "required": ["query"]
                    },
                    "annotations": {
                        "title": "Brave Web Search",
                        "readOnlyHint": true,
                        "openWorldHint": true
                    }
                }),
                json!({
                    "name": "brave_local_search",
                    "description": "Searches for local businesses and places using Brave's Local Search API. Best for queries related to physical locations, businesses, restaurants, services, etc. Automatically falls back to web search if no local results are found.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Local search query (e.g. 'pizza near Central Park')" },
                            "count": { "type": "integer", "description": "Number of results (1-20, default 5)" }
                        },
                        "required": ["query"]
                    },
                    "annotations": {
                        "title": "Brave Local Search",
                        "readOnlyHint": true,
                        "openWorldHint": true
                    }
                }),
            ],
            "contextSearch" => vec![json!({
                "name": "context_web_search",
                "description": "Search web pages using Context.dev API",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }
            })],
            "difyKnowledge" => vec![json!({
                "name": "dify_retrieve",
                "description": "Query a Dify knowledge base dataset",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" }, "topK": { "type": "integer" } },
                    "required": ["query"]
                }
            })],
            "ragflowKnowledge" => vec![json!({
                "name": "ragflow_retrieve",
                "description": "Query a RAGFlow knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" }, "topK": { "type": "integer" } },
                    "required": ["query"]
                }
            })],
            "fastGptKnowledge" => vec![json!({
                "name": "fastgpt_retrieve",
                "description": "Query a FastGPT knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" }, "limit": { "type": "integer" } },
                    "required": ["query"]
                }
            })],
            "deepchat-inmemory/deep-research-server" => vec![json!({
                "name": "deep_research",
                "description": "Perform multi-step web research using configured search API",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }
            })],
            "deepchat/apple-server" => vec![json!({
                "name": "apple_system_info",
                "description": "Query local macOS Apple integration status",
                "inputSchema": { "type": "object", "properties": {} }
            })],
            _ => Vec::new(),
        };

        RunningServerState {
            name: name.into(),
            identity,
            era: NegotiatedProtocolEra::Inmemory,
            protocol_version: Some("2025-03-26".into()),
            server_impl: Some((name.into(), "1.2.1".into())),
            session_id: None,
            sse_endpoint: None,
            base_url: None,
            headers: HashMap::new(),
            env,
            icons,
            descriptions,
            stdio: None,
            tools,
            prompts: Vec::new(),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            started_at: now_ms(),
        }
    }

    async fn start_stdio_server(
        &self,
        name: &str,
        cfg: &Value,
        identity: McpServerIdentity,
    ) -> Result<RunningServerState, String> {
        let raw_cmd = cfg
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("Stdio MCP server `{name}` missing command"))?;
        if raw_cmd.contains('\0') {
            return Err("Invalid command containing NUL".into());
        }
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

        // On-demand isolated `node`/`npm`/`npx`/`corepack`/`uv`/`uvx`/`cloudflared` resolution
        let resolved_program = self.tools.rewrite_command(raw_cmd);

        let mut cmd = Command::new(&resolved_program);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(cwd) = cfg.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            cmd.current_dir(cwd);
        }

        let inherit_mode = cfg
            .get("inheritEnv")
            .and_then(Value::as_str)
            .unwrap_or("minimal");
        if inherit_mode != "legacy" {
            cmd.env_clear();
            for key in [
                "HOME",
                "USER",
                "TMPDIR",
                "TEMP",
                "TMP",
                "LANG",
                "SYSTEMROOT",
                "COMSPEC",
            ] {
                if let Ok(val) = std::env::var(key) {
                    cmd.env(key, val);
                }
            }
        }
        let base_path = std::env::var("PATH").ok();
        cmd.env("PATH", self.tools.augmented_path_env(base_path.as_deref()));
        if let Some(reg) = cfg
            .get("customNpmRegistry")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            cmd.env("NPM_CONFIG_REGISTRY", reg);
        }
        if let Some(env_map) = cfg.get("env").and_then(Value::as_object) {
            for (k, v) in env_map {
                if let Some(s) = v.as_str() {
                    cmd.env(k, s);
                }
            }
        }
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed spawning stdio MCP server `{name}`: {e}"))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "stdio stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "stdio stdout unavailable".to_string())?;

        let mut handle = StdioProcessHandle {
            child,
            pid,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        };

        // MCP JSON-RPC 2.0 handshake (strictly no `roots` capability!)
        // If initialize fails or times out, explicitly terminate & reap the child process!
        let requested_proto = cfg
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("2025-03-26");
        let init = match handle
            .send_rpc(
                "initialize",
                json!({
                    "protocolVersion": requested_proto,
                    "capabilities": {},
                    "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
                }),
            )
            .await
        {
            Ok(v) => v,
            Err(e) => {
                handle.terminate().await;
                return Err(format!("MCP initialize failed for `{name}`: {e}"));
            }
        };
        handle
            .send_notification("notifications/initialized", json!({}))
            .await;

        let protocol_version = init
            .get("protocolVersion")
            .and_then(Value::as_str)
            .map(String::from);
        let server_impl = init.get("serverInfo").and_then(|si| {
            let n = si.get("name").and_then(Value::as_str)?;
            let v = si.get("version").and_then(Value::as_str).unwrap_or("0.0.0");
            Some((n.to_string(), v.to_string()))
        });

        let caps = init.get("capabilities");
        let has_prompts_cap = caps.and_then(|c| c.get("prompts")).is_some();
        let has_resources_cap = caps.and_then(|c| c.get("resources")).is_some();

        let raw_tools = Self::paginate_stdio_list(&mut handle, "tools/list", "tools").await;
        let validated_tools = extract_validated_tools(&json!({ "tools": raw_tools }));

        let prompts = if has_prompts_cap {
            Self::paginate_stdio_list(&mut handle, "prompts/list", "prompts").await
        } else {
            Vec::new()
        };

        let resources = if has_resources_cap {
            Self::paginate_stdio_list(&mut handle, "resources/list", "resources").await
        } else {
            Vec::new()
        };

        let resource_templates = if has_resources_cap {
            Self::paginate_stdio_list(
                &mut handle,
                "resources/templates/list",
                "resourceTemplates",
            )
            .await
        } else {
            Vec::new()
        };

        Ok(RunningServerState {
            name: name.into(),
            identity,
            era: NegotiatedProtocolEra::Stdio,
            protocol_version,
            server_impl,
            session_id: None,
            sse_endpoint: None,
            base_url: None,
            headers: HashMap::new(),
            env: cfg.get("env").cloned().unwrap_or_else(|| json!({})),
            icons: cfg
                .get("icons")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            descriptions: cfg
                .get("descriptions")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            stdio: Some(Arc::new(AsyncMutex::new(handle))),
            tools: validated_tools,
            prompts,
            resources,
            resource_templates,
            started_at: now_ms(),
        })
    }

    async fn start_remote_server(
        &self,
        name: &str,
        cfg: &Value,
        identity: McpServerIdentity,
    ) -> Result<RunningServerState, String> {
        let base_url = cfg
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .ok_or_else(|| format!("Remote MCP server `{name}` has invalid baseUrl"))?
            .to_string();

        let mut headers: HashMap<String, String> = HashMap::new();
        if let Some(hmap) = cfg.get("customHeaders").and_then(Value::as_object) {
            for (k, v) in hmap {
                if let Some(s) = v.as_str() {
                    headers.insert(k.clone(), s.to_string());
                }
            }
        }
        // Static Authorization header takes precedence over OAuth bearer token!
        let has_static_auth = headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("authorization"));
        if !has_static_auth {
            if let Some(token) = self.load_server_token(&identity.server_id) {
                headers.insert("Authorization".into(), format!("Bearer {token}"));
            }
        }

        let force_legacy = cfg
            .get("forceLegacyWire")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let init_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
            }
        });

        let client = self.http_client(30);
        let mut init_result = Value::Null;
        let (era, session_id, sse_endpoint) = if !force_legacy {
            let mut req = client
                .post(&base_url)
                .header("Accept", "application/json, text/event-stream")
                .header("Content-Type", "application/json");
            for (k, v) in &headers {
                req = req.header(k, v);
            }
            let resp = match req.json(&init_body).send().await {
                Ok(r) => r,
                Err(e) => {
                    let is_timeout = e.is_timeout();
                    self.record_diag(name, |d| {
                        d.probe_outcome = "failed".into();
                        d.probe_reason_code = Some(if is_timeout {
                            "timeout".into()
                        } else {
                            "transport-error".into()
                        });
                    });
                    return Err(format!(
                        "Streamable HTTP transport error (not falling back to legacy SSE): {e}"
                    ));
                }
            };
            let status = resp.status().as_u16();
            // Strict protocol negotiation rule:
            // NEVER fall back on 401/403 (auth failure), 5xx (server error), or network timeout!
            if status == 401 || status == 403 {
                self.record_diag(name, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some("authentication-required".into());
                });
                return Err(format!("MCP authorization required (HTTP {status})"));
            }
            if status >= 500 {
                self.record_diag(name, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some("http-server-error".into());
                });
                return Err(format!("MCP remote server error (HTTP {status})"));
            }
            if status == 404 || status == 405 {
                let ep = self.probe_legacy_sse(&base_url, &headers).await?;
                self.record_diag(name, |d| {
                    d.probe_outcome = "legacy-fallback".into();
                    d.probe_reason_code = Some("valid-legacy-signal".into());
                });
                (NegotiatedProtocolEra::LegacySse, None, Some(ep))
            } else if resp.status().is_success() {
                let sid = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                init_result = read_rpc_http_response(resp, 1).await.unwrap_or(Value::Null);
                self.record_diag(name, |d| {
                    d.probe_outcome = "modern".into();
                    d.probe_reason_code = Some("modern-accepted".into());
                });
                (NegotiatedProtocolEra::StreamableHttp, sid, None)
            } else {
                self.record_diag(name, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some("transport-error".into());
                });
                return Err(format!("MCP Streamable HTTP unexpected HTTP {status}"));
            }
        } else {
            let ep = self.probe_legacy_sse(&base_url, &headers).await?;
            self.record_diag(name, |d| {
                d.probe_outcome = "legacy-fallback".into();
                d.probe_reason_code = Some("valid-legacy-signal".into());
            });
            (NegotiatedProtocolEra::LegacySse, None, Some(ep))
        };

        let protocol_version = init_result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .map(String::from);
        let server_impl = init_result.get("serverInfo").and_then(|si| {
            let n = si.get("name").and_then(Value::as_str)?;
            let v = si.get("version").and_then(Value::as_str).unwrap_or("0.0.0");
            Some((n.to_string(), v.to_string()))
        });

        let mut state = RunningServerState {
            name: name.into(),
            identity,
            era,
            protocol_version,
            server_impl,
            session_id,
            sse_endpoint,
            base_url: Some(base_url),
            headers,
            env: cfg.get("env").cloned().unwrap_or_else(|| json!({})),
            icons: cfg
                .get("icons")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            descriptions: cfg
                .get("descriptions")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            stdio: None,
            tools: Vec::new(),
            prompts: Vec::new(),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            started_at: now_ms(),
        };

        let caps = init_result.get("capabilities");
        let has_prompts_cap = caps.and_then(|c| c.get("prompts")).is_some();
        let has_resources_cap = caps.and_then(|c| c.get("resources")).is_some();

        let raw_tools = self.paginate_remote_list(&state, "tools/list", "tools").await;
        state.tools = extract_validated_tools(&json!({ "tools": raw_tools }));
        if has_prompts_cap {
            state.prompts = self
                .paginate_remote_list(&state, "prompts/list", "prompts")
                .await;
        }
        if has_resources_cap {
            state.resources = self
                .paginate_remote_list(&state, "resources/list", "resources")
                .await;
            state.resource_templates = self
                .paginate_remote_list(&state, "resources/templates/list", "resourceTemplates")
                .await;
        }

        Ok(state)
    }

    /// Streams SSE chunks with a 5-second deadline and stops immediately upon receiving the first
    /// `event: endpoint` + `data:` line — NEVER blocks waiting for an infinite SSE stream to close!
    async fn probe_legacy_sse(
        &self,
        base_url: &str,
        headers: &HashMap<String, String>,
    ) -> Result<String, String> {
        let client = self.http_client(15);
        let mut req = client.get(base_url).header("Accept", "text/event-stream");
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Legacy SSE connect failed: {e}"))?;
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(format!("Legacy SSE authorization required (HTTP {status})"));
        }
        if !resp.status().is_success() {
            return Err(format!("Legacy SSE rejected with HTTP {status}"));
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut buf = String::new();
        let mut pending_event: Option<String> = None;
        let mut stream = resp.bytes_stream();

        while let Ok(Some(Ok(chunk))) =
            tokio::time::timeout_at(deadline, stream.next()).await
        {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_string();
                buf.drain(..=pos);
                if line.is_empty() {
                    pending_event = None;
                    continue;
                }
                if let Some(ev) = line.strip_prefix("event:") {
                    pending_event = Some(ev.trim().to_string());
                } else if let Some(data) = line.strip_prefix("data:") {
                    let target = data.trim();
                    let is_endpoint = pending_event
                        .as_deref()
                        .is_none_or(|e| e.eq_ignore_ascii_case("endpoint"));
                    if is_endpoint && !target.is_empty() {
                        return Ok(resolve_sse_endpoint(base_url, target));
                    }
                }
            }
            if buf.len() > 64 * 1024 {
                break;
            }
        }

        // Check any trailing line without newline (for one-shot non-streaming mock responses)
        for line in buf.lines() {
            if let Some(data) = line.trim().strip_prefix("data:") {
                let target = data.trim();
                if !target.is_empty() {
                    return Ok(resolve_sse_endpoint(base_url, target));
                }
            }
        }
        Ok(base_url.to_string())
    }

    async fn remote_rpc(
        &self,
        state: &RunningServerState,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let endpoint = state
            .sse_endpoint
            .as_deref()
            .or(state.base_url.as_deref())
            .ok_or_else(|| "remote MCP endpoint missing".to_string())?;
        let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let client = self.http_client(60);
        let mut req = client
            .post(endpoint)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(sid) = &state.session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        for (k, v) in &state.headers {
            req = req.header(k, v);
        }
        let resp = req
            .json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .send()
            .await
            .map_err(|e| format!("MCP remote RPC `{method}` failed: {e}"))?;
        let status = resp.status();
        if status.as_u16() == 202 {
            return Ok(Value::Null);
        }
        if !status.is_success() {
            return Err(format!(
                "MCP remote RPC `{method}` HTTP {}",
                status.as_u16()
            ));
        }
        read_rpc_http_response(resp, id).await
    }

    async fn paginate_stdio_list(
        handle: &mut StdioProcessHandle,
        method: &str,
        list_key: &str,
    ) -> Vec<Value> {
        let mut items = Vec::new();
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_MCP_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let Ok(res) = handle.send_rpc(method, params).await else {
                break;
            };
            if let Some(arr) = res.get(list_key).and_then(Value::as_array) {
                items.extend(arr.iter().cloned());
            }
            let next_cursor = res
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            match next_cursor {
                Some(nc) if seen_cursors.insert(nc.clone()) => cursor = Some(nc),
                _ => break,
            }
        }
        items
    }

    async fn paginate_remote_list(
        &self,
        state: &RunningServerState,
        method: &str,
        list_key: &str,
    ) -> Vec<Value> {
        let mut items = Vec::new();
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_MCP_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let Ok(res) = self.remote_rpc(state, method, params).await else {
                break;
            };
            if let Some(arr) = res.get(list_key).and_then(Value::as_array) {
                items.extend(arr.iter().cloned());
            }
            let next_cursor = res
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            match next_cursor {
                Some(nc) if seen_cursors.insert(nc.clone()) => cursor = Some(nc),
                _ => break,
            }
        }
        items
    }

    async fn brave_web_search_with_base(
        &self,
        api_base: &str,
        api_key: &str,
        query: &str,
        count: u64,
        offset: u64,
        limiter: &BraveRateLimiter,
    ) -> Result<Vec<Value>, String> {
        limiter.wait_turn().await?;
        let clamped_count = count.clamp(1, 20);
        let endpoint = format!("{}/res/v1/web/search", api_base.trim_end_matches('/'));
        let search_url = url::Url::parse_with_params(
            &endpoint,
            &[
                ("q", query),
                ("count", &clamped_count.to_string()),
                ("offset", &offset.to_string()),
            ],
        )
        .map_err(|e| format!("Brave search URL error: {e}"))?;
        let resp = self
            .http_client(20)
            .get(search_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| format!("Brave web search failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Brave API error: HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Brave web search response parse failed: {e}"))?;
        let results = body
            .pointer("/web/results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(results
            .iter()
            .enumerate()
            .map(|(idx, r)| {
                let title = r.get("title").and_then(Value::as_str).unwrap_or("");
                let description = r.get("description").and_then(Value::as_str).unwrap_or("");
                let url_str = r.get("url").and_then(Value::as_str).unwrap_or("");
                let blob = json!({
                    "title": title,
                    "url": url_str,
                    "rank": idx + 1,
                    "content": description,
                });
                json!({
                    "type": "resource",
                    "resource": {
                        "uri": url_str,
                        "mimeType": "application/deepchat-webpage",
                        "text": blob.to_string(),
                    }
                })
            })
            .collect())
    }

    async fn brave_local_search_with_base(
        &self,
        api_base: &str,
        api_key: &str,
        query: &str,
        count: u64,
        limiter: &BraveRateLimiter,
    ) -> Result<(Vec<Value>, bool), String> {
        let base = api_base.trim_end_matches('/');
        let clamped_count = count.clamp(1, 20);

        // Step 1: Location ID discovery via web/search?result_filter=locations
        limiter.wait_turn().await?;
        let search_url = url::Url::parse_with_params(
            &format!("{base}/res/v1/web/search"),
            &[
                ("q", query),
                ("search_lang", "en"),
                ("result_filter", "locations"),
                ("count", &clamped_count.to_string()),
            ],
        )
        .map_err(|e| format!("Brave local search URL error: {e}"))?;
        let web_resp = self
            .http_client(20)
            .get(search_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| format!("Brave local search failed: {e}"))?;
        if !web_resp.status().is_success() {
            return Err(format!(
                "Brave API error: HTTP {}",
                web_resp.status().as_u16()
            ));
        }
        let web_data: Value = web_resp
            .json()
            .await
            .map_err(|e| format!("Brave local search parse failed: {e}"))?;
        let location_ids: Vec<String> = web_data
            .pointer("/locations/results")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        item.get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(String::from)
                    })
                    .collect()
            })
            .unwrap_or_default();

        if location_ids.is_empty() {
            let web_results = self
                .brave_web_search_with_base(api_base, api_key, query, clamped_count, 0, limiter)
                .await?;
            return Ok((web_results, false));
        }

        // Step 2: Fetch POI details sequentially under the shared rate limiter
        limiter.wait_turn().await?;
        let mut pois_url = url::Url::parse(&format!("{base}/res/v1/local/pois"))
            .map_err(|e| format!("Brave POI URL error: {e}"))?;
        {
            let mut pairs = pois_url.query_pairs_mut();
            for id in &location_ids {
                pairs.append_pair("ids", id);
            }
        }
        let pois_resp = self
            .http_client(20)
            .get(pois_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| format!("Brave POI lookup failed: {e}"))?;
        if !pois_resp.status().is_success() {
            return Err(format!(
                "Brave API error: HTTP {}",
                pois_resp.status().as_u16()
            ));
        }
        let pois_data: Value = pois_resp
            .json()
            .await
            .map_err(|e| format!("Brave POI parse failed: {e}"))?;
        let pois = pois_data
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if pois.is_empty() {
            let web_results = self
                .brave_web_search_with_base(api_base, api_key, query, clamped_count, 0, limiter)
                .await?;
            return Ok((web_results, false));
        }

        // Step 3: Fetch POI descriptions sequentially under the shared rate limiter
        limiter.wait_turn().await?;
        let mut desc_url = url::Url::parse(&format!("{base}/res/v1/local/descriptions"))
            .map_err(|e| format!("Brave descriptions URL error: {e}"))?;
        {
            let mut pairs = desc_url.query_pairs_mut();
            for id in &location_ids {
                pairs.append_pair("ids", id);
            }
        }
        let desc_resp = self
            .http_client(20)
            .get(desc_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| format!("Brave descriptions lookup failed: {e}"))?;
        if !desc_resp.status().is_success() {
            return Err(format!(
                "Brave API error: HTTP {}",
                desc_resp.status().as_u16()
            ));
        }
        let desc_data: Value = desc_resp
            .json()
            .await
            .map_err(|e| format!("Brave descriptions parse failed: {e}"))?;
        let descriptions: HashMap<String, String> = desc_data
            .get("results")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let id = item.get("id").and_then(Value::as_str)?;
                        let desc = item
                            .get("description")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())?;
                        Some((id.to_string(), desc.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Step 4: Format POI blocks using updated Brave local schema fields
        let blocks: Vec<Value> = pois
            .iter()
            .enumerate()
            .map(|(idx, poi)| {
                let id = poi.get("id").and_then(Value::as_str).unwrap_or("");
                let title = poi.get("title").and_then(Value::as_str).unwrap_or("");
                let address = poi
                    .pointer("/postal_address/displayAddress")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("N/A");
                let phone = poi
                    .pointer("/contact/telephone")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("N/A");
                let rating_value = poi
                    .pointer("/rating/ratingValue")
                    .and_then(|v| {
                        if let Some(n) = v.as_f64() {
                            if n.fract() == 0.0 {
                                Some(format!("{n:.0}"))
                            } else {
                                Some(n.to_string())
                            }
                        } else {
                            v.as_str().map(String::from)
                        }
                    })
                    .unwrap_or_else(|| "N/A".to_string());
                let review_count = poi
                    .pointer("/rating/reviewCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let rating = format!("{rating_value} ({review_count} reviews)");
                let price_range = poi
                    .get("price_range")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("N/A");
                let hours_parts: Vec<String> = poi
                    .pointer("/opening_hours/days")
                    .and_then(Value::as_array)
                    .map(|days| {
                        days.iter()
                            .filter_map(Value::as_array)
                            .flatten()
                            .filter_map(|slot| {
                                let abbr = slot.get("abbr_name").and_then(Value::as_str)?;
                                let opens = slot.get("opens").and_then(Value::as_str)?;
                                let closes = slot.get("closes").and_then(Value::as_str)?;
                                Some(format!("{abbr} {opens}-{closes}"))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let hours = if hours_parts.is_empty() {
                    "N/A".to_string()
                } else {
                    hours_parts.join(", ")
                };
                let description = descriptions
                    .get(id)
                    .map(String::as_str)
                    .unwrap_or("No description available");

                let blob = json!({
                    "title": title,
                    "address": address,
                    "phone": phone,
                    "rating": rating,
                    "priceRange": price_range,
                    "hours": hours,
                    "description": description,
                    "rank": idx + 1,
                });
                json!({
                    "type": "resource",
                    "resource": {
                        "uri": format!("brave-local://{id}"),
                        "mimeType": "application/deepchat-local-business",
                        "text": blob.to_string(),
                    }
                })
            })
            .collect();

        Ok((blocks, true))
    }

    /// Stops a running MCP server and reaps any on-demand stdio child process within <= 5s!
    pub async fn stop_server(&self, name: &str) -> bool {
        let removed = self.running.lock().await.remove(name);
        if let Some(state) = removed {
            if let Some(stdio_arc) = state.stdio {
                let mut handle = stdio_arc.lock().await;
                handle.terminate().await;
            }
            self.record_diag(name, |d| {
                d.connection_state = "stopped".into();
                d.lifecycle_status = "stopped".into();
            });
            self.emit_server_status(name, "stopped", false, Some("shutdown"), Some("shutdown"), None);
            self.emit(
                "mcp.server.stopped",
                json!({
                    "serverName": name,
                    "version": self.next_version(),
                }),
            );
            return true;
        }
        false
    }

    pub async fn shutdown(&self) {
        let names: Vec<String> = self.running.lock().await.keys().cloned().collect();
        for n in names {
            let _ = self.stop_server(&n).await;
        }
        if let Ok(mut g) = self.pending_decisions.lock() {
            g.clear();
        }
    }

    pub async fn active_stdio_process_count(&self) -> usize {
        self.running
            .lock()
            .await
            .values()
            .filter(|s| s.stdio.is_some())
            .count()
    }

    pub fn register_plugin_mcp_server(&self, spec: ManagedPluginMcpServer) {
        if let Ok(mut g) = self.managed_plugin_servers.lock() {
            g.insert(spec.server_id.clone(), spec);
        }
    }

    pub fn unregister_plugin_mcp_servers_sync(&self, plugin_id: &str) -> Vec<String> {
        let mut removed = Vec::new();
        if let Ok(mut g) = self.managed_plugin_servers.lock() {
            g.retain(|sid, spec| {
                if spec.plugin_id == plugin_id {
                    removed.push(sid.clone());
                    false
                } else {
                    true
                }
            });
        }
        removed
    }

    pub fn unregister_plugin_mcp_server_by_id(&self, plugin_id: &str, server_id: &str) -> bool {
        if let Ok(mut g) = self.managed_plugin_servers.lock() {
            if g.get(server_id).is_some_and(|s| s.plugin_id == plugin_id) {
                g.remove(server_id);
                return true;
            }
        }
        false
    }

    pub fn get_managed_server_auth_status(&self, plugin_id: &str, server_id: &str) -> Value {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(|| json!({ "type": "http", "authorization": { "mode": "interactive" } }));
        self.build_server_auth_status(server_id, &auth_key, &cfg, None)
    }

    pub fn start_managed_server_auth(
        &self,
        plugin_id: &str,
        server_id: &str,
        auth_url: Option<&str>,
    ) -> Value {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        if let Ok(mut g) = self.auth_states.lock() {
            g.insert(auth_key.clone(), "authenticating".into());
        }
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(|| json!({ "type": "http", "authorization": { "mode": "interactive" } }));
        let target_url = auth_url
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .or_else(|| {
                cfg.pointer("/authorization/authorizationServerIssuer")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            })
            .or_else(|| {
                cfg.get("baseUrl")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            });
        if let (Some(ctx), Some(url)) = (self.ctx.get(), target_url) {
            let _ = ctx.host.open_external(url);
        }
        self.build_server_auth_status(server_id, &auth_key, &cfg, None)
    }

    pub fn complete_managed_server_auth(
        &self,
        plugin_id: &str,
        server_id: &str,
        callback_url: &str,
    ) -> Result<Value, String> {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        let parsed =
            url::Url::parse(callback_url).map_err(|e| format!("Invalid callback URL: {e}"))?;
        let params_map: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(|| json!({ "type": "http", "authorization": { "mode": "interactive" } }));
        let mut err_opt: Option<String> = None;
        if let Some(err) = params_map.get("error") {
            err_opt = Some(
                params_map
                    .get("error_description")
                    .cloned()
                    .unwrap_or_else(|| err.clone()),
            );
            if let Ok(mut g) = self.auth_states.lock() {
                g.insert(auth_key.clone(), "error".into());
            }
        } else if let Some(tok) = params_map
            .get("access_token")
            .or_else(|| params_map.get("code"))
        {
            let _ = self.save_server_token(&auth_key, tok);
            if let Ok(mut g) = self.auth_states.lock() {
                g.remove(&auth_key);
            }
        } else {
            err_opt = Some("Callback URL missing authorization code".into());
            if let Ok(mut g) = self.auth_states.lock() {
                g.insert(auth_key.clone(), "error".into());
            }
        }
        Ok(self.build_server_auth_status(server_id, &auth_key, &cfg, err_opt))
    }

    pub async fn logout_managed_server_auth(&self, plugin_id: &str, server_id: &str) -> Value {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        if let Ok(mut g) = self.memory_tokens.lock() {
            g.remove(&auth_key);
        }
        if let Ok(mut g) = self.auth_states.lock() {
            g.remove(&auth_key);
        }
        let _ = self.delete_mcp_setting(&format!("oauth:{auth_key}"));
        let _ = self.stop_server(server_id).await;
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(|| json!({ "type": "http", "authorization": { "mode": "interactive" } }));
        self.build_server_auth_status(server_id, &auth_key, &cfg, None)
    }

    pub async fn stop_managed_plugin_servers(&self, server_ids: Vec<String>) {
        for sid in server_ids {
            let _ = self.stop_server(&sid).await;
        }
    }

    pub fn is_managed_server_running(&self, server_id: &str) -> bool {
        self.running
            .try_lock()
            .map(|g| g.contains_key(server_id))
            .unwrap_or(false)
    }

    /// Resolves plugin tool policy (`"allow" | "ask" | "deny"`) for an exposed chat tool name.
    pub fn get_plugin_tool_policy(&self, exposed_tool_name: &str) -> Option<String> {
        let managed = self.managed_plugin_servers.lock().ok()?;
        for spec in managed.values() {
            let orig_opt = match &spec.tool_prefix {
                Some(prefix) => exposed_tool_name.strip_prefix(prefix.as_str()),
                None => spec
                    .tool_policies
                    .contains_key(exposed_tool_name)
                    .then_some(exposed_tool_name),
            };
            if let Some(orig) = orig_opt {
                if let Some(decision) = spec.tool_policies.get(orig) {
                    return Some(decision.clone());
                }
            }
        }
        None
    }

    /// Lazily spawns a plugin-managed `onDemand` MCP server if not already running.
    pub async fn ensure_managed_server_started(&self, server_id: &str) -> Result<usize, String> {
        {
            let guard = self.running.lock().await;
            if let Some(existing) = guard.get(server_id) {
                return Ok(existing.tools.len());
            }
        }
        let spec = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).cloned())
            .ok_or_else(|| format!("Managed plugin MCP server `{server_id}` is not registered"))?;

        let identity = McpServerIdentity {
            server_id: format!("plugin:{}:{}", spec.plugin_id, spec.server_id),
            config_generation: 1,
            binding_hash: Self::compute_binding_hash(&spec.config),
        };
        let server_type = spec
            .config
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stdio");
        let state = match server_type {
            "http" | "sse" => {
                self.start_remote_server(&spec.server_id, &spec.config, identity)
                    .await?
            }
            _ => {
                self.start_stdio_server(&spec.server_id, &spec.config, identity)
                    .await?
            }
        };
        let tool_count = state.tools.len();
        let era_diag = match state.era {
            NegotiatedProtocolEra::LegacySse => "legacy",
            _ => "modern",
        };
        self.running
            .lock()
            .await
            .insert(spec.server_id.clone(), state);
        self.record_diag(&spec.server_id, |d| {
            d.connection_state = "running".into();
            d.lifecycle_status = "connected".into();
            d.last_error = None;
            d.era = era_diag.into();
        });
        self.emit_server_status(&spec.server_id, "connected", true, Some("on-demand"), None, None);
        Ok(tool_count)
    }

    /// Invokes a tool on a registered plugin-managed MCP server, starting it on demand if needed.
    pub async fn call_managed_plugin_tool(
        &self,
        server_id: &str,
        original_tool_name: &str,
        args: Value,
    ) -> Result<Value, String> {
        let policy = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| {
                g.get(server_id)
                    .and_then(|s| s.tool_policies.get(original_tool_name).cloned())
            });
        if policy.as_deref() == Some("deny") {
            return Err(format!(
                "Tool `{original_tool_name}` on `{server_id}` is denied by plugin policy"
            ));
        }

        self.ensure_managed_server_started(server_id).await?;
        match self.call_tool(server_id, original_tool_name, args.clone()).await {
            Ok(v) => Ok(v),
            Err(err)
                if err.contains("closed stdout")
                    || err.contains("stdio write failed")
                    || err.contains("stdio read failed") =>
            {
                // Stale helper process exited; cleanly respawn once and retry.
                let _ = self.stop_server(server_id).await;
                self.ensure_managed_server_started(server_id).await?;
                self.call_tool(server_id, original_tool_name, args).await
            }
            Err(err) => Err(err),
        }
    }

    /// Lists all active MCP tools formatted for `NativeLlmEngine` chat completions.
    pub async fn list_active_tool_definitions_for_chat(&self) -> Vec<ToolDefinition> {
        let mcp_enabled = self.get_mcp_enabled_sync();
        let running = self.running.lock().await;
        let managed_snapshot = self
            .managed_plugin_servers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        Self::collect_chat_tools(&running, &managed_snapshot, mcp_enabled)
    }

    pub fn list_active_tool_definitions_for_chat_sync(&self) -> Vec<ToolDefinition> {
        let mcp_enabled = self.get_mcp_enabled_sync();
        let running_opt = self.running.try_lock().ok();
        let managed_snapshot = self
            .managed_plugin_servers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        match running_opt {
            Some(running) => Self::collect_chat_tools(&running, &managed_snapshot, mcp_enabled),
            None => Self::collect_managed_chat_tools(None, &managed_snapshot),
        }
    }

    fn collect_chat_tools(
        running: &HashMap<String, RunningServerState>,
        managed: &HashMap<String, ManagedPluginMcpServer>,
        mcp_enabled: bool,
    ) -> Vec<ToolDefinition> {
        let mut out = Vec::new();
        if mcp_enabled {
            for (sname, state) in running {
                if managed.contains_key(sname) {
                    continue;
                }
                for t in &state.tools {
                    let name = t.get("name").and_then(Value::as_str).unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let description = t
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let parameters = t
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    out.push(ToolDefinition {
                        name: name.to_string(),
                        description,
                        parameters,
                    });
                }
            }
        }
        out.extend(Self::collect_managed_chat_tools(Some(running), managed));
        out
    }

    fn collect_managed_chat_tools(
        running: Option<&HashMap<String, RunningServerState>>,
        managed: &HashMap<String, ManagedPluginMcpServer>,
    ) -> Vec<ToolDefinition> {
        let mut out = Vec::new();
        let mut server_ids: Vec<&String> = managed.keys().collect();
        server_ids.sort();
        for sid in server_ids {
            let Some(spec) = managed.get(sid) else {
                continue;
            };
            let live_tools = running
                .and_then(|r| r.get(sid))
                .map(|st| &st.tools)
                .filter(|v| !v.is_empty());
            let source_tools = live_tools.unwrap_or(&spec.catalog_tools);
            for t in source_tools {
                let orig_name = t.get("name").and_then(Value::as_str).unwrap_or("");
                if orig_name.is_empty() {
                    continue;
                }
                if spec
                    .tool_policies
                    .get(orig_name)
                    .is_some_and(|p| p == "deny")
                {
                    continue;
                }
                let exposed_name = match &spec.tool_prefix {
                    Some(prefix) => format!("{prefix}{orig_name}"),
                    None => orig_name.to_string(),
                };
                let description = t
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let parameters = t
                    .get("inputSchema")
                    .or_else(|| t.get("input_schema"))
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                out.push(ToolDefinition {
                    name: exposed_name,
                    description,
                    parameters,
                });
            }
        }
        out
    }

    /// Invokes an MCP tool from the chat agent loop; checks plugin-managed `onDemand` servers
    /// first, then searches running servers when `server_name` is `None`.
    pub async fn call_tool_for_chat(
        &self,
        server_name: Option<&str>,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let managed_match: Option<(String, String)> = {
            let managed = self.managed_plugin_servers.lock().ok();
            managed.and_then(|g| {
                if let Some(sname) = server_name.filter(|s| !s.is_empty()) {
                    if let Some(spec) = g.get(sname) {
                        let orig = spec
                            .tool_prefix
                            .as_deref()
                            .and_then(|p| tool_name.strip_prefix(p))
                            .unwrap_or(tool_name);
                        return Some((spec.server_id.clone(), orig.to_string()));
                    }
                }
                for spec in g.values() {
                    if let Some(prefix) = &spec.tool_prefix {
                        if let Some(orig) = tool_name.strip_prefix(prefix.as_str()) {
                            return Some((spec.server_id.clone(), orig.to_string()));
                        }
                    } else if spec
                        .catalog_tools
                        .iter()
                        .any(|t| t.get("name").and_then(Value::as_str) == Some(tool_name))
                    {
                        return Some((spec.server_id.clone(), tool_name.to_string()));
                    }
                }
                None
            })
        };

        if let Some((sid, orig_name)) = managed_match {
            return self
                .call_managed_plugin_tool(&sid, &orig_name, args.clone())
                .await;
        }

        let target_server = if let Some(s) = server_name.filter(|s| !s.is_empty()) {
            s.to_string()
        } else {
            let running = self.running.lock().await;
            running
                .iter()
                .find(|(_, st)| {
                    st.tools
                        .iter()
                        .any(|t| t.get("name").and_then(Value::as_str) == Some(tool_name))
                })
                .map(|(sname, _)| sname.clone())
                .ok_or_else(|| format!("No running MCP server exposes tool `{tool_name}`"))?
        };
        self.call_tool(&target_server, tool_name, args.clone())
            .await
    }

    pub async fn call_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, String> {
        let (era, stdio_opt, remote_clone) = {
            let guard = self.running.lock().await;
            let state = guard
                .get(server_name)
                .ok_or_else(|| format!("MCP server `{server_name}` is not running"))?;
            let remote = if matches!(
                state.era,
                NegotiatedProtocolEra::StreamableHttp | NegotiatedProtocolEra::LegacySse
            ) {
                Some((
                    state.sse_endpoint.clone(),
                    state.base_url.clone(),
                    state.session_id.clone(),
                    state.headers.clone(),
                ))
            } else {
                None
            };
            (state.era.clone(), state.stdio.as_ref().map(Arc::clone), remote)
        };

        match era {
            NegotiatedProtocolEra::Inmemory => {
                self.call_inmemory_tool(server_name, tool_name, &args).await
            }
            NegotiatedProtocolEra::Stdio => {
                let stdio = stdio_opt.ok_or_else(|| "stdio handle missing".to_string())?;
                let mut handle = stdio.lock().await;
                handle
                    .send_rpc(
                        "tools/call",
                        json!({ "name": tool_name, "arguments": args }),
                    )
                    .await
            }
            NegotiatedProtocolEra::StreamableHttp | NegotiatedProtocolEra::LegacySse => {
                let (sse_ep, base_url, sid, headers) =
                    remote_clone.ok_or_else(|| "remote MCP endpoint missing".to_string())?;
                let endpoint = sse_ep
                    .as_deref()
                    .or(base_url.as_deref())
                    .ok_or_else(|| "remote MCP endpoint missing".to_string())?;
                let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
                let client = self.http_client(60);
                let mut req = client
                    .post(endpoint)
                    .header("Accept", "application/json, text/event-stream")
                    .header("Content-Type", "application/json");
                if let Some(s) = &sid {
                    req = req.header("Mcp-Session-Id", s);
                }
                for (k, v) in &headers {
                    req = req.header(k, v);
                }
                let resp = req
                    .json(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "method": "tools/call",
                        "params": { "name": tool_name, "arguments": args }
                    }))
                    .send()
                    .await
                    .map_err(|e| format!("MCP remote RPC `tools/call` failed: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!(
                        "MCP remote RPC `tools/call` HTTP {}",
                        resp.status().as_u16()
                    ));
                }
                read_rpc_http_response(resp, id).await
            }
        }
    }

    async fn server_rpc(
        &self,
        server_name: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let guard = self.running.lock().await;
        let state = guard
            .get(server_name)
            .ok_or_else(|| format!("MCP server `{server_name}` is not running"))?;
        match state.era {
            NegotiatedProtocolEra::Inmemory => Ok(json!({})),
            NegotiatedProtocolEra::Stdio => {
                let stdio = state
                    .stdio
                    .as_ref()
                    .map(Arc::clone)
                    .ok_or_else(|| "stdio handle missing".to_string())?;
                drop(guard);
                let mut handle = stdio.lock().await;
                handle.send_rpc(method, params).await
            }
            NegotiatedProtocolEra::StreamableHttp | NegotiatedProtocolEra::LegacySse => {
                self.remote_rpc(state, method, params).await
            }
        }
    }

    async fn call_inmemory_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let env = self
            .running
            .lock()
            .await
            .get(server_name)
            .map(|s| s.env.clone())
            .unwrap_or_else(|| json!({}));

        match (server_name, tool_name) {
            ("builtinKnowledge", "query_knowledge") => {
                let kb = args
                    .get("knowledgeBaseId")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let hits = self.knowledge.query(kb, q, 6).await?;
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&hits).unwrap_or_default() }],
                    "structuredContent": { "results": hits },
                    "isError": false,
                }))
            }
            ("conversationSearch" | "deepchat-inmemory/conversation-search-server", "search_conversations") => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let res = self
                    .sessions
                    .handle_route("sessions.searchHistory", &json!({ "query": q }), 1)
                    .await
                    .unwrap_or_else(|| Ok(json!({ "hits": [] })))?;
                Ok(json!({
                    "content": [{ "type": "text", "text": res.to_string() }],
                    "structuredContent": res,
                    "isError": false,
                }))
            }
            ("bochaSearch", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let count = args.get("count").and_then(Value::as_u64).unwrap_or(8);
                let api_key = env
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty() && !k.starts_with("YOUR_"))
                    .ok_or_else(|| "Bocha Search API key not configured".to_string())?;
                let resp = self
                    .http_client(20)
                    .post("https://api.bochaai.com/v1/web-search")
                    .bearer_auth(api_key)
                    .json(&json!({ "query": q, "count": count, "summary": true }))
                    .send()
                    .await
                    .map_err(|e| format!("Bocha search failed: {e}"))?;
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
                    "structuredContent": body,
                    "isError": false,
                }))
            }
            ("braveSearch", "brave_local_search") => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let count = args.get("count").and_then(Value::as_u64).unwrap_or(5);
                let api_key = env
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty() && !k.starts_with("YOUR_"))
                    .ok_or_else(|| "Brave Search API key not configured".to_string())?;
                let (results, is_local) = self
                    .brave_local_search_with_base(
                        "https://api.search.brave.com",
                        api_key,
                        q,
                        count,
                        &self.brave_rate_limiter,
                    )
                    .await?;
                let summary_text = if is_local {
                    format!("Found {} local results for \"{}\"", results.len(), q)
                } else {
                    format!(
                        "No local results found; fell back to web search ({} results for \"{}\")",
                        results.len(),
                        q
                    )
                };
                let mut content = Vec::with_capacity(results.len() + 1);
                content.push(json!({ "type": "text", "text": summary_text }));
                content.extend(results.iter().cloned());
                Ok(json!({
                    "content": content,
                    "structuredContent": { "results": results, "isLocal": is_local },
                    "isError": false,
                }))
            }
            ("braveSearch", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let count = args.get("count").and_then(Value::as_u64).unwrap_or(10);
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
                let api_key = env
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty() && !k.starts_with("YOUR_"))
                    .ok_or_else(|| "Brave Search API key not configured".to_string())?;
                let results = self
                    .brave_web_search_with_base(
                        "https://api.search.brave.com",
                        api_key,
                        q,
                        count,
                        offset,
                        &self.brave_rate_limiter,
                    )
                    .await?;
                let summary_text = format!("Found {} results for \"{}\"", results.len(), q);
                let mut content = Vec::with_capacity(results.len() + 1);
                content.push(json!({ "type": "text", "text": summary_text }));
                content.extend(results.iter().cloned());
                Ok(json!({
                    "content": content,
                    "structuredContent": { "results": results },
                    "isError": false,
                }))
            }
            ("contextSearch", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let api_key = env
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| "Context Search API key not configured".to_string())?;
                let resp = self
                    .http_client(20)
                    .post("https://api.context.dev/v1/search")
                    .bearer_auth(api_key)
                    .json(&json!({ "query": q }))
                    .send()
                    .await
                    .map_err(|e| format!("Context search failed: {e}"))?;
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
                    "structuredContent": body,
                    "isError": false,
                }))
            }
            ("difyKnowledge", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let first = env
                    .get("configs")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .ok_or_else(|| "Dify knowledge config not configured".to_string())?;
                let endpoint = first
                    .get("endpoint")
                    .and_then(Value::as_str)
                    .unwrap_or("http://localhost:3000/v1")
                    .trim_end_matches('/');
                let dataset_id = first.get("datasetId").and_then(Value::as_str).unwrap_or("");
                let api_key = first.get("apiKey").and_then(Value::as_str).unwrap_or("");
                let url = format!("{endpoint}/datasets/{dataset_id}/retrieve");
                let resp = self
                    .http_client(20)
                    .post(&url)
                    .bearer_auth(api_key)
                    .json(&json!({ "query": q }))
                    .send()
                    .await
                    .map_err(|e| format!("Dify retrieve failed: {e}"))?;
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
                    "structuredContent": body,
                    "isError": false,
                }))
            }
            ("ragflowKnowledge", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let first = env
                    .get("configs")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .ok_or_else(|| "RAGFlow knowledge config not configured".to_string())?;
                let endpoint = first
                    .get("endpoint")
                    .and_then(Value::as_str)
                    .unwrap_or("http://localhost:8000")
                    .trim_end_matches('/');
                let dataset_ids = first
                    .get("datasetIds")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let api_key = first.get("apiKey").and_then(Value::as_str).unwrap_or("");
                let url = format!("{endpoint}/api/v1/retrieval");
                let resp = self
                    .http_client(20)
                    .post(&url)
                    .bearer_auth(api_key)
                    .json(&json!({ "question": q, "dataset_ids": dataset_ids }))
                    .send()
                    .await
                    .map_err(|e| format!("RAGFlow retrieve failed: {e}"))?;
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
                    "structuredContent": body,
                    "isError": false,
                }))
            }
            ("fastGptKnowledge", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let first = env
                    .get("configs")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .ok_or_else(|| "FastGPT knowledge config not configured".to_string())?;
                let endpoint = first
                    .get("endpoint")
                    .and_then(Value::as_str)
                    .unwrap_or("http://localhost:3000/api")
                    .trim_end_matches('/');
                let dataset_id = first.get("datasetId").and_then(Value::as_str).unwrap_or("");
                let api_key = first.get("apiKey").and_then(Value::as_str).unwrap_or("");
                let url = format!("{endpoint}/core/dataset/searchTest");
                let resp = self
                    .http_client(20)
                    .post(&url)
                    .bearer_auth(api_key)
                    .json(&json!({ "datasetId": dataset_id, "text": q }))
                    .send()
                    .await
                    .map_err(|e| format!("FastGPT retrieve failed: {e}"))?;
                let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
                    "structuredContent": body,
                    "isError": false,
                }))
            }
            _ => {
                let prompts = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    Ok(get_app_setting(conn, "customPrompts")
                        .or_else(|| get_app_setting(conn, "cfg:config.listCustomPrompts"))
                        .unwrap_or_else(|| json!([])))
                })?;
                Ok(json!({
                    "content": [{ "type": "text", "text": prompts.to_string() }],
                    "structuredContent": { "prompts": prompts },
                    "isError": false,
                }))
            }
        }
    }

    /// Returns strictly REDACTED server diagnostics (compat helper preserved for Wave 5 unit tests).
    pub async fn get_redacted_diagnostics(&self, server_name: &str) -> Result<Value, String> {
        let configs = self.list_server_configs()?;
        let cfg = configs
            .get(server_name)
            .ok_or_else(|| format!("MCP server not found: {server_name}"))?;
        let server_id = cfg.get("serverId").and_then(Value::as_str).unwrap_or("");
        let config_gen = cfg
            .get("configGeneration")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let auth_mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let running = self.running.lock().await;
        let active = running.get(server_name);
        Ok(json!({
            "serverName": server_name,
            "serverId": server_id,
            "configGeneration": config_gen,
            "running": active.is_some(),
            "protocolEra": active.map(|a| json!(a.era)).unwrap_or(Value::Null),
            "authMode": auth_mode,
            "authStatus": if self.load_server_token(server_id).is_some() { "authenticated" } else { "unauthenticated" },
            "storageMode": if self.master_key.is_some() { "safeStorage" } else { "memoryOnly" },
            "cachedToolCount": active.map(|a| a.tools.len()).unwrap_or(0),
            "cachedPromptCount": active.map(|a| a.prompts.len()).unwrap_or(0),
            "cachedResourceCount": active.map(|a| a.resources.len()).unwrap_or(0),
            "redacted": true,
        }))
    }

    /// Strict Zod-compliant `McpServerDiagnosticsSchema` lookup by `serverId` (strictly redacted!).
    async fn get_contract_diagnostics(&self, server_id: &str) -> Result<Value, String> {
        let (server_name, cfg) = self
            .find_server_by_id(server_id)?
            .ok_or_else(|| format!("MCP server not found for serverId: {server_id}"))?;
        let owner = if cfg
            .get("ownerPluginId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            "plugin"
        } else {
            "deepchat"
        };
        let transport = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let auth_mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let auth_state = self.compute_auth_state(server_id, &cfg);
        let running = self.running.lock().await;
        let active = running.get(&server_name);
        let rec = self
            .diagnostics
            .lock()
            .ok()
            .and_then(|g| g.get(&server_name).cloned())
            .unwrap_or_default();

        let connection_state = if active.is_some() {
            "running"
        } else {
            rec.connection_state.as_str()
        };
        let lifecycle_status = if active.is_some() {
            "connected"
        } else {
            rec.lifecycle_status.as_str()
        };
        let era = if let Some(st) = active {
            match st.era {
                NegotiatedProtocolEra::LegacySse => "legacy",
                _ => "modern",
            }
        } else {
            rec.era.as_str()
        };

        let mut probe = json!({ "outcome": rec.probe_outcome });
        if let Some(rc) = &rec.probe_reason_code {
            probe["reasonCode"] = json!(rc);
        }

        let mut diag = json!({
            "serverId": server_id,
            "serverName": server_name,
            "owner": owner,
            "transport": transport,
            "connectionState": connection_state,
            "lifecycleStatus": lifecycle_status,
            "era": era,
            "probe": probe,
            "extensions": [],
            "clientExtensions": [],
            "cacheState": if active.is_some() { "active" } else { "unknown" },
            "subscriptions": [],
            "auth": {
                "state": auth_state,
                "persistent": self.master_key.is_some(),
                "mode": auth_mode,
            },
            "updatedAt": rec.updated_at.max(0),
        });
        if let Some(err) = &rec.last_error {
            diag["lastError"] = json!(redact_sensitive_text(err));
        }
        if let Some(pv) = active
            .and_then(|a| a.protocol_version.as_ref())
            .or(rec.protocol_version.as_ref())
        {
            diag["protocolVersion"] = json!(pv);
        }
        if let Some((iname, iver)) = active
            .and_then(|a| a.server_impl.as_ref())
            .or(rec.server_impl.as_ref())
        {
            diag["serverImplementation"] = json!({ "name": iname, "version": iver });
        }
        Ok(diag)
    }

    /// Prepares an isolated MCP App view wired directly into `SandboxHttpServer` (ZERO Node hop!),
    /// bound strictly to the server's current `(serverId, configGeneration, bindingHash)`.
    pub fn prepare_app_view(
        &self,
        server_name: &str,
        html: &str,
        csp: Option<&str>,
    ) -> Result<McpAppBinding, String> {
        let configs = self.list_server_configs()?;
        let cfg = configs
            .get(server_name)
            .ok_or_else(|| format!("MCP server not found: {server_name}"))?;
        let server_id = cfg
            .get("serverId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let config_gen = cfg
            .get("configGeneration")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        let binding_hash = cfg
            .get("bindingHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let view_id = format!("mcpapp-{}", uuid::Uuid::new_v4());

        let (origin, url) = self.register_sandbox_html(&view_id, html, csp)?;

        let binding = McpAppBinding {
            view_id: view_id.clone(),
            server_name: server_name.into(),
            server_id,
            config_generation: config_gen,
            binding_hash,
            origin,
            url,
            polling_suspended: false,
        };
        if let Ok(mut g) = self.app_bindings.lock() {
            g.insert(view_id, binding.clone());
        }
        Ok(binding)
    }

    fn register_sandbox_html(
        &self,
        view_id: &str,
        html: &str,
        csp: Option<&str>,
    ) -> Result<(String, String), String> {
        if let Some(registrar) = self.sandbox_registrar.lock().ok().and_then(|g| g.clone()) {
            let reg_val = registrar(view_id, html, csp)?;
            let origin = reg_val
                .get("origin")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let url = reg_val
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return Ok((origin, url));
        }
        if let Some(ctx) = self.ctx.get() {
            if let Ok(reg_val) = ctx.host.register_sandbox_view(view_id, "html", html, csp) {
                let origin = reg_val
                    .get("origin")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let url = reg_val
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                return Ok((origin, url));
            }
        }
        Err("SandboxHttpServer registrar unavailable".to_string())
    }

    fn resolve_valid_sandbox_url(&self, view_id: &str, html: &str, csp: Option<&str>) -> String {
        if let Ok((_, url)) = self.register_sandbox_html(view_id, html, csp) {
            if is_valid_mcp_sandbox_url(&url) {
                return url;
            }
        }
        format!("mcp-app://{view_id}/index.html")
    }

    /// Verifies an MCP App tool call against its bound server identity, config generation,
    /// and binding hash — strictly blocking cross-server privilege escalation and stale bindings!
    pub async fn call_app_tool(
        &self,
        view_id: &str,
        target_server: &str,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, String> {
        let binding = self
            .app_bindings
            .lock()
            .ok()
            .and_then(|g| g.get(view_id).cloned())
            .ok_or_else(|| "MCP App view binding not found or invalidated".to_string())?;
        if binding.polling_suspended {
            return Err("MCP App channel suspended after user denial".into());
        }
        if binding.server_name != target_server {
            return Err(format!(
                "Cross-server MCP App tool call blocked: view bound to `{}`, attempted `{target_server}`",
                binding.server_name
            ));
        }
        let configs = self.list_server_configs()?;
        let cur = configs
            .get(target_server)
            .ok_or_else(|| "Bound MCP server no longer exists".to_string())?;
        if cur.get("serverId").and_then(Value::as_str) != Some(binding.server_id.as_str())
            || cur.get("configGeneration").and_then(Value::as_u64) != Some(binding.config_generation)
            || cur.get("bindingHash").and_then(Value::as_str) != Some(binding.binding_hash.as_str())
        {
            return Err("MCP App binding invalidated due to server reconfiguration".into());
        }
        self.call_tool(target_server, tool_name, args).await
    }

    pub fn suspend_app_view_polling(&self, view_id: &str) {
        if let Ok(mut g) = self.app_bindings.lock() {
            if let Some(b) = g.get_mut(view_id) {
                b.polling_suspended = true;
            }
        }
        if let Ok(mut g) = self.app_views.lock() {
            if let Some(v) = g.get_mut(view_id) {
                v.binding.polling_suspended = true;
            }
        }
    }

    pub fn save_server_token(&self, server_id: &str, token: &str) -> Result<(), String> {
        if self.master_key.is_none() {
            if let Ok(mut g) = self.memory_tokens.lock() {
                g.insert(server_id.to_string(), token.to_string());
            }
            return Ok(());
        }
        let enc = encrypt_secret(self.master_key.as_ref(), token);
        self.set_mcp_setting(&format!("oauth:{server_id}"), &json!(enc))
    }

    pub fn load_server_token(&self, server_id: &str) -> Option<String> {
        if server_id.is_empty() {
            return None;
        }
        if let Ok(g) = self.memory_tokens.lock() {
            if let Some(t) = g.get(server_id) {
                return Some(t.clone());
            }
        }
        let val: String = self
            .get_mcp_setting(&format!("oauth:{server_id}"))
            .and_then(|v| v.as_str().map(String::from))?;
        let plain = decrypt_secret(self.master_key.as_ref(), &val);
        if plain.is_empty() { None } else { Some(plain) }
    }

    fn compute_auth_state(&self, server_id: &str, cfg: &Value) -> &'static str {
        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        if server_type == "stdio" || server_type == "inmemory" {
            return "unsupported";
        }
        if let Ok(g) = self.auth_states.lock() {
            if let Some(s) = g.get(server_id) {
                match s.as_str() {
                    "authenticating" => return "authenticating",
                    "error" => return "error",
                    _ => {}
                }
            }
        }
        if self.load_server_token(server_id).is_some() {
            return "authenticated";
        }
        let mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .unwrap_or("none");
        if mode == "none" {
            "none"
        } else {
            "required"
        }
    }

    fn build_server_auth_status(
        &self,
        server_name: &str,
        server_id: &str,
        cfg: &Value,
        error: Option<String>,
    ) -> Value {
        let state = if error.is_some() {
            "error"
        } else {
            self.compute_auth_state(server_id, cfg)
        };
        let mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let storage = if self.master_key.is_some() {
            "safeStorage"
        } else if self.load_server_token(server_id).is_some() {
            "memory"
        } else {
            "none"
        };
        let mut status = json!({
            "serverName": server_name,
            "serverId": server_id,
            "state": state,
            "authenticated": state == "authenticated",
            "updatedAt": now_ms(),
            "storage": storage,
            "persistent": self.master_key.is_some(),
            "mode": mode,
        });
        if let Some(err) = error {
            status["error"] = json!(err);
        }
        status
    }

    fn build_public_server(&self, name: &str, cfg: &Value, is_running: bool) -> Value {
        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let enabled = cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let source = cfg.get("source").and_then(Value::as_str).unwrap_or("");
        let has_plugin = cfg
            .get("ownerPluginId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let managed_by = if has_plugin {
            "plugin"
        } else if server_type == "inmemory" || source == "builtin" {
            "deepchat"
        } else {
            "user"
        };
        let editable = managed_by == "user";
        let removable = managed_by == "user";
        let raw_desc = cfg
            .get("descriptions")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (description, truncated) = truncate_chars(raw_desc, 1024);

        let command_name = if server_type == "stdio" {
            cfg.get("command")
                .and_then(Value::as_str)
                .map(|c| {
                    std::path::Path::new(c)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(c)
                })
                .filter(|s| !s.is_empty())
                .map(|s| truncate_chars(s, 256).0)
        } else {
            None
        };

        let endpoint = if server_type == "http" || server_type == "sse" {
            cfg.get("baseUrl")
                .and_then(Value::as_str)
                .and_then(|u| url::Url::parse(u).ok())
                .map(|parsed| {
                    let origin = parsed.origin().ascii_serialization();
                    let path_present = !parsed.path().is_empty() && parsed.path() != "/";
                    json!({
                        "origin": origin,
                        "pathPresent": path_present
                    })
                })
        } else {
            None
        };

        let arg_count = cfg
            .get("args")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        let env_count = cfg
            .get("env")
            .and_then(Value::as_object)
            .map(|m| m.len())
            .unwrap_or(0);
        let header_count = cfg
            .get("customHeaders")
            .and_then(Value::as_object)
            .map(|m| m.len())
            .unwrap_or(0);
        let auth_mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .map(String::from);

        json!({
            "name": name,
            "type": server_type,
            "enabled": enabled,
            "running": is_running,
            "managedBy": managed_by,
            "editable": editable,
            "removable": removable,
            "description": description,
            "commandName": command_name,
            "endpoint": endpoint,
            "argumentCount": arg_count,
            "environmentEntryCount": env_count,
            "headerEntryCount": header_count,
            "authorizationMode": auth_mode,
            "metadataTruncated": truncated,
        })
    }

    fn build_tool_definition(&self, state: &RunningServerState, tool: &Value) -> Value {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        let schema = tool
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        let schema_type = schema
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("object");
        let properties = schema
            .get("properties")
            .cloned()
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}));
        let required = schema
            .get("required")
            .cloned()
            .filter(|v| v.is_array())
            .unwrap_or_else(|| json!([]));

        let mut params_obj = json!({
            "type": schema_type,
            "properties": properties,
        });
        if required.as_array().is_some_and(|a| !a.is_empty()) {
            params_obj["required"] = required;
        }

        let is_readonly = tool
            .pointer("/annotations/readOnlyHint")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let execution = if is_readonly {
            json!({ "effect": "read", "mode": "parallel" })
        } else {
            json!({ "effect": "write", "mode": "sequential" })
        };

        json!({
            "type": "function",
            "source": "mcp",
            "function": {
                "name": name,
                "description": description,
                "parameters": params_obj,
            },
            "server": {
                "name": state.name,
                "icons": state.icons,
                "description": state.descriptions,
                "id": state.identity.server_id,
                "configGeneration": state.identity.config_generation,
                "bindingHash": state.identity.binding_hash,
            },
            "raw": tool,
            "execution": execution,
        })
    }

    fn credential_key(server_id: &str, kind: &str) -> String {
        format!("cred:{server_id}:{kind}")
    }

    fn credential_meta_key(server_id: &str, kind: &str) -> String {
        format!("cred_meta:{server_id}:{kind}")
    }

    fn get_credential_status_for(&self, server_id: &str, kind: &str) -> Value {
        let key = Self::credential_key(server_id, kind);
        let in_mem = self
            .memory_credentials
            .lock()
            .ok()
            .is_some_and(|g| g.contains_key(&key));
        let in_db = self.get_mcp_setting(&key).is_some();
        let configured = in_mem || in_db;
        let meta = self.get_mcp_setting(&Self::credential_meta_key(server_id, kind));
        let mut status = json!({
            "serverId": server_id,
            "kind": kind,
            "configured": configured,
            "persistent": in_db && self.master_key.is_some(),
        });
        if let Some(m) = meta {
            if let Some(ts) = m.get("updatedAt").and_then(Value::as_i64) {
                status["updatedAt"] = json!(ts.max(0));
            }
            if let Some(fp) = m.get("fingerprint").and_then(Value::as_str) {
                status["fingerprint"] = json!(fp);
            }
        }
        status
    }

    fn list_enterprise_profiles_sync(&self) -> Vec<Value> {
        self.get_mcp_setting("enterpriseProfiles")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    }

    fn save_enterprise_profiles_sync(&self, profiles: &[Value]) -> Result<(), String> {
        self.set_mcp_setting("enterpriseProfiles", &json!(profiles))
    }

    fn get_enterprise_status_sync(&self, profile_id: &str) -> Value {
        let secret_configured = self
            .get_mcp_setting(&format!("ent_secret:{profile_id}"))
            .is_some()
            || self
                .memory_credentials
                .lock()
                .ok()
                .is_some_and(|g| g.contains_key(&format!("ent_secret:{profile_id}")));
        let stored_state = self
            .enterprise_auth_states
            .lock()
            .ok()
            .and_then(|g| g.get(profile_id).cloned())
            .or_else(|| self.get_mcp_setting(&format!("ent_auth:{profile_id}")));
        let state = stored_state
            .as_ref()
            .and_then(|s| s.get("state").and_then(Value::as_str))
            .unwrap_or("signed_out");
        let mut out = json!({
            "profileId": profile_id,
            "state": state,
            "authenticated": state == "authenticated",
            "persistent": self.master_key.is_some(),
            "clientSecretConfigured": secret_configured,
            "updatedAt": stored_state
                .as_ref()
                .and_then(|s| s.get("updatedAt").and_then(Value::as_i64))
                .unwrap_or_else(now_ms)
                .max(0),
        });
        if let Some(subj) = stored_state
            .as_ref()
            .and_then(|s| s.get("subjectLabel").and_then(Value::as_str))
        {
            out["subjectLabel"] = json!(subj);
        }
        if let Some(err) = stored_state
            .as_ref()
            .and_then(|s| s.get("error").and_then(Value::as_str))
        {
            out["error"] = json!(err);
        }
        out
    }

    fn extract_html_render_from_db(
        &self,
        conversation_id: &str,
        message_id: &str,
        block_id: &str,
    ) -> (String, Vec<Value>) {
        let mut found_html = String::new();
        let mut sections: Vec<Value> = Vec::new();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // Check deepchat_assistant_blocks first
            if let Ok(mut stmt) = conn.prepare(
                "SELECT tool_params, tool_response, extra_json, text_content FROM deepchat_assistant_blocks WHERE message_id = ?1 ORDER BY block_index ASC",
            ) {
                if let Ok(rows) = stmt.query_map(params![message_id], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                }) {
                    for row in rows.flatten() {
                        for candidate in [row.2, row.1, row.0].into_iter().flatten() {
                            if let Ok(v) = serde_json::from_str::<Value>(&candidate) {
                                if let Some(h) = v
                                    .get("html")
                                    .or_else(|| v.pointer("/htmlRender/html"))
                                    .or_else(|| v.pointer("/result/html"))
                                    .and_then(Value::as_str)
                                {
                                    if found_html.is_empty() {
                                        found_html = h.to_string();
                                    }
                                }
                                if let Some(arr) = v.get("sections").and_then(Value::as_array) {
                                    for (idx, sec) in arr.iter().enumerate() {
                                        if let Some(h) = sec.get("html").and_then(Value::as_str) {
                                            let sid = sec
                                                .get("id")
                                                .and_then(Value::as_str)
                                                .map(String::from)
                                                .unwrap_or_else(|| format!("section-{idx}"));
                                            sections.push(json!({ "id": sid, "html": h }));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Fallback: inspect deepchat_messages.content JSON blocks
            if found_html.is_empty() {
                let raw: Option<String> = conn
                    .query_row(
                        "SELECT content FROM deepchat_messages WHERE id = ?1 AND session_id = ?2",
                        params![message_id, conversation_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(content_str) = raw {
                    if let Ok(Value::Array(blocks)) = serde_json::from_str::<Value>(&content_str) {
                        for blk in blocks {
                            let matches_id = blk
                                .get("id")
                                .or_else(|| blk.pointer("/tool_call/id"))
                                .and_then(Value::as_str)
                                == Some(block_id);
                            let tc = blk.get("tool_call").unwrap_or(&blk);
                            if matches_id || found_html.is_empty() {
                                for field in ["params", "response", "html"] {
                                    if let Some(s) = tc.get(field).and_then(Value::as_str) {
                                        if field == "html" {
                                            found_html = s.to_string();
                                        } else if let Ok(parsed) = serde_json::from_str::<Value>(s)
                                        {
                                            if let Some(h) =
                                                parsed.get("html").and_then(Value::as_str)
                                            {
                                                found_html = h.to_string();
                                            }
                                            if let Some(arr) =
                                                parsed.get("sections").and_then(Value::as_array)
                                            {
                                                sections.clear();
                                                for (idx, sec) in arr.iter().enumerate() {
                                                    if let Some(sh) =
                                                        sec.get("html").and_then(Value::as_str)
                                                    {
                                                        let sid = sec
                                                            .get("id")
                                                            .and_then(Value::as_str)
                                                            .map(String::from)
                                                            .unwrap_or_else(|| {
                                                                format!("section-{idx}")
                                                            });
                                                        sections
                                                            .push(json!({ "id": sid, "html": sh }));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if matches_id && !found_html.is_empty() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        });

        if found_html.is_empty() {
            found_html = "<!doctype html><html><head><meta charset=\"utf-8\"><style data-dc-host-vars></style></head><body></body></html>".into();
        } else if !found_html.contains("<style data-dc-host-vars></style>") {
            if let Some(pos) = found_html.find("</head>") {
                found_html.insert_str(pos, "<style data-dc-host-vars></style>");
            } else {
                found_html = format!(
                    "<!doctype html><html><head><meta charset=\"utf-8\"><style data-dc-host-vars></style></head><body>{found_html}</body></html>"
                );
            }
        }
        (found_html, sections)
    }

    fn get_npm_registry_status_sync(&self) -> Value {
        let auto_detect = self
            .get_mcp_setting("autoDetectNpmRegistry")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let custom = self
            .get_mcp_setting("customNpmRegistry")
            .and_then(|v| v.as_str().map(String::from))
            .filter(|s| !s.is_empty());
        let cache = self.get_mcp_setting("npmRegistryCache");
        let cached_reg = cache
            .as_ref()
            .and_then(|c| c.get("registry").and_then(Value::as_str))
            .map(String::from);
        let last_checked = cache
            .as_ref()
            .and_then(|c| c.get("lastChecked").and_then(Value::as_i64));

        let (current, is_from_cache) = if let Some(ref c) = custom {
            (Some(c.clone()), false)
        } else if let Some(ref cr) = cached_reg {
            (Some(cr.clone()), true)
        } else {
            (Some(DEFAULT_NPM_REGISTRY.to_string()), false)
        };

        let mut status = json!({
            "currentRegistry": current,
            "isFromCache": is_from_cache,
            "autoDetectEnabled": auto_detect,
        });
        if let Some(ts) = last_checked {
            status["lastChecked"] = json!(ts);
        }
        if let Some(c) = custom {
            status["customRegistry"] = json!(c);
        }
        status
    }

    fn get_router_api_key_sync(&self) -> String {
        let raw = self
            .get_mcp_setting("mcpRouterApiKey")
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        if raw.is_empty() {
            return String::new();
        }
        decrypt_secret(self.master_key.as_ref(), &raw)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        if !route.starts_with("mcp.")
            && route != "config.getMcpServers"
            && route != "config.getAgentMcpSelections"
        {
            return None;
        }
        match route {
            // === Core Server Config & Lifecycle ===
            "mcp.getServers" | "config.getMcpServers" | "mcp.listServers" => Some(
                self.list_non_plugin_server_configs()
                    .map(|s| json!({ "servers": s })),
            ),
            "config.getAgentMcpSelections" => {
                let agent_id = input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat");
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let raw: Option<String> = conn
                        .query_row(
                            "SELECT config_json FROM agents WHERE id = ?1",
                            params![agent_id],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?
                        .flatten();
                    if let Some(cfg_str) = raw {
                        if let Ok(cfg) = serde_json::from_str::<Value>(&cfg_str) {
                            if let Some(arr) =
                                cfg.get("enabledMcpServerIds").and_then(Value::as_array)
                            {
                                let selections: Vec<String> = arr
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(String::from)
                                    .collect();
                                return Ok(json!({ "selections": selections }));
                            }
                        }
                    }
                    // Fallback: return currently enabled non-plugin server names
                    let mut stmt = conn
                        .prepare("SELECT name, config_json FROM mcp_servers")
                        .map_err(|e| e.to_string())?;
                    let mut selections = Vec::new();
                    for row in stmt
                        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                        .map_err(|e| e.to_string())?
                        .flatten()
                    {
                        if let Ok(val) = serde_json::from_str::<Value>(&row.1) {
                            if is_plugin_owned_mcp_config(&row.0, &val) {
                                continue;
                            }
                            if val.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                                selections.push(row.0);
                            }
                        }
                    }
                    Ok(json!({ "selections": selections }))
                });
                Some(res)
            }
            "mcp.getEnabled" => Some(Ok(json!({ "enabled": self.get_mcp_enabled_sync() }))),
            "mcp.setEnabled" => {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let res = self.set_mcp_enabled_sync(enabled).map(|_| {
                    self.emit_config_changed();
                    json!({ "enabled": enabled })
                });
                Some(res)
            }
            "mcp.getClients" => {
                let managed_names: HashSet<String> = self
                    .managed_plugin_servers
                    .lock()
                    .map(|g| g.keys().cloned().collect())
                    .unwrap_or_default();
                let running = self.running.lock().await;
                let clients: Vec<Value> = running
                    .values()
                    .filter(|s| {
                        !managed_names.contains(&s.name)
                            && !matches!(s.name.as_str(), "cua-driver" | "deepchat/computer-use")
                    })
                    .map(|s| {
                        let tools: Vec<Value> = s
                            .tools
                            .iter()
                            .map(|t| self.build_tool_definition(s, t))
                            .collect();
                        let prompts: Vec<Value> = s
                            .prompts
                            .iter()
                            .map(|p| format_prompt_entry(p, &s.name, &s.icons))
                            .collect();
                        let resources: Vec<Value> = s
                            .resources
                            .iter()
                            .map(|r| format_resource_entry(r, &s.name, &s.icons))
                            .collect();
                        json!({
                            "name": s.name,
                            "icon": s.icons,
                            "isRunning": true,
                            "tools": tools,
                            "prompts": prompts,
                            "resources": resources,
                        })
                    })
                    .collect();
                Some(Ok(json!({ "clients": clients })))
            }
            "mcp.addServer" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cfg = input
                    .get("config")
                    .cloned()
                    .unwrap_or_else(|| input.clone());
                if let Err(err) = self.guard_not_plugin_owned(name, Some(&cfg)) {
                    return Some(Err(err));
                }
                let exists = self
                    .list_server_configs()
                    .map(|m| m.contains_key(name))
                    .unwrap_or(false);
                if exists {
                    return Some(Ok(json!({ "result": { "status": "duplicate" } })));
                }
                let res = self.save_server_config(name, cfg).map(|_| {
                    self.emit_config_changed();
                    json!({ "result": { "status": "added" } })
                });
                Some(res)
            }
            "mcp.updateServer" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let patch = input
                    .get("config")
                    .or_else(|| input.get("updates"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if let Err(err) = self.guard_not_plugin_owned(name, Some(&patch)) {
                    return Some(Err(err));
                }
                let mut cur = self
                    .list_server_configs()
                    .ok()
                    .and_then(|mut m| m.remove(name))
                    .unwrap_or_else(|| json!({}));
                if let (Some(cm), Some(pm)) = (cur.as_object_mut(), patch.as_object()) {
                    for (k, v) in pm {
                        cm.insert(k.clone(), v.clone());
                    }
                }
                let res = self.save_server_config(name, cur).map(|_| {
                    self.emit_config_changed();
                    json!({ "updated": true })
                });
                Some(res)
            }
            "mcp.removeServer" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                let was_builtin = EXTERNAL_PRESET_NAMES.contains(&name)
                    || self
                        .list_server_configs()
                        .ok()
                        .and_then(|m| m.get(name).cloned())
                        .is_some_and(|c| {
                            c.get("type").and_then(Value::as_str) == Some("inmemory")
                                || c.get("source").and_then(Value::as_str) == Some("builtin")
                        });
                let _ = self.stop_server(name).await;
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute("DELETE FROM mcp_servers WHERE name = ?1", params![name])
                        .map_err(|e| e.to_string())?;
                    Ok(())
                });
                if let Err(e) = res {
                    return Some(Err(e));
                }
                if was_builtin {
                    let mut removed: Vec<String> = self
                        .get_mcp_setting("removedBuiltInServers")
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    if !removed.iter().any(|s| s == name) {
                        removed.push(name.to_string());
                        let _ = self.set_mcp_setting("removedBuiltInServers", &json!(removed));
                    }
                }
                self.emit_config_changed();
                Some(Ok(json!({ "removed": true })))
            }
            "mcp.setServerEnabled" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Ok(mut configs) = self.list_server_configs() {
                    if let Some(mut cfg) = configs.remove(name) {
                        cfg["enabled"] = json!(enabled);
                        let _ = self.save_server_config(name, cfg);
                    }
                }
                if enabled {
                    let _ = self.start_server(name).await;
                } else {
                    let _ = self.stop_server(name).await;
                }
                self.emit_config_changed();
                Some(Ok(json!({ "enabled": enabled })))
            }
            "mcp.isServerRunning" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let is_running = self.running.lock().await.contains_key(name);
                Some(Ok(json!({ "running": is_running })))
            }
            "mcp.startServer" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                Some(self.start_server(name).await.map(|_| json!({ "started": true })))
            }
            "mcp.stopServer" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                let _ = self.stop_server(name).await;
                Some(Ok(json!({ "stopped": true })))
            }

            // === Public Strict MCP Routes (7 routes + getPublic) ===
            "mcp.listPublic" => {
                let configs = match self.list_non_plugin_server_configs() {
                    Ok(c) => c,
                    Err(e) => return Some(Err(e)),
                };
                let running = self.running.lock().await;
                let mut pairs: Vec<(String, Value)> = configs.into_iter().collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                let truncated = pairs.len() > PUBLIC_MCP_LIST_MAX_ITEMS;
                let items: Vec<Value> = pairs
                    .into_iter()
                    .take(PUBLIC_MCP_LIST_MAX_ITEMS)
                    .map(|(name, cfg)| {
                        let is_running = running.contains_key(&name);
                        self.build_public_server(&name, &cfg, is_running)
                    })
                    .collect();
                Some(Ok(json!({ "servers": items, "truncated": truncated })))
            }
            "mcp.getPublic" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let configs = match self.list_non_plugin_server_configs() {
                    Ok(c) => c,
                    Err(e) => return Some(Err(e)),
                };
                let Some(cfg) = configs.get(name) else {
                    return Some(Err(format!("MCP server not found: {name}")));
                };
                let is_running = self.running.lock().await.contains_key(name);
                let server = self.build_public_server(name, cfg, is_running);
                Some(Ok(json!({ "server": server })))
            }
            "mcp.addPublic" => {
                let name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let raw_cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
                if let Err(err) = self.guard_not_plugin_owned(name, Some(&raw_cfg)) {
                    return Some(Err(err));
                }
                if self
                    .list_server_configs()
                    .map(|m| m.contains_key(name))
                    .unwrap_or(false)
                {
                    return Some(Err(format!("MCP server `{name}` already exists")));
                }
                let internal_cfg = map_public_config_to_internal(&raw_cfg);
                match self.save_server_config(name, internal_cfg) {
                    Ok(saved) => {
                        self.emit_config_changed();
                        let server = self.build_public_server(name, &saved, false);
                        Some(Ok(json!({ "server": server })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "mcp.updatePublic" => {
                let name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                if let Err(err) = self.guard_not_plugin_owned(name, Some(&updates)) {
                    return Some(Err(err));
                }
                let Some(mut cur) = self
                    .list_server_configs()
                    .ok()
                    .and_then(|mut m| m.remove(name))
                else {
                    return Some(Err(format!("MCP server not found: {name}")));
                };
                apply_public_updates_to_internal(&mut cur, &updates);
                match self.save_server_config(name, cur) {
                    Ok(saved) => {
                        self.emit_config_changed();
                        let is_running = self.running.lock().await.contains_key(name);
                        let server = self.build_public_server(name, &saved, is_running);
                        Some(Ok(json!({ "server": server })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "mcp.setPublicStatus" => {
                let name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let Some(mut cfg) = self
                    .list_server_configs()
                    .ok()
                    .and_then(|mut m| m.remove(name))
                else {
                    return Some(Err(format!("MCP server not found: {name}")));
                };
                cfg["enabled"] = json!(enabled);
                let saved = match self.save_server_config(name, cfg) {
                    Ok(s) => s,
                    Err(e) => return Some(Err(e)),
                };
                if enabled {
                    let _ = self.start_server(name).await;
                } else {
                    let _ = self.stop_server(name).await;
                }
                self.emit_config_changed();
                let is_running = self.running.lock().await.contains_key(name);
                let server = self.build_public_server(name, &saved, is_running);
                Some(Ok(json!({ "server": server })))
            }
            "mcp.startPublic" => {
                let name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                if let Err(e) = self.start_server(name).await {
                    return Some(Err(e));
                }
                let Some(cfg) = self
                    .list_server_configs()
                    .ok()
                    .and_then(|mut m| m.remove(name))
                else {
                    return Some(Err(format!("MCP server not found: {name}")));
                };
                let is_running = self.running.lock().await.contains_key(name);
                let server = self.build_public_server(name, &cfg, is_running);
                Some(Ok(json!({ "server": server })))
            }
            "mcp.stopPublic" => {
                let name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                let _ = self.stop_server(name).await;
                let Some(cfg) = self
                    .list_server_configs()
                    .ok()
                    .and_then(|mut m| m.remove(name))
                else {
                    return Some(Err(format!("MCP server not found: {name}")));
                };
                let server = self.build_public_server(name, &cfg, false);
                Some(Ok(json!({ "server": server })))
            }
            "mcp.removePublic" => {
                let name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Err(err) = self.guard_not_plugin_owned(name, None) {
                    return Some(Err(err));
                }
                let was_builtin = EXTERNAL_PRESET_NAMES.contains(&name)
                    || self
                        .list_server_configs()
                        .ok()
                        .and_then(|m| m.get(name).cloned())
                        .is_some_and(|c| {
                            c.get("type").and_then(Value::as_str) == Some("inmemory")
                                || c.get("source").and_then(Value::as_str) == Some("builtin")
                        });
                let _ = self.stop_server(name).await;
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM mcp_servers WHERE name = ?1", params![name])
                        .map_err(|e| e.to_string())?;
                    if changes == 0 {
                        return Err(format!("MCP server not found: {name}"));
                    }
                    Ok(())
                });
                if let Err(e) = res {
                    return Some(Err(e));
                }
                if was_builtin {
                    let mut removed: Vec<String> = self
                        .get_mcp_setting("removedBuiltInServers")
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    if !removed.iter().any(|s| s == name) {
                        removed.push(name.to_string());
                        let _ = self.set_mcp_setting("removedBuiltInServers", &json!(removed));
                    }
                }
                self.emit_config_changed();
                Some(Ok(json!({ "serverName": name, "removed": true })))
            }

            // === Tools, Prompts, Resources ===
            "mcp.listToolDefinitions" => {
                let filter_tools: Option<HashSet<String>> = input
                    .get("enabledMcpTools")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    });
                let filter_server = input.get("serverName").and_then(Value::as_str);
                let running = self.running.lock().await;
                let mut defs = Vec::new();
                for (sname, state) in running.iter() {
                    if filter_server.is_some_and(|f| f != sname) {
                        continue;
                    }
                    for t in &state.tools {
                        let tname = t.get("name").and_then(Value::as_str).unwrap_or("");
                        if let Some(ref allowed) = filter_tools {
                            if !allowed.contains(tname) && !allowed.contains(sname) {
                                continue;
                            }
                        }
                        defs.push(self.build_tool_definition(state, t));
                    }
                }
                Some(Ok(json!({ "tools": defs })))
            }
            "mcp.callTool" => {
                let (tool_call_id, server_name, tool_name, args) = if let Some(req) =
                    input.get("request")
                {
                    let id = req
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("mcp-call")
                        .to_string();
                    let tname = req
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let raw_args = req.pointer("/function/arguments");
                    let parsed_args = match raw_args {
                        Some(Value::String(s)) => {
                            serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                        }
                        Some(v) if v.is_object() => v.clone(),
                        _ => json!({}),
                    };
                    let sname = req
                        .pointer("/server/name")
                        .and_then(Value::as_str)
                        .map(String::from);
                    (id, sname, tname, parsed_args)
                } else {
                    let sname = input
                        .get("serverName")
                        .and_then(Value::as_str)
                        .map(String::from);
                    let tname = input
                        .get("toolName")
                        .or_else(|| input.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let parsed_args = input
                        .get("arguments")
                        .or_else(|| input.get("params"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    ("mcp-call".to_string(), sname, tname, parsed_args)
                };

                let call_res = self
                    .call_tool_for_chat(server_name.as_deref(), &tool_name, &args)
                    .await;
                match call_res {
                    Ok(raw) => {
                        let content_items = raw
                            .get("content")
                            .cloned()
                            .unwrap_or_else(|| json!([{ "type": "text", "text": raw.to_string() }]));
                        let content_str = flatten_mcp_content(&content_items);
                        let is_error = raw
                            .get("isError")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut raw_data = json!({
                            "toolCallId": tool_call_id,
                            "content": content_items,
                            "isError": is_error,
                        });
                        if let Some(sc) = raw.get("structuredContent") {
                            raw_data["structuredContent"] = sc.clone();
                        }
                        if let Some(meta) = raw.get("_meta") {
                            raw_data["_meta"] = meta.clone();
                        }
                        self.emit(
                            "mcp.toolCall.result",
                            json!({
                                "functionName": tool_name,
                                "content": raw_data["content"],
                                "version": self.next_version(),
                            }),
                        );
                        Some(Ok(json!({
                            "content": content_str,
                            "rawData": raw_data,
                        })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "mcp.listPrompts" => {
                let running = self.running.lock().await;
                let prompts: Vec<Value> = running
                    .values()
                    .flat_map(|s| {
                        s.prompts
                            .iter()
                            .map(|p| format_prompt_entry(p, &s.name, &s.icons))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                Some(Ok(json!({ "prompts": prompts })))
            }
            "mcp.getPrompt" => {
                let prompt = input.get("prompt").cloned().unwrap_or_else(|| json!({}));
                let prompt_name = prompt.get("name").and_then(Value::as_str).unwrap_or("");
                let server_name = prompt
                    .pointer("/client/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = input
                    .get("args")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let res = self
                    .server_rpc(
                        server_name,
                        "prompts/get",
                        json!({ "name": prompt_name, "arguments": args }),
                    )
                    .await
                    .map(|r| json!({ "result": r }));
                Some(res)
            }
            "mcp.listResources" => {
                let running = self.running.lock().await;
                let resources: Vec<Value> = running
                    .values()
                    .flat_map(|s| {
                        s.resources
                            .iter()
                            .map(|r| format_resource_entry(r, &s.name, &s.icons))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                Some(Ok(json!({ "resources": resources })))
            }
            "mcp.readResource" => {
                let resource = input.get("resource").cloned().unwrap_or_else(|| json!({}));
                let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("");
                let server_name = resource
                    .pointer("/client/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let res = self
                    .server_rpc(server_name, "resources/read", json!({ "uri": uri }))
                    .await
                    .map(|r| {
                        let first = r
                            .get("contents")
                            .and_then(Value::as_array)
                            .and_then(|a| a.first())
                            .cloned()
                            .unwrap_or_else(|| json!({ "uri": uri, "text": "" }));
                        json!({ "resource": first })
                    });
                Some(res)
            }

            // === Diagnostics ===
            "mcp.getServerDiagnostics" => {
                if let Some(sid) = input.get("serverId").and_then(Value::as_str) {
                    Some(
                        self.get_contract_diagnostics(sid)
                            .await
                            .map(|d| json!({ "diagnostics": d })),
                    )
                } else {
                    let name = input
                        .get("serverName")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    Some(
                        self.get_redacted_diagnostics(name)
                            .await
                            .map(|d| json!({ "diagnostics": d })),
                    )
                }
            }

            // === Server OAuth Auth (4 routes) ===
            "mcp.getServerAuthStatus" => {
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                match self.find_server_by_id(sid) {
                    Ok(Some((sname, cfg))) => {
                        let status = self.build_server_auth_status(&sname, sid, &cfg, None);
                        Some(Ok(json!({ "status": status })))
                    }
                    Ok(None) => Some(Err(format!("MCP server not found: {sid}"))),
                    Err(e) => Some(Err(e)),
                }
            }
            "mcp.startServerAuth" => {
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                let (sname, cfg) = match self.find_server_by_id(sid) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Some(Err(format!("MCP server not found: {sid}"))),
                    Err(e) => return Some(Err(e)),
                };
                if let Ok(mut g) = self.auth_states.lock() {
                    g.insert(sid.to_string(), "authenticating".into());
                }
                // Best-effort open authorization URL if issuer is configured
                if let Some(issuer) = cfg
                    .pointer("/authorization/authorizationServerIssuer")
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
                {
                    if let Some(ctx) = self.ctx.get() {
                        let _ = ctx.host.open_external(issuer);
                    }
                }
                let status = self.build_server_auth_status(&sname, sid, &cfg, None);
                self.emit(
                    "mcp.server.auth.changed",
                    json!({
                        "serverName": sname,
                        "status": status,
                        "version": self.next_version(),
                    }),
                );
                Some(Ok(json!({ "status": status })))
            }
            "mcp.completeServerAuthFromCallbackUrl" => {
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                let callback_url = input
                    .get("callbackUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (sname, cfg) = match self.find_server_by_id(sid) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Some(Err(format!("MCP server not found: {sid}"))),
                    Err(e) => return Some(Err(e)),
                };
                let parsed = url::Url::parse(callback_url)
                    .map_err(|e| format!("Invalid callback URL: {e}"));
                let parsed = match parsed {
                    Ok(u) => u,
                    Err(e) => return Some(Err(e)),
                };
                let params_map: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
                let mut err_opt: Option<String> = None;
                if let Some(err) = params_map.get("error") {
                    err_opt = Some(
                        params_map
                            .get("error_description")
                            .cloned()
                            .unwrap_or_else(|| err.clone()),
                    );
                    if let Ok(mut g) = self.auth_states.lock() {
                        g.insert(sid.to_string(), "error".into());
                    }
                } else if let Some(tok) = params_map
                    .get("access_token")
                    .or_else(|| params_map.get("code"))
                {
                    let _ = self.save_server_token(sid, tok);
                    if let Ok(mut g) = self.auth_states.lock() {
                        g.remove(sid);
                    }
                } else {
                    err_opt = Some("Callback URL missing authorization code".into());
                    if let Ok(mut g) = self.auth_states.lock() {
                        g.insert(sid.to_string(), "error".into());
                    }
                }
                let status = self.build_server_auth_status(&sname, sid, &cfg, err_opt);
                self.emit(
                    "mcp.server.auth.changed",
                    json!({
                        "serverName": sname,
                        "status": status,
                        "version": self.next_version(),
                    }),
                );
                Some(Ok(json!({ "status": status })))
            }
            "mcp.logoutServerAuth" => {
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                let (sname, cfg) = match self.find_server_by_id(sid) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Some(Err(format!("MCP server not found: {sid}"))),
                    Err(e) => return Some(Err(e)),
                };
                if let Ok(mut g) = self.memory_tokens.lock() {
                    g.remove(sid);
                }
                if let Ok(mut g) = self.auth_states.lock() {
                    g.remove(sid);
                }
                let _ = self.delete_mcp_setting(&format!("oauth:{sid}"));
                let status = self.build_server_auth_status(&sname, sid, &cfg, None);
                self.emit(
                    "mcp.server.auth.changed",
                    json!({
                        "serverName": sname,
                        "status": status,
                        "version": self.next_version(),
                    }),
                );
                Some(Ok(json!({ "status": status })))
            }

            // === MCP Machine Credentials (3 routes) ===
            "mcp.credentials.getStatus" => {
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                let creds: Vec<Value> = [
                    "client_secret",
                    "private_key",
                    "enterprise_resource_secret",
                ]
                .iter()
                .map(|kind| self.get_credential_status_for(sid, kind))
                .collect();
                Some(Ok(json!({ "credentials": creds })))
            }
            "mcp.credentials.set" => {
                let sid = input
                    .pointer("/binding/serverId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cred = input.get("credential").cloned().unwrap_or_else(|| json!({}));
                let kind = cred
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("client_secret");
                let raw_secret = cred
                    .get("secret")
                    .or_else(|| cred.get("privateKey"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if sid.is_empty() || raw_secret.is_empty() {
                    return Some(Err("Invalid MCP credential input".into()));
                }
                let fp: String = Sha256::digest(raw_secret.as_bytes())
                    .iter()
                    .take(16)
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let key = Self::credential_key(sid, kind);
                if self.master_key.is_some() {
                    let enc = encrypt_secret(self.master_key.as_ref(), raw_secret);
                    if let Err(e) = self.set_mcp_setting(&key, &json!(enc)) {
                        return Some(Err(e));
                    }
                } else if let Ok(mut g) = self.memory_credentials.lock() {
                    g.insert(key, raw_secret.to_string());
                }
                let _ = self.set_mcp_setting(
                    &Self::credential_meta_key(sid, kind),
                    &json!({ "updatedAt": now_ms(), "fingerprint": fp }),
                );
                let status = self.get_credential_status_for(sid, kind);
                Some(Ok(json!({ "status": status })))
            }
            "mcp.credentials.remove" => {
                let sid = input
                    .pointer("/binding/serverId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let kind = input
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("client_secret");
                let key = Self::credential_key(sid, kind);
                if let Ok(mut g) = self.memory_credentials.lock() {
                    g.remove(&key);
                }
                let _ = self.delete_mcp_setting(&key);
                let _ = self.delete_mcp_setting(&Self::credential_meta_key(sid, kind));
                let status = self.get_credential_status_for(sid, kind);
                Some(Ok(json!({ "status": status })))
            }

            // === Enterprise Identity Profiles (8 routes) ===
            "mcp.enterpriseProfiles.list" => {
                let profiles = self.list_enterprise_profiles_sync();
                Some(Ok(json!({ "profiles": profiles })))
            }
            "mcp.enterpriseProfiles.save" => {
                let profile = input.get("profile").cloned().unwrap_or_else(|| json!({}));
                let pid = profile.get("id").and_then(Value::as_str).unwrap_or("");
                if pid.is_empty() {
                    return Some(Err("Enterprise profile missing id".into()));
                }
                let mut profiles = self.list_enterprise_profiles_sync();
                profiles.retain(|p| p.get("id").and_then(Value::as_str) != Some(pid));
                profiles.push(profile.clone());
                Some(
                    self.save_enterprise_profiles_sync(&profiles)
                        .map(|_| json!({ "profile": profile })),
                )
            }
            "mcp.enterpriseProfiles.remove" => {
                let pid = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                let mut profiles = self.list_enterprise_profiles_sync();
                profiles.retain(|p| p.get("id").and_then(Value::as_str) != Some(pid));
                let _ = self.delete_mcp_setting(&format!("ent_secret:{pid}"));
                let _ = self.delete_mcp_setting(&format!("ent_auth:{pid}"));
                if let Ok(mut g) = self.enterprise_auth_states.lock() {
                    g.remove(pid);
                }
                Some(
                    self.save_enterprise_profiles_sync(&profiles)
                        .map(|_| json!({ "removed": true })),
                )
            }
            "mcp.enterpriseProfiles.setClientSecret" => {
                let pid = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                let secret = input.get("secret").and_then(Value::as_str).unwrap_or("");
                if self.master_key.is_some() {
                    let enc = encrypt_secret(self.master_key.as_ref(), secret);
                    let _ = self.set_mcp_setting(&format!("ent_secret:{pid}"), &json!(enc));
                } else if let Ok(mut g) = self.memory_credentials.lock() {
                    g.insert(format!("ent_secret:{pid}"), secret.to_string());
                }
                let status = self.get_enterprise_status_sync(pid);
                self.emit(
                    "mcp.enterprise.auth.changed",
                    json!({ "status": status, "version": self.next_version() }),
                );
                Some(Ok(json!({ "status": status })))
            }
            "mcp.enterpriseProfiles.getStatus" => {
                let pid = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({ "status": self.get_enterprise_status_sync(pid) })))
            }
            "mcp.enterpriseProfiles.startAuth" => {
                let pid = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                let next = json!({ "state": "authenticating", "updatedAt": now_ms() });
                if let Ok(mut g) = self.enterprise_auth_states.lock() {
                    g.insert(pid.to_string(), next.clone());
                }
                if let Some(prof) = self
                    .list_enterprise_profiles_sync()
                    .into_iter()
                    .find(|p| p.get("id").and_then(Value::as_str) == Some(pid))
                {
                    if let Some(issuer) = prof.get("issuer").and_then(Value::as_str) {
                        if let Some(ctx) = self.ctx.get() {
                            let _ = ctx.host.open_external(issuer);
                        }
                    }
                }
                let status = self.get_enterprise_status_sync(pid);
                self.emit(
                    "mcp.enterprise.auth.changed",
                    json!({ "status": status, "version": self.next_version() }),
                );
                Some(Ok(json!({ "status": status })))
            }
            "mcp.enterpriseProfiles.completeAuth" => {
                let pid = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                let cb = input
                    .get("callbackUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let parsed = match url::Url::parse(cb) {
                    Ok(u) => u,
                    Err(e) => return Some(Err(format!("Invalid callback URL: {e}"))),
                };
                let qmap: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
                let next = if let Some(err) = qmap.get("error") {
                    json!({ "state": "error", "error": err, "updatedAt": now_ms() })
                } else if qmap.contains_key("code") || qmap.contains_key("access_token") {
                    json!({
                        "state": "authenticated",
                        "subjectLabel": qmap.get("sub").cloned().unwrap_or_else(|| pid.to_string()),
                        "updatedAt": now_ms(),
                    })
                } else {
                    json!({ "state": "error", "error": "Missing authorization code", "updatedAt": now_ms() })
                };
                if let Ok(mut g) = self.enterprise_auth_states.lock() {
                    g.insert(pid.to_string(), next.clone());
                }
                let _ = self.set_mcp_setting(&format!("ent_auth:{pid}"), &next);
                let status = self.get_enterprise_status_sync(pid);
                self.emit(
                    "mcp.enterprise.auth.changed",
                    json!({ "status": status, "version": self.next_version() }),
                );
                Some(Ok(json!({ "status": status })))
            }
            "mcp.enterpriseProfiles.logout" => {
                let pid = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                let next = json!({ "state": "signed_out", "updatedAt": now_ms() });
                if let Ok(mut g) = self.enterprise_auth_states.lock() {
                    g.insert(pid.to_string(), next);
                }
                let _ = self.delete_mcp_setting(&format!("ent_auth:{pid}"));
                let status = self.get_enterprise_status_sync(pid);
                self.emit(
                    "mcp.enterprise.auth.changed",
                    json!({ "status": status, "version": self.next_version() }),
                );
                Some(Ok(json!({ "status": status })))
            }

            // === Sampling & Elicitation (4 contract routes) ===
            "mcp.submitSamplingDecision" => {
                let decision = input.get("decision").cloned().unwrap_or_else(|| json!({}));
                let req_id = decision
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(tx) = self
                    .pending_decisions
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(req_id))
                {
                    let _ = tx.send(decision.clone());
                }
                self.emit(
                    "mcp.sampling.decision",
                    json!({ "decision": decision, "version": self.next_version() }),
                );
                Some(Ok(json!({ "submitted": true })))
            }
            "mcp.cancelSamplingRequest" => {
                let req_id = input
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let reason = input.get("reason").and_then(Value::as_str);
                if let Ok(mut g) = self.pending_decisions.lock() {
                    g.remove(req_id);
                }
                let mut payload = json!({ "requestId": req_id, "version": self.next_version() });
                if let Some(r) = reason {
                    payload["reason"] = json!(r);
                }
                self.emit("mcp.sampling.cancelled", payload);
                Some(Ok(json!({ "cancelled": true })))
            }
            "mcp.submitElicitationDecision" => {
                let decision = input.get("decision").cloned().unwrap_or_else(|| json!({}));
                let req_id = decision
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(tx) = self
                    .pending_decisions
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(req_id))
                {
                    let _ = tx.send(decision.clone());
                }
                self.emit(
                    "mcp.elicitation.decision",
                    json!({ "decision": decision, "version": self.next_version() }),
                );
                Some(Ok(json!({ "submitted": true })))
            }
            "mcp.cancelElicitationRequest" => {
                let req_id = input
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let reason = input.get("reason").and_then(Value::as_str);
                if let Ok(mut g) = self.pending_decisions.lock() {
                    g.remove(req_id);
                }
                let mut payload = json!({ "requestId": req_id, "version": self.next_version() });
                if let Some(r) = reason {
                    payload["reason"] = json!(r);
                }
                self.emit("mcp.elicitation.cancelled", payload);
                Some(Ok(json!({ "cancelled": true })))
            }

            // === MCP Apps Sandbox & Host Views (all 16 routes) ===
            "mcp.apps.prepareView" => {
                let desc = input.get("descriptor").cloned().unwrap_or_else(|| json!({}));
                let server_name = desc
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let server_id = desc
                    .get("serverId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let tool_name = desc
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("mcp-app");
                let resource_uri = desc
                    .get("resourceUri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let expected_gen = desc
                    .get("configGeneration")
                    .and_then(Value::as_u64)
                    .unwrap_or(1);
                let expected_hash = desc
                    .get("bindingHash")
                    .and_then(Value::as_str)
                    .unwrap_or("");

                let configs = match self.list_server_configs() {
                    Ok(c) => c,
                    Err(e) => return Some(Err(e)),
                };
                let Some(cfg) = configs.get(server_name) else {
                    return Some(Err(format!("MCP server not found: {server_name}")));
                };
                if !server_id.is_empty()
                    && cfg.get("serverId").and_then(Value::as_str) != Some(server_id)
                {
                    return Some(Err("MCP App descriptor serverId mismatch".into()));
                }
                if !expected_hash.is_empty()
                    && cfg.get("bindingHash").and_then(Value::as_str) != Some(expected_hash)
                {
                    return Some(Err(
                        "MCP App binding invalidated due to server reconfiguration".into(),
                    ));
                }

                // Read ui:// resource from server if running
                let mut html = String::from(
                    "<!doctype html><html><head><meta charset=\"utf-8\"></head><body></body></html>",
                );
                if !resource_uri.is_empty() {
                    if let Ok(res) = self
                        .server_rpc(
                            server_name,
                            "resources/read",
                            json!({ "uri": resource_uri }),
                        )
                        .await
                    {
                        if let Some(text) = res
                            .get("contents")
                            .and_then(Value::as_array)
                            .and_then(|a| a.first())
                            .and_then(|c| c.get("text").and_then(Value::as_str))
                        {
                            html = text.to_string();
                        }
                    }
                }

                // Resolve tool metadata from running server or synthesize valid Tool object
                let tool_obj = {
                    let running = self.running.lock().await;
                    running
                        .get(server_name)
                        .and_then(|s| {
                            s.tools
                                .iter()
                                .find(|t| t.get("name").and_then(Value::as_str) == Some(tool_name))
                                .cloned()
                        })
                        .unwrap_or_else(|| {
                            json!({
                                "name": tool_name,
                                "inputSchema": { "type": "object", "properties": {} }
                            })
                        })
                };

                let instance_id = uuid::Uuid::new_v4().to_string();
                let sandbox_url = self.resolve_valid_sandbox_url(&instance_id, &html, None);
                let expires_at = now_ms() + 3_600_000;
                let binding = McpAppBinding {
                    view_id: instance_id.clone(),
                    server_name: server_name.to_string(),
                    server_id: cfg
                        .get("serverId")
                        .and_then(Value::as_str)
                        .unwrap_or(server_id)
                        .to_string(),
                    config_generation: cfg
                        .get("configGeneration")
                        .and_then(Value::as_u64)
                        .unwrap_or(expected_gen),
                    binding_hash: cfg
                        .get("bindingHash")
                        .and_then(Value::as_str)
                        .unwrap_or(expected_hash)
                        .to_string(),
                    origin: url::Url::parse(&sandbox_url)
                        .map(|u| u.origin().ascii_serialization())
                        .unwrap_or_default(),
                    url: sandbox_url.clone(),
                    polling_suspended: false,
                };
                if let Ok(mut g) = self.app_bindings.lock() {
                    g.insert(instance_id.clone(), binding.clone());
                }
                if let Ok(mut g) = self.app_views.lock() {
                    g.insert(
                        instance_id.clone(),
                        McpAppViewSession {
                            binding,
                            is_host_view: false,
                            expires_at,
                            approved_context_hash: None,
                        },
                    );
                }

                Some(Ok(json!({
                    "view": {
                        "instanceId": instance_id,
                        "sandboxUrl": sandbox_url,
                        "html": html,
                        "sandbox": "allow-scripts allow-same-origin",
                        "tool": tool_obj,
                        "expiresAt": expires_at,
                    }
                })))
            }
            "mcp.apps.prepareHostView" => {
                let kind = input
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("infographic");
                let instance_id = uuid::Uuid::new_v4().to_string();
                let html = format!(
                    "<!doctype html><html><head><meta charset=\"utf-8\"><style data-dc-host-vars></style></head><body data-host-view=\"{kind}\"><div id=\"root\"></div></body></html>"
                );
                let sandbox_url = self.resolve_valid_sandbox_url(&instance_id, &html, None);
                let expires_at = now_ms() + 3_600_000;
                if let Ok(mut g) = self.app_views.lock() {
                    g.insert(
                        instance_id.clone(),
                        McpAppViewSession {
                            binding: McpAppBinding {
                                view_id: instance_id.clone(),
                                server_name: String::new(),
                                server_id: String::new(),
                                config_generation: 1,
                                binding_hash: String::new(),
                                origin: String::new(),
                                url: sandbox_url.clone(),
                                polling_suspended: false,
                            },
                            is_host_view: true,
                            expires_at,
                            approved_context_hash: None,
                        },
                    );
                }
                Some(Ok(json!({
                    "view": {
                        "instanceId": instance_id,
                        "sandboxUrl": sandbox_url,
                        "html": html,
                        "sandbox": "allow-scripts allow-same-origin",
                        "expiresAt": expires_at,
                    }
                })))
            }
            "mcp.apps.prepareHtmlRender" => {
                let cid = input
                    .get("conversationId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mid = input
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let bid = input
                    .get("blockId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (html, _) = self.extract_html_render_from_db(cid, mid, bid);
                let instance_id = uuid::Uuid::new_v4().to_string();
                let sandbox_url = self.resolve_valid_sandbox_url(&instance_id, &html, None);
                let expires_at = now_ms() + 3_600_000;
                if let Ok(mut g) = self.app_views.lock() {
                    g.insert(
                        instance_id.clone(),
                        McpAppViewSession {
                            binding: McpAppBinding {
                                view_id: instance_id.clone(),
                                server_name: String::new(),
                                server_id: String::new(),
                                config_generation: 1,
                                binding_hash: String::new(),
                                origin: String::new(),
                                url: sandbox_url.clone(),
                                polling_suspended: false,
                            },
                            is_host_view: true,
                            expires_at,
                            approved_context_hash: None,
                        },
                    );
                }
                Some(Ok(json!({
                    "view": {
                        "instanceId": instance_id,
                        "sandboxUrl": sandbox_url,
                        "html": html,
                        "sandbox": "allow-scripts allow-same-origin",
                        "expiresAt": expires_at,
                    }
                })))
            }
            "mcp.apps.readHtmlRenderSections" => {
                let cid = input
                    .get("conversationId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mid = input
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let bid = input
                    .get("blockId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (_, sections) = self.extract_html_render_from_db(cid, mid, bid);
                Some(Ok(json!({ "sections": sections })))
            }
            "mcp.apps.releaseView" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Ok(mut g) = self.app_bindings.lock() {
                    g.remove(instance_id);
                }
                if let Ok(mut g) = self.app_views.lock() {
                    g.remove(instance_id);
                }
                if let Some(ctx) = self.ctx.get() {
                    let _ = ctx.host.unregister_sandbox_view(instance_id);
                }
                Some(Ok(json!({ "released": true })))
            }
            "mcp.apps.callTool" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let args = input
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let session = self
                    .app_views
                    .lock()
                    .ok()
                    .and_then(|g| g.get(instance_id).cloned());
                let Some(sess) = session else {
                    return Some(Err("MCP App view instance not found".into()));
                };
                if sess.is_host_view || sess.binding.server_name.is_empty() {
                    return Some(Err("Host views cannot invoke MCP server tools".into()));
                }
                if now_ms() > sess.expires_at {
                    return Some(Err("MCP App view instance expired".into()));
                }
                let res = self
                    .call_app_tool(instance_id, &sess.binding.server_name, name, args)
                    .await;
                match res {
                    Ok(raw) => {
                        let content = raw
                            .get("content")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_else(|| {
                                vec![json!({ "type": "text", "text": raw.to_string() })]
                            });
                        let is_error = raw
                            .get("isError")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut result_obj = json!({
                            "isError": is_error,
                            "content": content,
                        });
                        if let Some(sc) = raw.get("structuredContent") {
                            result_obj["structuredContent"] = sc.clone();
                        }
                        if let Some(meta) = raw.get("_meta") {
                            result_obj["_meta"] = meta.clone();
                        }
                        Some(Ok(json!({
                            "call": {
                                "result": result_obj,
                                "toolAccessSuspended": false,
                            }
                        })))
                    }
                    Err(e) => {
                        let suspended = e.contains("suspended");
                        Some(Ok(json!({
                            "call": {
                                "result": {
                                    "isError": true,
                                    "content": [{ "type": "text", "text": e }],
                                },
                                "toolAccessSuspended": suspended,
                            }
                        })))
                    }
                }
            }
            "mcp.apps.listTools" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sname = self
                    .app_views
                    .lock()
                    .ok()
                    .and_then(|g| g.get(instance_id).map(|v| v.binding.server_name.clone()))
                    .unwrap_or_default();
                let tools = self
                    .running
                    .lock()
                    .await
                    .get(&sname)
                    .map(|s| s.tools.clone())
                    .unwrap_or_default();
                Some(Ok(json!({ "tools": tools })))
            }
            "mcp.apps.listResources" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sname = self
                    .app_views
                    .lock()
                    .ok()
                    .and_then(|g| g.get(instance_id).map(|v| v.binding.server_name.clone()))
                    .unwrap_or_default();
                let resources: Vec<Value> = self
                    .running
                    .lock()
                    .await
                    .get(&sname)
                    .map(|s| {
                        s.resources
                            .iter()
                            .map(|r| {
                                let uri = r.get("uri").and_then(Value::as_str).unwrap_or("");
                                let name = r
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or(uri);
                                let mut obj = r.clone();
                                if let Some(m) = obj.as_object_mut() {
                                    m.entry("uri").or_insert_with(|| json!(uri));
                                    m.entry("name").or_insert_with(|| json!(name));
                                }
                                obj
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Ok(json!({ "resources": resources })))
            }
            "mcp.apps.listResourceTemplates" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sname = self
                    .app_views
                    .lock()
                    .ok()
                    .and_then(|g| g.get(instance_id).map(|v| v.binding.server_name.clone()))
                    .unwrap_or_default();
                let templates = self
                    .running
                    .lock()
                    .await
                    .get(&sname)
                    .map(|s| s.resource_templates.clone())
                    .unwrap_or_default();
                Some(Ok(json!({ "resourceTemplates": templates })))
            }
            "mcp.apps.listPrompts" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sname = self
                    .app_views
                    .lock()
                    .ok()
                    .and_then(|g| g.get(instance_id).map(|v| v.binding.server_name.clone()))
                    .unwrap_or_default();
                let prompts = self
                    .running
                    .lock()
                    .await
                    .get(&sname)
                    .map(|s| s.prompts.clone())
                    .unwrap_or_default();
                Some(Ok(json!({ "prompts": prompts })))
            }
            "mcp.apps.readResource" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let uri = input.get("uri").and_then(Value::as_str).unwrap_or("");
                let sname = self
                    .app_views
                    .lock()
                    .ok()
                    .and_then(|g| g.get(instance_id).map(|v| v.binding.server_name.clone()))
                    .unwrap_or_default();
                let res = self
                    .server_rpc(&sname, "resources/read", json!({ "uri": uri }))
                    .await
                    .map(|r| {
                        let contents = r
                            .get("contents")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        json!({ "contents": contents })
                    });
                Some(res)
            }
            "mcp.apps.openLink" => {
                let url_str = input.get("url").and_then(Value::as_str).unwrap_or("");
                let allowed = url_str.starts_with("https://")
                    || url_str.starts_with("http://")
                    || url_str.starts_with("mailto:");
                if !allowed {
                    return Some(Ok(json!({ "opened": false })));
                }
                let opened = if let Some(ctx) = self.ctx.get() {
                    ctx.host.open_external(url_str).is_ok()
                } else {
                    false
                };
                Some(Ok(json!({ "opened": opened })))
            }
            "mcp.apps.authorizeMessage" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let text = input.get("text").and_then(Value::as_str).unwrap_or("");
                let exists = self
                    .app_views
                    .lock()
                    .ok()
                    .is_some_and(|g| g.contains_key(instance_id));
                Some(Ok(json!({ "approved": exists && !text.trim().is_empty() })))
            }
            "mcp.apps.updateModelContext" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let payload_str = format!(
                    "{}|{}",
                    input.get("content").unwrap_or(&Value::Null),
                    input.get("structuredContent").unwrap_or(&Value::Null)
                );
                let hash: String = Sha256::digest(payload_str.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let updated = self
                    .app_views
                    .lock()
                    .ok()
                    .map(|mut g| {
                        if let Some(v) = g.get_mut(instance_id) {
                            v.approved_context_hash = Some(hash.clone());
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if updated {
                    Some(Ok(json!({ "approved": true, "approvedHash": hash })))
                } else {
                    Some(Ok(json!({ "approved": false })))
                }
            }
            "mcp.apps.retryToolAccess" => {
                let instance_id = input
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Ok(mut g) = self.app_bindings.lock() {
                    if let Some(b) = g.get_mut(instance_id) {
                        b.polling_suspended = false;
                    }
                }
                if let Ok(mut g) = self.app_views.lock() {
                    if let Some(v) = g.get_mut(instance_id) {
                        v.binding.polling_suspended = false;
                    }
                }
                Some(Ok(json!({ "retried": true })))
            }
            "mcp.apps.submitConsent" => {
                let req_id = input
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let approved = input
                    .get("approved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(tx) = self
                    .pending_decisions
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(req_id))
                {
                    let _ = tx.send(json!({ "approved": approved }));
                }
                Some(Ok(json!({ "submitted": true })))
            }

            // === NPM Registry (5 routes) ===
            "mcp.getNpmRegistryStatus" => Some(Ok(json!({
                "status": self.get_npm_registry_status_sync()
            }))),
            "mcp.refreshNpmRegistry" => {
                let custom = self
                    .get_mcp_setting("customNpmRegistry")
                    .and_then(|v| v.as_str().map(String::from))
                    .filter(|s| !s.is_empty());
                let chosen = if let Some(c) = custom {
                    c
                } else {
                    let client = self.http_client(4);
                    let mut fastest: Option<(u128, String)> = None;
                    for reg in CANDIDATE_NPM_REGISTRIES {
                        let started = std::time::Instant::now();
                        if let Ok(resp) = client.head(*reg).send().await {
                            if resp.status().is_success() || resp.status().as_u16() == 405 {
                                let elapsed = started.elapsed().as_millis();
                                if fastest.as_ref().is_none_or(|(best, _)| elapsed < *best) {
                                    fastest = Some((elapsed, (*reg).to_string()));
                                }
                            }
                        }
                    }
                    fastest
                        .map(|(_, r)| r)
                        .unwrap_or_else(|| DEFAULT_NPM_REGISTRY.to_string())
                };
                let _ = self.set_mcp_setting(
                    "npmRegistryCache",
                    &json!({ "registry": chosen, "lastChecked": now_ms() }),
                );
                Some(Ok(json!({ "registry": chosen })))
            }
            "mcp.setCustomNpmRegistry" => {
                let reg = input
                    .get("registry")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let res = if let Some(r) = reg {
                    self.set_mcp_setting("customNpmRegistry", &json!(r))
                } else {
                    self.delete_mcp_setting("customNpmRegistry")
                };
                Some(res.map(|_| json!({ "updated": true })))
            }
            "mcp.setAutoDetectNpmRegistry" => {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                Some(
                    self.set_mcp_setting("autoDetectNpmRegistry", &json!(enabled))
                        .map(|_| json!({ "enabled": enabled })),
                )
            }
            "mcp.clearNpmRegistryCache" => Some(
                self.delete_mcp_setting("npmRegistryCache")
                    .map(|_| json!({ "cleared": true })),
            ),

            // === MCP Router Market (6 routes) ===
            "mcp.router.listServers" => {
                let page = input.get("page").and_then(Value::as_u64).unwrap_or(1);
                let limit = input
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(20)
                    .min(100);
                let resp = self
                    .http_client(15)
                    .post(MCP_ROUTER_LIST_ENDPOINT)
                    .header("Content-Type", "application/json")
                    .header("HTTP-Referer", "deepchatai.cn")
                    .header("X-Title", "DeepChat")
                    .json(&json!({ "page": page, "limit": limit }))
                    .send()
                    .await;
                match resp {
                    Ok(r) if r.status().is_success() => {
                        let body: Value = r.json().await.unwrap_or_else(|_| json!({}));
                        let servers = body
                            .pointer("/data/servers")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        Some(Ok(json!({ "servers": servers })))
                    }
                    Ok(r) => Some(Err(format!(
                        "McpRouter list failed: HTTP {}",
                        r.status().as_u16()
                    ))),
                    Err(e) => Some(Err(format!("McpRouter list failed: {e}"))),
                }
            }
            "mcp.router.installServer" => {
                let server_key = input
                    .get("serverKey")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let api_key = self.get_router_api_key_sync();
                if api_key.is_empty() {
                    return Some(Err("McpRouter API key missing".into()));
                }
                let resp = self
                    .http_client(15)
                    .post(MCP_ROUTER_GET_ENDPOINT)
                    .header("Content-Type", "application/json")
                    .header("HTTP-Referer", "deepchatai.cn")
                    .header("X-Title", "DeepChat")
                    .bearer_auth(&api_key)
                    .json(&json!({ "server": server_key }))
                    .send()
                    .await;
                let detail = match resp {
                    Ok(r) if r.status().is_success() => {
                        let body: Value = r.json().await.unwrap_or_else(|_| json!({}));
                        match body.get("data").cloned() {
                            Some(d) if d.is_object() => d,
                            _ => {
                                return Some(Err(body
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Get server error")
                                    .to_string()));
                            }
                        }
                    }
                    Ok(r) => {
                        return Some(Err(format!(
                            "McpRouter get failed: HTTP {}",
                            r.status().as_u16()
                        )));
                    }
                    Err(e) => return Some(Err(format!("McpRouter get failed: {e}"))),
                };

                let cfg_name = detail
                    .get("config_name")
                    .or_else(|| detail.get("server_key"))
                    .or_else(|| detail.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(server_key);
                let server_url = detail
                    .get("server_url")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let desc = detail
                    .get("description")
                    .or_else(|| detail.get("title"))
                    .or_else(|| detail.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cfg = json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": desc,
                    "icons": "🧩",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": server_url,
                    "customHeaders": {
                        "Content-Type": "application/json",
                        "Authorization": format!("Bearer {api_key}"),
                        "HTTP-Referer": "deepchatai.cn",
                        "X-Title": "DeepChat"
                    },
                    "source": "mcprouter",
                    "sourceId": server_key,
                });
                let res = self.save_server_config(cfg_name, cfg).map(|_| {
                    self.emit_config_changed();
                    json!({ "installed": true })
                });
                Some(res)
            }
            "mcp.router.getApiKey" => Some(Ok(json!({ "key": self.get_router_api_key_sync() }))),
            "mcp.router.setApiKey" => {
                let key = input.get("key").and_then(Value::as_str).unwrap_or("");
                let stored = if key.is_empty() {
                    String::new()
                } else {
                    encrypt_secret(self.master_key.as_ref(), key)
                };
                Some(
                    self.set_mcp_setting("mcpRouterApiKey", &json!(stored))
                        .map(|_| json!({ "saved": true })),
                )
            }
            "mcp.router.isServerInstalled" => {
                let source = input.get("source").and_then(Value::as_str).unwrap_or("");
                let source_id = input.get("sourceId").and_then(Value::as_str).unwrap_or("");
                let installed = self
                    .list_server_configs()
                    .map(|m| {
                        m.values().any(|cfg| {
                            cfg.get("source").and_then(Value::as_str) == Some(source)
                                && cfg.get("sourceId").and_then(Value::as_str) == Some(source_id)
                        })
                    })
                    .unwrap_or(false);
                Some(Ok(json!({ "installed": installed })))
            }
            "mcp.router.listInstalledServerIds" => {
                let source = input.get("source").and_then(Value::as_str).unwrap_or("");
                let wanted: HashSet<String> = input
                    .get("sourceIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let found: Vec<String> = self
                    .list_server_configs()
                    .map(|m| {
                        m.values()
                            .filter(|cfg| cfg.get("source").and_then(Value::as_str) == Some(source))
                            .filter_map(|cfg| cfg.get("sourceId").and_then(Value::as_str))
                            .filter(|sid| wanted.contains(*sid))
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Ok(json!({ "installedSourceIds": found })))
            }
            _ => None,
        }
    }
}

async fn read_rpc_http_response(resp: reqwest::Response, expected_id: u64) -> Result<Value, String> {
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("text/event-stream") {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut buf = String::new();
        let mut fallback_result: Option<Value> = None;
        let mut stream = resp.bytes_stream();
        while let Ok(Some(Ok(chunk))) =
            tokio::time::timeout_at(deadline, stream.next()).await
        {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_string();
                buf.drain(..=pos);
                if let Some(data) = line.strip_prefix("data:") {
                    let trimmed = data.trim();
                    if trimmed.is_empty() || trimmed == "[DONE]" {
                        continue;
                    }
                    if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                        if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
                            if let Some(err) = msg.get("error") {
                                return Err(err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("MCP RPC error")
                                    .into());
                            }
                            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                        }
                        if msg.get("result").is_some() && fallback_result.is_none() {
                            fallback_result = msg.get("result").cloned();
                        }
                    }
                }
            }
        }
        return Ok(fallback_result.unwrap_or(Value::Null));
    }

    let body_text = resp
        .text()
        .await
        .map_err(|e| format!("failed reading MCP RPC response: {e}"))?;
    if body_text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let body: Value =
        serde_json::from_str(&body_text).map_err(|e| format!("invalid MCP RPC JSON: {e}"))?;
    if let Some(err) = body.get("error") {
        return Err(err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP RPC error")
            .into());
    }
    Ok(body.get("result").cloned().unwrap_or(Value::Null))
}

fn resolve_sse_endpoint(base_url: &str, target: &str) -> String {
    if target.starts_with("http://") || target.starts_with("https://") {
        return target.to_string();
    }
    if let Ok(base) = url::Url::parse(base_url) {
        if let Ok(joined) = base.join(target) {
            return joined.to_string();
        }
    }
    base_url.to_string()
}

fn extract_validated_tools(tools_res: &Value) -> Vec<Value> {
    let mut validated = Vec::new();
    if let Some(arr) = tools_res.get("tools").and_then(Value::as_array) {
        for t in arr {
            if let Some(schema) = t.get("inputSchema") {
                if McpService::validate_json_schema(schema).is_err() {
                    continue;
                }
            }
            validated.push(t.clone());
        }
    }
    validated
}

fn format_prompt_entry(p: &Value, server_name: &str, icon: &str) -> Value {
    let mut obj = p.clone();
    if let Some(m) = obj.as_object_mut() {
        m.insert(
            "client".into(),
            json!({ "name": server_name, "icon": icon }),
        );
    }
    obj
}

fn format_resource_entry(r: &Value, server_name: &str, icon: &str) -> Value {
    let mut obj = r.clone();
    if let Some(m) = obj.as_object_mut() {
        m.insert(
            "client".into(),
            json!({ "name": server_name, "icon": icon }),
        );
    }
    obj
}

fn flatten_mcp_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| match item.get("type").and_then(Value::as_str) {
                Some("text") => item.get("text").and_then(Value::as_str).map(String::from),
                Some("resource") => item
                    .pointer("/resource/text")
                    .and_then(Value::as_str)
                    .map(String::from),
                _ => Some(item.to_string()),
            })
            .collect();
        return parts.join("\n");
    }
    content.to_string()
}

fn normalize_server_config_in_place(cfg: &mut Value) {
    if !cfg.is_object() {
        *cfg = json!({});
    }
    let Some(m) = cfg.as_object_mut() else {
        return;
    };
    if !m.get("command").is_some_and(Value::is_string) {
        m.insert("command".into(), json!(""));
    }
    if !m.get("args").is_some_and(Value::is_array) {
        m.insert("args".into(), json!([]));
    }
    if !m.get("env").is_some_and(Value::is_object) {
        m.insert("env".into(), json!({}));
    }
    if !m.get("descriptions").is_some_and(Value::is_string) {
        let fallback = m
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        m.insert("descriptions".into(), json!(fallback));
    }
    if !m.get("icons").is_some_and(Value::is_string) {
        let fallback = m
            .get("icon")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        m.insert("icons".into(), json!(fallback));
    }
    if !m.get("enabled").is_some_and(Value::is_boolean) {
        m.insert("enabled".into(), json!(false));
    }
    let stype = m
        .get("type")
        .and_then(Value::as_str)
        .filter(|t| matches!(*t, "sse" | "stdio" | "inmemory" | "http"))
        .unwrap_or("stdio")
        .to_string();
    m.insert("type".into(), json!(stype));
}

fn map_public_config_to_internal(raw: &Value) -> Value {
    let stype = raw.get("type").and_then(Value::as_str).unwrap_or("stdio");
    let mut m = Map::new();
    m.insert("type".into(), json!(stype));
    m.insert("enabled".into(), json!(false));
    m.insert(
        "descriptions".into(),
        json!(raw.get("description").and_then(Value::as_str).unwrap_or("")),
    );
    m.insert(
        "icons".into(),
        json!(raw.get("icon").and_then(Value::as_str).unwrap_or("")),
    );
    m.insert(
        "command".into(),
        json!(raw.get("command").and_then(Value::as_str).unwrap_or("")),
    );
    m.insert(
        "args".into(),
        raw.get("args").cloned().unwrap_or_else(|| json!([])),
    );
    m.insert(
        "env".into(),
        raw.get("environment")
            .cloned()
            .unwrap_or_else(|| json!({})),
    );
    if let Some(ie) = raw.get("inheritEnv").and_then(Value::as_str) {
        m.insert("inheritEnv".into(), json!(ie));
    }
    if let Some(reg) = raw.get("customNpmRegistry").and_then(Value::as_str) {
        m.insert("customNpmRegistry".into(), json!(reg));
    }
    if let Some(bu) = raw.get("baseUrl").and_then(Value::as_str) {
        m.insert("baseUrl".into(), json!(bu));
    }
    if let Some(h) = raw.get("headers").filter(|v| v.is_object()) {
        m.insert("customHeaders".into(), h.clone());
    }
    if let Some(auth) = raw.get("authorization").filter(|v| v.is_object()) {
        m.insert("authorization".into(), auth.clone());
    }
    Value::Object(m)
}

fn apply_public_updates_to_internal(cur: &mut Value, updates: &Value) {
    let (Some(cm), Some(um)) = (cur.as_object_mut(), updates.as_object()) else {
        return;
    };
    for (k, v) in um {
        match k.as_str() {
            "description" => {
                cm.insert("descriptions".into(), v.clone());
            }
            "icon" => {
                cm.insert("icons".into(), v.clone());
            }
            "environment" => {
                cm.insert("env".into(), v.clone());
            }
            "headers" => {
                cm.insert("customHeaders".into(), v.clone());
            }
            "authorization" => {
                if v.is_null() {
                    cm.remove("authorization");
                } else {
                    cm.insert("authorization".into(), v.clone());
                }
            }
            "customNpmRegistry" => {
                if v.is_null() {
                    cm.remove("customNpmRegistry");
                } else {
                    cm.insert("customNpmRegistry".into(), v.clone());
                }
            }
            _ => {
                cm.insert(k.clone(), v.clone());
            }
        }
    }
}

fn is_valid_mcp_sandbox_url(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 512 {
        return false;
    }
    if raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    if parsed.scheme() == "mcp-app" {
        return parsed.host_str().is_some_and(|h| !h.is_empty())
            && !parsed.path().split('/').any(|s| s == "..");
    }
    if parsed.scheme() == "http" && parsed.host_str() == Some("127.0.0.1") {
        let Some(port) = parsed.port() else {
            return false;
        };
        if port == 0 || parsed.query().is_some() || parsed.fragment().is_some() {
            return false;
        }
        let segs: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() != 4 || segs[0] != "view" {
            return false;
        }
        let valid_seg = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        };
        let valid_hex = segs[2].len() >= 32
            && segs[2].len() <= 128
            && segs[2]
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        return valid_seg(segs[1]) && valid_hex && valid_seg(segs[3]);
    }
    false
}

fn truncate_chars(s: &str, max_chars: usize) -> (String, bool) {
    let mut count = 0usize;
    for (idx, _) in s.char_indices() {
        if count == max_chars {
            return (s[..idx].to_string(), true);
        }
        count += 1;
    }
    (s.to_string(), false)
}

fn redact_sensitive_text(raw: &str) -> String {
    let mut out = raw.to_string();
    if let Ok(re_url) = regex::Regex::new(r"https?://[^\s]+") {
        out = re_url.replace_all(&out, "[redacted-url]").into_owned();
    }
    if let Ok(re_tok) = regex::Regex::new(r"(?i)(bearer|token|secret|key)\s*[:=]?\s*[A-Za-z0-9._\-]{8,}") {
        out = re_tok.replace_all(&out, "$1 [redacted]").into_owned();
    }
    truncate_chars(&out, 2000).0
}

fn attach_identity_metadata(cfg: &mut Value, prev: Option<&Value>) -> bool {
    let existing_id = prev
        .and_then(|p| p.get("serverId").and_then(Value::as_str))
        .or_else(|| cfg.get("serverId").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let prev_gen = prev
        .and_then(|p| p.get("configGeneration").and_then(Value::as_u64))
        .unwrap_or(0);
    let prev_hash = prev
        .and_then(|p| p.get("bindingHash").and_then(Value::as_str))
        .unwrap_or("");
    let next_hash = McpService::compute_binding_hash(cfg);
    let changed = !prev_hash.is_empty() && prev_hash != next_hash;
    let next_gen = if prev_gen == 0 {
        1
    } else if changed {
        prev_gen + 1
    } else {
        prev_gen
    };

    if let Some(m) = cfg.as_object_mut() {
        m.insert("serverId".into(), json!(existing_id));
        m.insert("configGeneration".into(), json!(next_gen));
        m.insert("bindingHash".into(), json!(next_hash));
    }
    changed
}

fn validate_schema_walk(val: &Value, depth: usize, nodes: &mut usize) -> Result<(), String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err("JSON Schema exceeds maximum nesting depth (32)".into());
    }
    *nodes += 1;
    if *nodes > MAX_SCHEMA_NODES {
        return Err("JSON Schema exceeds maximum node count (2048)".into());
    }
    match val {
        Value::Object(map) => {
            if let Some(r) = map.get("$ref").and_then(Value::as_str) {
                let lower = r.trim().to_ascii_lowercase();
                if lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("file://")
                {
                    return Err(format!(
                        "External network $ref is forbidden in MCP tool schema: {r}"
                    ));
                }
            }
            for child in map.values() {
                validate_schema_walk(child, depth + 1, nodes)?;
            }
        }
        Value::Array(arr) => {
            for child in arr {
                validate_schema_walk(child, depth + 1, nodes)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::open_main_db_handle;

    fn build_test_mcp(dir: &std::path::Path) -> (Arc<StorageRuntime>, String, McpService) {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, Some(&[9u8; 32])).unwrap();
        let events: crate::CoreEventSink = Arc::new(|_, _| {});
        let ctx = Arc::new(CoreRuntimeContext::new(
            dir.to_path_buf(),
            dir.to_path_buf(),
            dir.to_path_buf(),
            "1.2.1-test".into(),
            Some([9u8; 32]),
            Arc::clone(&events),
            Arc::new(crate::runtime_ctx::StandaloneHostBridge),
        ));
        let oauth = Arc::new(crate::oauth::OAuthManager::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
        ));
        let providers = Arc::new(crate::providers::ProviderCatalogService::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
            oauth,
        ));
        let llm = Arc::new(crate::llm::NativeLlmEngine::new(providers));
        let knowledge = Arc::new(KnowledgeService::new(Arc::clone(&storage), Arc::clone(&llm)));
        let sessions = Arc::new(SessionService::new(
            Arc::clone(&storage),
            handle.clone(),
            events,
        ));
        let tools = Arc::new(ToolsAndToolchainsService::new(
            Arc::clone(&storage),
            handle.clone(),
            dir.to_path_buf(),
        ));
        let mcp = McpService::new(
            Arc::clone(&storage),
            handle.clone(),
            tools,
            knowledge,
            sessions,
            Some([9u8; 32]),
        );
        (storage, handle, mcp)
    }

    #[test]
    fn is_plugin_owned_mcp_config_detects_plugin_and_legacy_entries() {
        assert!(is_plugin_owned_mcp_config(
            "custom-name",
            &json!({ "ownerPluginId": "com.example.plugin", "type": "stdio" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "another-name",
            &json!({ "source": "plugin", "type": "http" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "cua-driver",
            &json!({ "type": "stdio", "command": "/path/cua-driver" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "deepchat/computer-use",
            &json!({ "type": "inmemory" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "feishu-tools",
            &json!({ "type": "stdio", "command": "node" })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "bochaSearch",
            &json!({ "type": "inmemory", "source": "builtin" })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "my-user-mcp",
            &json!({ "type": "stdio", "command": "npx" })
        ));
    }

    #[tokio::test]
    async fn plugin_owned_servers_are_isolated_from_listing_and_mutation_routes() {
        let tmp = tempfile::tempdir().unwrap();
        // Seed legacy mcp-settings.json with both a user server and legacy plugin servers
        std::fs::write(
            tmp.path().join("mcp-settings.json"),
            serde_json::to_string(&json!({
                "mcpServers": {
                    "cua-driver": { "type": "stdio", "command": "/old/cua-driver", "enabled": true },
                    "plugin-tagged": { "type": "http", "baseUrl": "https://p.example/mcp", "ownerPluginId": "com.deepchat.plugins.memcode" },
                    "user-fs": { "type": "stdio", "command": "npx", "args": ["-y", "fs"], "enabled": false }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let (storage, handle, mcp) = build_test_mcp(tmp.path());

        // Legacy migration must have skipped cua-driver and plugin-tagged, while importing user-fs
        let get_res = mcp
            .handle_route("mcp.getServers", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let servers_obj = get_res["servers"].as_object().unwrap();
        assert!(servers_obj.contains_key("user-fs"));
        assert!(!servers_obj.contains_key("cua-driver"));
        assert!(!servers_obj.contains_key("plugin-tagged"));

        // Even if a stale plugin row was inserted directly into SQLite AND a managed plugin server is registered,
        // generic MCP routes must exclude them and reject mutations!
        with_main_db(&storage, &handle, |conn| {
            conn.execute(
                "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at) VALUES (?1, ?2, 0, 1, 1)",
                params!["stale-plugin-db", json!({ "source": "plugin", "type": "stdio", "command": "node" }).to_string()],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

        mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
            plugin_id: "com.deepchat.plugins.freefall".into(),
            server_id: "freefall".into(),
            tool_prefix: Some("deepchat_mcp_freefall_".into()),
            config: json!({ "type": "stdio", "command": "/bin/true" }),
            catalog_tools: Vec::new(),
            tool_policies: HashMap::new(),
            start_mode: "onDemand".into(),
        });

        for list_route in ["mcp.getServers", "config.getMcpServers", "mcp.listServers"] {
            let res = mcp
                .handle_route(list_route, &json!({}))
                .await
                .unwrap()
                .unwrap();
            let obj = res["servers"].as_object().unwrap();
            assert!(!obj.contains_key("stale-plugin-db"), "{list_route} leaked stale-plugin-db");
            assert!(!obj.contains_key("freefall"), "{list_route} leaked freefall");
            assert!(obj.contains_key("user-fs"));
        }

        let pub_list = mcp
            .handle_route("mcp.listPublic", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let pub_names: Vec<&str> = pub_list["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["name"].as_str())
            .collect();
        assert!(!pub_names.contains(&"stale-plugin-db"));
        assert!(!pub_names.contains(&"freefall"));
        assert!(pub_names.contains(&"user-fs"));

        assert!(
            mcp.handle_route("mcp.getPublic", &json!({ "serverName": "freefall" }))
                .await
                .unwrap()
                .is_err()
        );
        assert!(
            mcp.handle_route("mcp.getPublic", &json!({ "serverName": "user-fs" }))
                .await
                .unwrap()
                .is_ok()
        );

        // Mutations against both managed plugin server and DB plugin-owned server must be rejected
        for target in ["freefall", "stale-plugin-db", "cua-driver"] {
            for (route, payload) in [
                ("mcp.updateServer", json!({ "serverName": target, "config": { "descriptions": "hack" } })),
                ("mcp.removeServer", json!({ "serverName": target })),
                ("mcp.setServerEnabled", json!({ "serverName": target, "enabled": true })),
                ("mcp.startServer", json!({ "serverName": target })),
                ("mcp.stopServer", json!({ "serverName": target })),
                ("mcp.updatePublic", json!({ "serverName": target, "updates": { "description": "hack" } })),
                ("mcp.setPublicStatus", json!({ "serverName": target, "enabled": true })),
                ("mcp.startPublic", json!({ "serverName": target })),
                ("mcp.stopPublic", json!({ "serverName": target })),
                ("mcp.removePublic", json!({ "serverName": target })),
            ] {
                let err = mcp
                    .handle_route(route, &payload)
                    .await
                    .unwrap()
                    .expect_err(&format!("{route} should reject plugin server `{target}`"));
                assert_eq!(err, PLUGIN_MCP_GUARD_ERR);
            }
        }
    }

    #[tokio::test]
    async fn external_presets_seed_respect_removed_and_upgrade_stock_makersmcp() {
        let tmp = tempfile::tempdir().unwrap();
        let (storage, handle, mcp) = build_test_mcp(tmp.path());
        let configs = mcp.list_server_configs().unwrap();

        for name in EXTERNAL_PRESET_NAMES {
            let cfg = configs.get(*name).unwrap_or_else(|| panic!("missing preset {name}"));
            assert_eq!(cfg["enabled"], false);
            assert_eq!(cfg["disable"], false);
            assert!(
                cfg.get("source").is_none(),
                "external preset {name} must not set source=builtin"
            );
        }
        assert_eq!(configs["feedmcp"]["baseUrl"], "https://api.feedmcp.com/mcp/login");
        assert_eq!(configs["makersmcp"]["args"], json!(["-y", "makersmcp@0.2.12"]));
        assert_eq!(configs["makersmcp"]["env"]["MAKERSMCP_OUT"], "~/makersmcp");
        assert_eq!(
            configs["claude-mem"]["args"],
            json!(["-y", "claude-mem@17.18.1", "mcp"])
        );
        assert_eq!(
            configs["magic-hour"]["customHeaders"]["Authorization"],
            "Bearer YOUR_MAGIC_HOUR_API_KEY"
        );
        assert_eq!(configs["taskade"]["baseUrl"], "https://www.taskade.com/mcp");
        assert_eq!(
            configs["questionpunk"]["baseUrl"],
            "https://app.questionpunk.com/api/v1"
        );
        assert_eq!(
            configs["roam-virtual-office"]["baseUrl"],
            "https://api.ro.am/mcp"
        );
        assert_eq!(configs["postey"]["baseUrl"], "https://mcp.postey.ai/mcp");
        assert_eq!(configs["loopling"]["baseUrl"], "https://loopling.ai/mcp");

        // Removing an external preset records it in removedBuiltInServers so re-seeding skips it
        mcp.handle_route("mcp.removeServer", &json!({ "serverName": "postey" }))
            .await
            .unwrap()
            .unwrap();
        mcp.seed_builtin_external_presets();
        assert!(!mcp.list_server_configs().unwrap().contains_key("postey"));

        // Superseded stock makersmcp pins (0.2.8 / 0.2.9 / 0.2.10) upgrade in-place to 0.2.12
        for old_pin in SUPERSEDED_MAKERSMCP_PINS {
            let mut old_cfg = mcp.list_server_configs().unwrap().remove("makersmcp").unwrap();
            old_cfg["args"] = json!(["-y", old_pin]);
            mcp.save_server_config("makersmcp", old_cfg).unwrap();
            mcp.update_stock_makersmcp_version();
            let upgraded = mcp.list_server_configs().unwrap().remove("makersmcp").unwrap();
            assert_eq!(upgraded["args"], json!(["-y", "makersmcp@0.2.12"]));
        }

        // Custom user pin is preserved untouched
        let mut custom_cfg = mcp.list_server_configs().unwrap().remove("makersmcp").unwrap();
        custom_cfg["args"] = json!(["-y", "makersmcp@9.9.9"]);
        mcp.save_server_config("makersmcp", custom_cfg).unwrap();
        mcp.update_stock_makersmcp_version();
        let kept = mcp.list_server_configs().unwrap().remove("makersmcp").unwrap();
        assert_eq!(kept["args"], json!(["-y", "makersmcp@9.9.9"]));
        drop((storage, handle));
    }

    #[tokio::test]
    async fn brave_local_search_formats_pois_falls_back_and_enforces_rate_limiter() {
        use axum::{Router, http::Uri, routing::get};

        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let hits_web = Arc::clone(&hits);
        let hits_pois = Arc::clone(&hits);
        let hits_desc = Arc::clone(&hits);

        let app = Router::new()
            .route(
                "/res/v1/web/search",
                get(move |uri: Uri| {
                    let hits_web = Arc::clone(&hits_web);
                    async move {
                        let params: HashMap<String, String> = url::form_urlencoded::parse(
                            uri.query().unwrap_or("").as_bytes(),
                        )
                        .into_owned()
                        .collect();
                        let q = params.get("q").cloned().unwrap_or_default();
                        let filter = params.get("result_filter").cloned().unwrap_or_default();
                        hits_web.lock().unwrap().push(format!("web:{q}:{filter}"));
                        if filter == "locations" && q == "coffee" {
                            axum::Json(json!({
                                "locations": { "results": [{ "id": "loc-1", "title": "Bean Cafe" }] }
                            }))
                        } else if filter == "locations" {
                            axum::Json(json!({ "locations": { "results": [] } }))
                        } else {
                            axum::Json(json!({
                                "web": {
                                    "results": [{
                                        "title": "Fallback Web Result",
                                        "description": "Web snippet",
                                        "url": "https://example.com/fallback"
                                    }]
                                }
                            }))
                        }
                    }
                }),
            )
            .route(
                "/res/v1/local/pois",
                get(move |uri: Uri| {
                    let hits_pois = Arc::clone(&hits_pois);
                    async move {
                        let ids: Vec<String> = url::form_urlencoded::parse(
                            uri.query().unwrap_or("").as_bytes(),
                        )
                        .into_owned()
                        .filter(|(k, _)| k == "ids")
                        .map(|(_, v)| v)
                        .collect();
                        hits_pois
                            .lock()
                            .unwrap()
                            .push(format!("pois:{}", ids.join(",")));
                        axum::Json(json!({
                            "results": [{
                                "id": "loc-1",
                                "title": "Bean Cafe",
                                "postal_address": { "displayAddress": "123 Main St" },
                                "contact": { "telephone": "+1-555-0100" },
                                "rating": { "ratingValue": 4.7, "reviewCount": 42 },
                                "price_range": "$$",
                                "opening_hours": {
                                    "days": [[
                                        { "abbr_name": "Mon", "opens": "08:00", "closes": "18:00" }
                                    ]]
                                }
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/res/v1/local/descriptions",
                get(move |uri: Uri| {
                    let hits_desc = Arc::clone(&hits_desc);
                    async move {
                        let ids: Vec<String> = url::form_urlencoded::parse(
                            uri.query().unwrap_or("").as_bytes(),
                        )
                        .into_owned()
                        .filter(|(k, _)| k == "ids")
                        .map(|(_, v)| v)
                        .collect();
                        hits_desc
                            .lock()
                            .unwrap()
                            .push(format!("desc:{}", ids.join(",")));
                        axum::Json(json!({
                            "results": [{ "id": "loc-1", "description": "Specialty espresso bar" }]
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        let base_url = format!("http://{addr}");
        let limiter = BraveRateLimiter::with_limits(Duration::from_millis(5), 10);

        // Local search happy path: 3 sequential requests + updated field formatting
        let (local_blocks, is_local) = mcp
            .brave_local_search_with_base(&base_url, "test-key", "coffee", 5, &limiter)
            .await
            .unwrap();
        assert!(is_local);
        assert_eq!(local_blocks.len(), 1);
        assert_eq!(local_blocks[0]["resource"]["uri"], "brave-local://loc-1");
        let parsed: Value =
            serde_json::from_str(local_blocks[0]["resource"]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["title"], "Bean Cafe");
        assert_eq!(parsed["address"], "123 Main St");
        assert_eq!(parsed["phone"], "+1-555-0100");
        assert_eq!(parsed["rating"], "4.7 (42 reviews)");
        assert_eq!(parsed["priceRange"], "$$");
        assert_eq!(parsed["hours"], "Mon 08:00-18:00");
        assert_eq!(parsed["description"], "Specialty espresso bar");
        assert_eq!(
            *hits.lock().unwrap(),
            vec!["web:coffee:locations", "pois:loc-1", "desc:loc-1"]
        );

        // Fallback to web search when no location IDs returned
        let (fallback_blocks, is_local_fb) = mcp
            .brave_local_search_with_base(&base_url, "test-key", "nowhere", 5, &limiter)
            .await
            .unwrap();
        assert!(!is_local_fb);
        assert_eq!(
            fallback_blocks[0]["resource"]["uri"],
            "https://example.com/fallback"
        );

        // Monthly cap enforcement
        let capped = BraveRateLimiter::with_limits(Duration::from_millis(1), 2);
        capped.wait_turn().await.unwrap();
        capped.wait_turn().await.unwrap();
        assert!(capped.wait_turn().await.is_err());

        // braveSearch in-memory server advertises both brave_web_search and brave_local_search
        mcp.start_server("braveSearch").await.unwrap();
        let running = mcp.running.lock().await;
        let tool_names: Vec<&str> = running["braveSearch"]
            .tools
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(tool_names.contains(&"brave_web_search"));
        assert!(tool_names.contains(&"brave_local_search"));

        server_task.abort();
    }

    #[tokio::test]
    async fn remote_mcp_tools_list_paginates_next_cursor_with_cycle_guard() {
        use axum::{Router, routing::post};

        let cursors_seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let cursors_ref = Arc::clone(&cursors_seen);
        let app = Router::new().route(
            "/mcp",
            post(move |axum::Json(req): axum::Json<Value>| {
                let cursors_ref = Arc::clone(&cursors_ref);
                async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => json!({
                            "protocolVersion": "2025-03-26",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "paginated-test", "version": "1.0.0" }
                        }),
                        "tools/list" => {
                            let cursor = req
                                .pointer("/params/cursor")
                                .and_then(Value::as_str)
                                .map(String::from);
                            cursors_ref.lock().unwrap().push(cursor.clone());
                            match cursor.as_deref() {
                                None => json!({
                                    "tools": [{ "name": "tool_page_1", "inputSchema": { "type": "object" } }],
                                    "nextCursor": "cursor-2"
                                }),
                                Some("cursor-2") => json!({
                                    "tools": [{ "name": "tool_page_2", "inputSchema": { "type": "object" } }],
                                    "nextCursor": "cursor-2" // deliberate cycle!
                                }),
                                _ => json!({ "tools": [] }),
                            }
                        }
                        _ => json!({}),
                    };
                    axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        mcp.save_server_config(
            "paginated-remote",
            json!({
                "type": "http",
                "baseUrl": format!("http://{addr}/mcp"),
                "enabled": true,
            }),
        )
        .unwrap();

        mcp.start_server("paginated-remote").await.unwrap();
        let running = mcp.running.lock().await;
        let names: Vec<&str> = running["paginated-remote"]
            .tools
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["tool_page_1", "tool_page_2"]);
        assert_eq!(
            *cursors_seen.lock().unwrap(),
            vec![None, Some("cursor-2".to_string())]
        );

        server_task.abort();
    }
}
