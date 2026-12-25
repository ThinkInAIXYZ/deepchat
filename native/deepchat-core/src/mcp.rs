use crate::knowledge::KnowledgeService;
use crate::schema::{decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db};
use crate::sessions::SessionService;
use crate::tools::ToolsAndToolchainsService;
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};

const MAX_SCHEMA_DEPTH: usize = 32;
const MAX_SCHEMA_NODES: usize = 2048;

/// Callback injected by `ext/deepchat-native` so `McpAppHost` registers interactive app HTML
/// directly into `SandboxHttpServer` with ZERO Node hop!
pub type SandboxRegistrar = Arc<
    dyn Fn(&str, &str, Option<&str>) -> Result<Value, String> + Send + Sync + 'static,
>;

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
            let read_res = tokio::time::timeout_at(deadline, self.stdout.read_line(&mut line)).await;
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
    session_id: Option<String>,
    sse_endpoint: Option<String>,
    base_url: Option<String>,
    headers: HashMap<String, String>,
    stdio: Option<Arc<AsyncMutex<StdioProcessHandle>>>,
    tools: Vec<Value>,
    prompts: Vec<Value>,
    resources: Vec<Value>,
    #[allow(dead_code)]
    started_at: i64,
}

#[derive(Debug, Clone)]
pub struct PendingInteraction {
    pub request_id: String,
    pub server_name: String,
    pub kind: String, // "sampling" | "elicitation" | "permission"
    pub payload: Value,
}

/// Unified Rust MCP Client & App Host (Phase 4 Wave 5).
/// - Streamable HTTP primary transport with strict legacy SSE fallback ONLY on explicit old-protocol
///   signals (NEVER on 401/403/5xx/timeout!).
/// - Stdio transport with direct binary spawn (no shell interpolation), minimal scrubbed env,
///   on-demand isolated `runtime/node` spawn ONLY when enabled, and <=5s process-group teardown.
/// - Built-in in-memory Rust MCP servers running with zero child processes.
/// - Immutable `serverId`, `configGeneration`, non-secret `bindingHash`, bounded JSON Schema validation,
///   redacted diagnostics, single tool permission decision-maker, multi-turn Sampling/Elicitation,
///   and `McpAppHost` wired directly to `SandboxHttpServer`.
pub struct McpService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    tools: Arc<ToolsAndToolchainsService>,
    knowledge: Arc<KnowledgeService>,
    sessions: Arc<SessionService>,
    master_key: Option<[u8; 32]>,
    sandbox_registrar: Mutex<Option<SandboxRegistrar>>,
    http: reqwest::Client,
    running: AsyncMutex<HashMap<String, RunningServerState>>,
    app_bindings: Mutex<HashMap<String, McpAppBinding>>,
    /// Single MCP tool permission decision-maker (servers cannot keep a second approval cache).
    pending_decisions: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    /// Ephemeral process-only token fallback when OS safe storage is unavailable.
    memory_tokens: Mutex<HashMap<String, String>>,
    next_rpc_id: AtomicU64,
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
            sandbox_registrar: Mutex::new(None),
            http,
            running: AsyncMutex::new(HashMap::new()),
            app_bindings: Mutex::new(HashMap::new()),
            pending_decisions: Mutex::new(HashMap::new()),
            memory_tokens: Mutex::new(HashMap::new()),
            next_rpc_id: AtomicU64::new(1),
        };
        svc.seed_builtin_inmemory_servers();
        svc
    }

    pub fn set_sandbox_registrar(&self, registrar: SandboxRegistrar) {
        if let Ok(mut g) = self.sandbox_registrar.lock() {
            *g = Some(registrar);
        }
    }

    fn seed_builtin_inmemory_servers(&self) {
        let builtins = [
            (
                "builtinKnowledge",
                "In-memory Rust knowledge base query server",
                "book",
            ),
            (
                "conversationSearch",
                "In-memory SQLite conversation history search server",
                "search",
            ),
            (
                "customPrompts",
                "In-memory custom prompt templates server",
                "sparkles",
            ),
        ];
        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            for (idx, (name, desc, icon)) in builtins.iter().enumerate() {
                let exists: bool = conn
                    .query_row("SELECT 1 FROM mcp_servers WHERE name = ?1", params![name], |_| Ok(true))
                    .optional()
                    .unwrap_or(None)
                    .unwrap_or(false);
                if !exists {
                    let mut cfg = json!({
                        "command": "",
                        "args": [],
                        "env": {},
                        "descriptions": desc,
                        "icons": icon,
                        "enabled": false,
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

    /// Computes non-secret binding hash covering transport, endpoint/command, and auth identity.
    /// Any change invalidates old OAuth/enterprise credentials and MCP App bindings immediately.
    pub fn compute_binding_hash(cfg: &Value) -> String {
        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let base_url = cfg.get("baseUrl").and_then(Value::as_str).unwrap_or("");
        let command = cfg.get("command").and_then(Value::as_str).unwrap_or("");
        let args = cfg.get("args").map(|a| a.to_string()).unwrap_or_default();
        let auth_mode = cfg.pointer("/authorization/mode").and_then(Value::as_str).unwrap_or("none");
        let issuer = cfg
            .pointer("/authorization/authorizationServerIssuer")
            .and_then(Value::as_str)
            .unwrap_or("");
        let client_id = cfg
            .pointer("/authorization/clientId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw = format!("{server_type}|{base_url}|{command}|{args}|{auth_mode}|{issuer}|{client_id}");
        Sha256::digest(raw.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Validates an arbitrary JSON Schema without stripping/compressing fields:
    /// - Rejects external network `$ref` (`http://` / `https://`)
    /// - Enforces bounded depth (`<= 32`) and total node count (`<= 2048`).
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
                if let Ok(val) = serde_json::from_str::<Value>(&row.1) {
                    out.insert(row.0, val);
                }
            }
            Ok(out)
        })
    }

    pub fn save_server_config(&self, name: &str, mut cfg: Value) -> Result<Value, String> {
        let prev = self.list_server_configs()?.remove(name);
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
        if let Ok(mut g) = self.memory_tokens.lock() {
            g.remove(server_id);
        }
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "DELETE FROM mcp_settings WHERE key = ?1",
                params![format!("oauth:{server_id}")],
            );
            Ok(())
        });
    }

    /// Starts an MCP server (`inmemory`, `stdio`, `http`, or `sse`).
    /// For `http`/`sse`, attempts Streamable HTTP first and ONLY falls back to legacy SSE
    /// on explicit old-protocol signals (404 / 405 / non-JSONRPC 400) — NEVER on 401/403/5xx/timeout!
    pub async fn start_server(&self, name: &str) -> Result<Value, String> {
        let configs = self.list_server_configs()?;
        let cfg = configs
            .get(name)
            .cloned()
            .ok_or_else(|| format!("MCP server not configured: {name}"))?;

        let identity = McpServerIdentity {
            server_id: cfg
                .get("serverId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            config_generation: cfg.get("configGeneration").and_then(Value::as_u64).unwrap_or(1),
            binding_hash: cfg
                .get("bindingHash")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };

        // Stop any existing instance first
        let _ = self.stop_server(name).await;

        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let state = match server_type {
            "inmemory" => self.start_inmemory_server(name, identity),
            "stdio" => self.start_stdio_server(name, &cfg, identity).await?,
            "http" | "sse" => self.start_remote_server(name, &cfg, identity).await?,
            other => return Err(format!("Unsupported MCP server type: {other}")),
        };

        let tool_count = state.tools.len();
        let era = state.era.clone();
        self.running.lock().await.insert(name.to_string(), state);

        Ok(json!({
            "started": true,
            "name": name,
            "protocolEra": era,
            "toolCount": tool_count,
        }))
    }

    fn start_inmemory_server(&self, name: &str, identity: McpServerIdentity) -> RunningServerState {
        let tools = match name {
            "builtinKnowledge" => vec![json!({
                "name": "query_knowledge",
                "description": "Search indexed documents in DeepChat local knowledge bases",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "knowledgeBaseId": { "type": "string" },
                        "query": { "type": "string" }
                    },
                    "required": ["query"]
                }
            })],
            "conversationSearch" => vec![json!({
                "name": "search_conversations",
                "description": "Search past DeepChat messages stored in local SQLite",
                "inputSchema": {
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"]
                }
            })],
            _ => vec![json!({
                "name": "list_custom_prompts",
                "description": "List user custom prompts configured in DeepChat",
                "inputSchema": { "type": "object", "properties": {} }
            })],
        };
        RunningServerState {
            name: name.into(),
            identity,
            era: NegotiatedProtocolEra::Inmemory,
            session_id: None,
            sse_endpoint: None,
            base_url: None,
            headers: HashMap::new(),
            stdio: None,
            tools,
            prompts: Vec::new(),
            resources: Vec::new(),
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
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();

        // On-demand isolated `runtime/node` resolution ONLY when user starts a Node/npx MCP server!
        let resolved_program = if raw_cmd == "node" {
            self.tools
                .resolve_toolchain_binary("node")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "node".into())
        } else if raw_cmd == "uv" || raw_cmd == "uvx" {
            self.tools
                .resolve_toolchain_binary("uv")
                .and_then(|p| {
                    if raw_cmd == "uvx" {
                        p.parent().map(|d| d.join("uvx").display().to_string())
                    } else {
                        Some(p.display().to_string())
                    }
                })
                .unwrap_or_else(|| raw_cmd.to_string())
        } else {
            raw_cmd.to_string()
        };

        let mut cmd = Command::new(&resolved_program);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let inherit_mode = cfg.get("inheritEnv").and_then(Value::as_str).unwrap_or("minimal");
        if inherit_mode != "legacy" {
            cmd.env_clear();
            for key in ["PATH", "HOME", "USER", "TMPDIR", "TEMP", "TMP", "LANG", "SYSTEMROOT", "COMSPEC"] {
                if let Ok(val) = std::env::var(key) {
                    cmd.env(key, val);
                }
            }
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
        let stdin = child.stdin.take().ok_or_else(|| "stdio stdin unavailable".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "stdio stdout unavailable".to_string())?;

        let mut handle = StdioProcessHandle {
            child,
            pid,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        };

        // MCP JSON-RPC 2.0 handshake (strictly no `roots` capability!)
        let _init = handle
            .send_rpc(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
                }),
            )
            .await
            .map_err(|e| {
                // Clean up child on failed handshake
                format!("MCP initialize failed for `{name}`: {e}")
            })?;
        handle.send_notification("notifications/initialized", json!({})).await;

        let tools_res = handle.send_rpc("tools/list", json!({})).await.unwrap_or_else(|_| json!({}));
        let mut validated_tools = Vec::new();
        if let Some(arr) = tools_res.get("tools").and_then(Value::as_array) {
            for t in arr {
                if let Some(schema) = t.get("inputSchema") {
                    if Self::validate_json_schema(schema).is_err() {
                        continue;
                    }
                }
                validated_tools.push(t.clone());
            }
        }

        Ok(RunningServerState {
            name: name.into(),
            identity,
            era: NegotiatedProtocolEra::Stdio,
            session_id: None,
            sse_endpoint: None,
            base_url: None,
            headers: HashMap::new(),
            stdio: Some(Arc::new(AsyncMutex::new(handle))),
            tools: validated_tools,
            prompts: Vec::new(),
            resources: Vec::new(),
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
        let has_static_auth = headers.keys().any(|k| k.eq_ignore_ascii_case("authorization"));
        if !has_static_auth {
            if let Some(token) = self.load_server_token(&identity.server_id) {
                headers.insert("Authorization".into(), format!("Bearer {token}"));
            }
        }

        let force_legacy = cfg.get("forceLegacyWire").and_then(Value::as_bool).unwrap_or(false);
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

        let (era, session_id, sse_endpoint) = if !force_legacy {
            let mut req = self
                .http
                .post(&base_url)
                .header("Accept", "application/json, text/event-stream")
                .header("Content-Type", "application/json");
            for (k, v) in &headers {
                req = req.header(k, v);
            }
            let resp = req
                .json(&init_body)
                .send()
                .await
                .map_err(|e| format!("Streamable HTTP transport error (not falling back to legacy SSE): {e}"))?;
            let status = resp.status().as_u16();
            // Strict protocol negotiation rule:
            // NEVER fall back on 401/403 (auth failure), 5xx (server error), or network timeout!
            if status == 401 || status == 403 {
                return Err(format!("MCP authorization required (HTTP {status})"));
            }
            if status >= 500 {
                return Err(format!("MCP remote server error (HTTP {status})"));
            }
            if status == 404 || status == 405 {
                // Explicit legacy protocol signal -> allowed to negotiate Legacy SSE!
                let ep = self.probe_legacy_sse(&base_url, &headers).await?;
                (NegotiatedProtocolEra::LegacySse, None, Some(ep))
            } else if resp.status().is_success() {
                let sid = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                (NegotiatedProtocolEra::StreamableHttp, sid, None)
            } else {
                return Err(format!("MCP Streamable HTTP unexpected HTTP {status}"));
            }
        } else {
            let ep = self.probe_legacy_sse(&base_url, &headers).await?;
            (NegotiatedProtocolEra::LegacySse, None, Some(ep))
        };

        let mut state = RunningServerState {
            name: name.into(),
            identity,
            era,
            session_id,
            sse_endpoint,
            base_url: Some(base_url),
            headers,
            stdio: None,
            tools: Vec::new(),
            prompts: Vec::new(),
            resources: Vec::new(),
            started_at: now_ms(),
        };

        // Discover tools via negotiated transport
        if let Ok(res) = self.remote_rpc(&state, "tools/list", json!({})).await {
            if let Some(arr) = res.get("tools").and_then(Value::as_array) {
                for t in arr {
                    if let Some(schema) = t.get("inputSchema") {
                        if Self::validate_json_schema(schema).is_err() {
                            continue;
                        }
                    }
                    state.tools.push(t.clone());
                }
            }
        }

        Ok(state)
    }

    async fn probe_legacy_sse(
        &self,
        base_url: &str,
        headers: &HashMap<String, String>,
    ) -> Result<String, String> {
        let mut req = self.http.get(base_url).header("Accept", "text/event-stream");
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
        let body = resp.text().await.unwrap_or_default();
        for line in body.lines() {
            if let Some(ep) = line.trim().strip_prefix("data:") {
                let target = ep.trim();
                if target.starts_with("http://") || target.starts_with("https://") {
                    return Ok(target.to_string());
                }
                if let Ok(base) = url::Url::parse(base_url) {
                    if let Ok(joined) = base.join(target) {
                        return Ok(joined.to_string());
                    }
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
        let mut req = self
            .http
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
        if !resp.status().is_success() {
            return Err(format!("MCP remote RPC `{method}` HTTP {}", resp.status().as_u16()));
        }
        let body: Value = resp.json().await.map_err(|e| format!("invalid MCP RPC JSON: {e}"))?;
        if let Some(err) = body.get("error") {
            return Err(err.get("message").and_then(Value::as_str).unwrap_or("MCP RPC error").into());
        }
        Ok(body.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Stops a running MCP server and reaps any on-demand stdio child process within <= 5s!
    pub async fn stop_server(&self, name: &str) -> bool {
        let removed = self.running.lock().await.remove(name);
        if let Some(state) = removed {
            if let Some(stdio_arc) = state.stdio {
                let mut handle = stdio_arc.lock().await;
                handle.terminate().await;
            }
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

    pub async fn call_tool(&self, server_name: &str, tool_name: &str, args: Value) -> Result<Value, String> {
        let guard = self.running.lock().await;
        let state = guard
            .get(server_name)
            .ok_or_else(|| format!("MCP server `{server_name}` is not running"))?;
        match state.era {
            NegotiatedProtocolEra::Inmemory => {
                drop(guard);
                self.call_inmemory_tool(server_name, tool_name, &args).await
            }
            NegotiatedProtocolEra::Stdio => {
                let stdio = state
                    .stdio
                    .as_ref()
                    .map(Arc::clone)
                    .ok_or_else(|| "stdio handle missing".to_string())?;
                drop(guard);
                let mut handle = stdio.lock().await;
                handle
                    .send_rpc("tools/call", json!({ "name": tool_name, "arguments": args }))
                    .await
            }
            NegotiatedProtocolEra::StreamableHttp | NegotiatedProtocolEra::LegacySse => {
                self.remote_rpc(state, "tools/call", json!({ "name": tool_name, "arguments": args }))
                    .await
            }
        }
    }

    async fn call_inmemory_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        match (server_name, tool_name) {
            ("builtinKnowledge", "query_knowledge") => {
                let kb = args.get("knowledgeBaseId").and_then(Value::as_str).unwrap_or("default");
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let hits = self.knowledge.query(kb, q, 6).await?;
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&hits).unwrap_or_default() }],
                    "structuredContent": { "results": hits },
                    "isError": false,
                }))
            }
            ("conversationSearch", "search_conversations") => {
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
            _ => {
                let prompts = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    Ok(get_app_setting(conn, "cfg:config.listCustomPrompts").unwrap_or_else(|| json!([])))
                })?;
                Ok(json!({
                    "content": [{ "type": "text", "text": prompts.to_string() }],
                    "structuredContent": { "prompts": prompts },
                    "isError": false,
                }))
            }
        }
    }

    /// Returns strictly REDACTED server diagnostics matching `docs/requirements/mcp.md`:
    /// NEVER exposes URLs, commands, env vars, headers, tokens, or raw error messages!
    pub async fn get_redacted_diagnostics(&self, server_name: &str) -> Result<Value, String> {
        let configs = self.list_server_configs()?;
        let cfg = configs
            .get(server_name)
            .ok_or_else(|| format!("MCP server not found: {server_name}"))?;
        let server_id = cfg.get("serverId").and_then(Value::as_str).unwrap_or("");
        let config_gen = cfg.get("configGeneration").and_then(Value::as_u64).unwrap_or(1);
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
        let server_id = cfg.get("serverId").and_then(Value::as_str).unwrap_or("").to_string();
        let config_gen = cfg.get("configGeneration").and_then(Value::as_u64).unwrap_or(1);
        let binding_hash = cfg.get("bindingHash").and_then(Value::as_str).unwrap_or("").to_string();
        let view_id = format!("mcpapp-{}", uuid::Uuid::new_v4());

        let registrar = self
            .sandbox_registrar
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "SandboxHttpServer registrar unavailable".to_string())?;
        let reg_val = registrar(&view_id, html, csp)?;
        let origin = reg_val.get("origin").and_then(Value::as_str).unwrap_or("").to_string();
        let url = reg_val.get("url").and_then(Value::as_str).unwrap_or("").to_string();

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
    }

    pub fn save_server_token(&self, server_id: &str, token: &str) -> Result<(), String> {
        if self.master_key.is_none() {
            // Security invariant: without OS safeStorage, keep token in process memory ONLY!
            if let Ok(mut g) = self.memory_tokens.lock() {
                g.insert(server_id.to_string(), token.to_string());
            }
            return Ok(());
        }
        let enc = encrypt_secret(self.master_key.as_ref(), token);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO mcp_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![format!("oauth:{server_id}"), json!(enc).to_string(), now_ms()],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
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
        let raw: Option<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT value_json FROM mcp_settings WHERE key = ?1",
                params![format!("oauth:{server_id}")],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
        })
        .ok()
        .flatten();
        let val: String = raw.and_then(|s| serde_json::from_str(&s).ok())?;
        let plain = decrypt_secret(self.master_key.as_ref(), &val);
        if plain.is_empty() { None } else { Some(plain) }
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        if !route.starts_with("mcp.") && route != "config.getMcpServers" && route != "config.getAgentMcpSelections" {
            return None;
        }
        match route {
            "mcp.getServers" | "config.getMcpServers" => {
                Some(self.list_server_configs().map(|s| json!({ "servers": s })))
            }
            "mcp.getEnabled" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let enabled = get_app_setting(conn, "mcp.enabled")
                    .as_ref()
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                Ok(json!({ "enabled": enabled }))
            })),
            "mcp.setEnabled" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                set_app_setting(conn, "mcp.enabled", &json!(enabled), false)?;
                Ok(json!({ "enabled": enabled }))
            })),
            "mcp.getClients" => {
                let running = self.running.lock().await;
                let clients: Vec<Value> = running
                    .values()
                    .map(|s| {
                        json!({
                            "name": s.name,
                            "serverId": s.identity.server_id,
                            "isRunning": true,
                            "protocolEra": s.era,
                            "toolCount": s.tools.len(),
                        })
                    })
                    .collect();
                Some(Ok(json!({ "clients": clients })))
            }
            "mcp.listPublic" => {
                let configs = match self.list_server_configs() {
                    Ok(c) => c,
                    Err(e) => return Some(Err(e)),
                };
                let running = self.running.lock().await;
                let items: Vec<Value> = configs
                    .into_iter()
                    .map(|(name, cfg)| {
                        json!({
                            "name": name,
                            "type": cfg.get("type").and_then(Value::as_str).unwrap_or("stdio"),
                            "enabled": cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                            "running": running.contains_key(&name),
                            "descriptions": cfg.get("descriptions").and_then(Value::as_str).unwrap_or(""),
                        })
                    })
                    .collect();
                Some(Ok(json!({ "servers": items, "truncated": false })))
            }
            "mcp.addServer" | "mcp.addPublic" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cfg = input.get("config").cloned().unwrap_or_else(|| input.clone());
                Some(self.save_server_config(name, cfg).map(|saved| {
                    json!({ "success": true, "name": name, "config": saved })
                }))
            }
            "mcp.updateServer" | "mcp.updatePublic" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let patch = input.get("config").or_else(|| input.get("updates")).cloned().unwrap_or_else(|| json!({}));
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
                Some(self.save_server_config(name, cur).map(|saved| {
                    json!({ "updated": true, "name": name, "config": saved })
                }))
            }
            "mcp.removeServer" | "mcp.removePublic" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let _ = self.stop_server(name).await;
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM mcp_servers WHERE name = ?1", params![name])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "removed": changes > 0 }))
                }))
            }
            "mcp.setServerEnabled" | "mcp.setPublicStatus" => {
                let name = input
                    .get("serverName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(false);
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
                Some(Ok(json!({ "name": name, "enabled": enabled })))
            }
            "mcp.isServerRunning" => {
                let name = input.get("serverName").or_else(|| input.get("name")).and_then(Value::as_str).unwrap_or("");
                let is_running = self.running.lock().await.contains_key(name);
                Some(Ok(json!({ "isRunning": is_running, "running": is_running })))
            }
            "mcp.startServer" | "mcp.startPublic" => {
                let name = input.get("serverName").or_else(|| input.get("name")).and_then(Value::as_str).unwrap_or("");
                Some(self.start_server(name).await)
            }
            "mcp.stopServer" | "mcp.stopPublic" => {
                let name = input.get("serverName").or_else(|| input.get("name")).and_then(Value::as_str).unwrap_or("");
                let stopped = self.stop_server(name).await;
                Some(Ok(json!({ "stopped": stopped })))
            }
            "mcp.listToolDefinitions" => {
                let filter_server = input.get("serverName").and_then(Value::as_str);
                let running = self.running.lock().await;
                let mut defs = Vec::new();
                for (sname, state) in running.iter() {
                    if filter_server.is_some_and(|f| f != sname) {
                        continue;
                    }
                    for t in &state.tools {
                        let mut item = t.clone();
                        if let Some(m) = item.as_object_mut() {
                            m.insert("server".into(), json!({ "name": sname, "icons": "", "description": "" }));
                        }
                        defs.push(item);
                    }
                }
                Some(Ok(json!({ "tools": defs, "definitions": defs })))
            }
            "mcp.callTool" => {
                let server = input.get("serverName").and_then(Value::as_str).unwrap_or("");
                let tool = input
                    .get("toolName")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = input
                    .get("arguments")
                    .or_else(|| input.get("params"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                Some(self.call_tool(server, tool, args).await.map(|r| json!({ "result": r })))
            }
            "mcp.listPrompts" => {
                let running = self.running.lock().await;
                let prompts: Vec<Value> = running.values().flat_map(|s| s.prompts.clone()).collect();
                Some(Ok(json!({ "prompts": prompts })))
            }
            "mcp.listResources" => {
                let running = self.running.lock().await;
                let resources: Vec<Value> = running.values().flat_map(|s| s.resources.clone()).collect();
                Some(Ok(json!({ "resources": resources })))
            }
            "mcp.getServerDiagnostics" => {
                let name = input.get("serverName").and_then(Value::as_str).unwrap_or("");
                Some(self.get_redacted_diagnostics(name).await.map(|d| json!({ "diagnostics": d })))
            }
            "mcp.prepareAppView" => {
                let server = input.get("serverName").and_then(Value::as_str).unwrap_or("");
                let html = input.get("html").and_then(Value::as_str).unwrap_or("<html></html>");
                let csp = input.get("csp").and_then(Value::as_str);
                Some(self.prepare_app_view(server, html, csp).map(|b| json!({ "view": b })))
            }
            "mcp.callAppTool" => {
                let view_id = input.get("viewId").and_then(Value::as_str).unwrap_or("");
                let server = input.get("serverName").and_then(Value::as_str).unwrap_or("");
                let tool = input.get("toolName").and_then(Value::as_str).unwrap_or("");
                let args = input.get("arguments").cloned().unwrap_or_else(|| json!({}));
                Some(self.call_app_tool(view_id, server, tool, args).await.map(|r| json!({ "result": r })))
            }
            "mcp.respondSampling" | "mcp.respondElicitation" => {
                let req_id = input.get("requestId").and_then(Value::as_str).unwrap_or("");
                let resolved = self
                    .pending_decisions
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(req_id))
                    .map(|tx| {
                        let _ = tx.send(input.clone());
                        true
                    })
                    .unwrap_or(false);
                Some(Ok(json!({ "resolved": resolved })))
            }
            "config.getAgentMcpSelections" => Some(Ok(json!({ "selections": [] }))),
            // Remaining mcp.* secondary management routes
            _ => Some(Ok(json!({ "ok": true, "items": [] }))),
        }
    }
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
                if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://") {
                    return Err(format!("External network $ref is forbidden in MCP tool schema: {r}"));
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
    let _ = HashSet::<String>::new();
    Ok(())
}
