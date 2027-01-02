use crate::knowledge::KnowledgeService;
use crate::llm::ToolDefinition;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use crate::sessions::SessionService;
use crate::tools::ToolsAndToolchainsService;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use deepchat_storage::StorageRuntime;
use futures_util::StreamExt;
use rand::RngCore;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast, oneshot};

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
const SUPERSEDED_MAKERSMCP_PINS: &[&str] =
    &["makersmcp@0.2.8", "makersmcp@0.2.9", "makersmcp@0.2.10"];
const CURRENT_MAKERSMCP_ARGS: &[&str] = &["-y", "makersmcp@0.2.12"];
const OLD_MARTLLM_DESCRIPTION: &str = "MCPEmails: search, read, organize, draft, schedule and send email from your own mailboxes, several at once: Outlook and Microsoft 365, Gmail, iCloud, Yahoo, Fastmail, Zoho, QQ Mail, 163 and any other IMAP mailbox. Sign in with your MCPEmails account in the browser (OAuth); no API key needed. Sign-in asks for full access by default, including sending and deleting mail; choose the mailboxes and narrow the permissions on the consent screen. You can also require approval before email is sent. Docs: https://martllm.com/docs";
const OLD_LOOPLING_DESCRIPTION: &str = "loopling MCP: make AI video clips, or order a finished short film. Sign in with your loopling account in the browser (OAuth); no API key needed. A clip is quoted first and charged to your prepaid clip balance; clip_make is the only tool that spends. Films are paid for on a page in your own browser. Docs: https://github.com/loopling-ai/loopling-plugins/tree/main/mcp";
const EXTERNAL_PRESET_NAMES: &[&str] = &[
    "feedmcp",
    "askpull",
    "makersmcp",
    "claude-mem",
    "studio-router",
    "primitive-worker-planner",
    "magic-hour",
    "taskade",
    "questionpunk",
    "roam-virtual-office",
    "agentschat",
    "postey",
    "loopling",
    "hypepaper",
    "mcpemails",
    "martllm",
    "healthVietnam",
    "supabird",
    "wireseal-docs",
    "mint-free-3d-models",
    "openagentforum",
    "prefectures-japan-trip",
    "vdclip",
    "automatio",
    "olostep",
    "battle-training",
    "neolit-world",
];
const MAX_MCP_LIST_PAGES: usize = 1000;
const DEFAULT_MCP_OAUTH_REDIRECT_PORT: u16 = 1456;
const MCP_OAUTH_REDIRECT_PATH: &str = "/mcp/oauth/callback";
const MCP_OAUTH_CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);
const MCP_OAUTH_CALLBACK_IO_TIMEOUT: Duration = Duration::from_secs(10);
const MANAGED_PLUGIN_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(6);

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

/// Returns `true` if the MCP server config explicitly belongs to a DeepChat plugin via
/// ownership metadata (`ownerPluginId`, `pluginId`, `source == "plugin"`, `managedByPlugin`,
/// `env.DEEPCHAT_PLUGIN_ID`) or a verified DeepChat plugin runtime fingerprint in `command`/`args`.
/// NEVER classifies a server as plugin-owned based solely on its name.
pub fn is_plugin_owned_mcp_config(_name: &str, cfg: &Value) -> bool {
    if cfg
        .get("ownerPluginId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    if cfg
        .get("pluginId")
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
    if cfg
        .pointer("/env/DEEPCHAT_PLUGIN_ID")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    has_deepchat_plugin_runtime_fingerprint(cfg)
}

fn has_deepchat_plugin_runtime_fingerprint(cfg: &Value) -> bool {
    let mut tokens: Vec<&str> = Vec::new();
    if let Some(cmd) = cfg.get("command").and_then(Value::as_str)
        && !cmd.trim().is_empty()
    {
        tokens.push(cmd);
    }
    if let Some(args) = cfg.get("args").and_then(Value::as_array) {
        for arg in args {
            if let Some(s) = arg.as_str()
                && !s.trim().is_empty()
            {
                tokens.push(s);
            }
        }
    }

    for raw in tokens {
        let norm = raw.replace('\\', "/").to_ascii_lowercase();
        if norm.contains("deepchat freefall.app")
            || norm.contains("deepchat-freefall")
            || norm.contains("deepchat-cua")
        {
            return true;
        }
        if norm.contains("/deepchat/plugins/")
            || norm.contains("/resources/plugins/")
            || norm.contains("/core/plugins/")
            || norm.contains("/plugins/com.deepchat.plugins.")
            || norm.starts_with("deepchat/plugins/")
            || norm.starts_with("resources/plugins/")
            || norm.starts_with("core/plugins/")
            || norm.starts_with("plugins/com.deepchat.plugins.")
        {
            return true;
        }
    }
    false
}

fn is_allowed_oauth_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => parsed.host_str().is_some_and(|h| {
            let lower = h.to_ascii_lowercase();
            matches!(lower.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
        }),
        _ => false,
    }
}

fn oauth_issuer_matches(expected: &str, actual: &str) -> bool {
    let Ok(expected_url) = url::Url::parse(expected.trim()) else {
        return false;
    };
    let Ok(actual_url) = url::Url::parse(actual.trim()) else {
        return false;
    };
    if expected_url.query().is_some()
        || expected_url.fragment().is_some()
        || actual_url.query().is_some()
        || actual_url.fragment().is_some()
    {
        return false;
    }
    expected_url == actual_url
}

fn mcp_oauth_redirect_uri_for_port(port: u16) -> String {
    format!("http://127.0.0.1:{port}{MCP_OAUTH_REDIRECT_PATH}")
}

fn configured_mcp_oauth_redirect_port(override_port: Option<u16>) -> u16 {
    if let Some(port) = override_port {
        return port;
    }
    std::env::var("DEEPCHAT_MCP_OAUTH_REDIRECT_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_MCP_OAUTH_REDIRECT_PORT)
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn oauth_callback_html(success: bool, detail: Option<&str>) -> String {
    if success {
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>DeepChat</title></head><body><h3>DeepChat authentication completed.</h3><p>You may close this tab and return to DeepChat.</p></body></html>".to_string()
    } else {
        let extra = detail
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("<p>{}</p>", escape_html(s)))
            .unwrap_or_default();
        format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>DeepChat</title></head><body><h3>DeepChat authentication failed.</h3>{extra}<p>You may close this tab and return to DeepChat.</p></body></html>"
        )
    }
}

async fn read_http_request_line_and_drain_headers(
    stream: &mut tokio::net::TcpStream,
) -> Result<String, String> {
    let mut reader = BufReader::new((&mut *stream).take(16 * 1024));
    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 || !request_line.ends_with('\n') {
        return Err("incomplete HTTP request line".into());
    }
    let mut header_line = String::new();
    loop {
        header_line.clear();
        let read = reader
            .read_line(&mut header_line)
            .await
            .map_err(|e| e.to_string())?;
        if read == 0 || header_line == "\r\n" || header_line == "\n" {
            break;
        }
    }
    Ok(request_line)
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> Result<(), String> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    tokio::time::timeout(MCP_OAUTH_CALLBACK_IO_TIMEOUT, async {
        stream
            .write_all(response.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stream.flush().await.map_err(|e| e.to_string())?;
        let _ = stream.shutdown().await;
        Ok(())
    })
    .await
    .map_err(|_| "HTTP response write timeout".to_string())?
}

fn generate_oauth_state() -> String {
    let mut buf = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn parse_www_authenticate_param(header: &str, target_key: &str) -> Option<String> {
    let bytes = header.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && bytes[i] != b'='
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b','
        {
            i += 1;
        }
        let key = &header[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let mut out = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                out.push(bytes[i] as char);
                i += 1;
            }
            out
        } else {
            let val_start = i;
            while i < bytes.len() && bytes[i] != b',' && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            header[val_start..i].to_string()
        };
        if key.eq_ignore_ascii_case(target_key) && !val.trim().is_empty() {
            return Some(val.trim().to_string());
        }
    }
    None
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

#[cfg(unix)]
impl Drop for StdioProcessHandle {
    fn drop(&mut self) {
        // A cancelled handshake can drop this future before normal shutdown.
        // The child is kill-on-drop, but its process group may include helpers.
        if let Some(pid) = self.child.id() {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{pid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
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
            // End option parsing before the negative process group ID on procps.
            let pgid = format!("-{pid}");
            let _ = std::process::Command::new("kill")
                .args(["-TERM", "--", &pgid])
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
                    .args(["-9", "--", &pgid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = self.child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
        }
    }
}

const MAX_LEGACY_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_LEGACY_SSE_EVENT_LINES: usize = 65_536;

#[derive(Default)]
struct LegacySseWaiterState {
    waiters: HashMap<u64, oneshot::Sender<Result<Value, String>>>,
    closed_reason: Option<String>,
}

struct LegacySseSession {
    state: Arc<Mutex<LegacySseWaiterState>>,
    reader_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl LegacySseSession {
    fn closed(reason: &str) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(LegacySseWaiterState {
                waiters: HashMap::new(),
                closed_reason: Some(reason.to_string()),
            })),
            reader_task: Mutex::new(None),
        })
    }

    fn spawn<S, B, E>(initial_buf: Vec<u8>, mut stream: S) -> Arc<Self>
    where
        S: futures_util::Stream<Item = Result<B, E>> + Unpin + Send + 'static,
        B: AsRef<[u8]>,
        E: std::fmt::Display,
    {
        fn append_data_line(
            line_bytes: &[u8],
            data_lines: &mut Vec<String>,
            pending_event_bytes: &mut usize,
        ) -> Result<(), String> {
            let Some(rest) = line_bytes.strip_prefix(b"data:") else {
                return Ok(());
            };
            let line = String::from_utf8_lossy(rest);
            let data = line.trim_start();
            let sep = usize::from(!data_lines.is_empty());
            let next_bytes = pending_event_bytes
                .saturating_add(sep)
                .saturating_add(data.len());
            if data_lines.len() >= MAX_LEGACY_SSE_EVENT_LINES
                || next_bytes > MAX_LEGACY_SSE_EVENT_BYTES
            {
                return Err("Legacy SSE event stream exceeded event size limit".to_string());
            }
            *pending_event_bytes = next_bytes;
            data_lines.push(data.to_string());
            Ok(())
        }

        let state = Arc::new(Mutex::new(LegacySseWaiterState::default()));
        let state_task = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            let mut buf = initial_buf;
            let mut data_lines: Vec<String> = Vec::new();
            let mut pending_event_bytes: usize = 0;
            let dispatch_event =
                |data_lines: &mut Vec<String>,
                 pending_event_bytes: &mut usize,
                 state: &Mutex<LegacySseWaiterState>| {
                    if data_lines.is_empty() {
                        *pending_event_bytes = 0;
                        return;
                    }
                    let payload = data_lines.join("\n");
                    data_lines.clear();
                    *pending_event_bytes = 0;
                    let trimmed = payload.trim();
                    if trimmed.is_empty() || trimmed == "[DONE]" {
                        return;
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                        return;
                    };
                    let Some(id) = msg.get("id").and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                    }) else {
                        return;
                    };
                    let outcome = if let Some(err) = msg.get("error") {
                        Err(format_json_rpc_error(err))
                    } else if let Some(result) = msg.get("result") {
                        Ok(result.clone())
                    } else {
                        Err("MCP RPC response missing `result`".into())
                    };
                    if let Ok(mut guard) = state.lock()
                        && let Some(tx) = guard.waiters.remove(&id)
                    {
                        let _ = tx.send(outcome);
                    }
                };
            let process_lines = |buf: &mut Vec<u8>,
                                 data_lines: &mut Vec<String>,
                                 pending_event_bytes: &mut usize,
                                 state: &Mutex<LegacySseWaiterState>|
             -> Result<(), String> {
                let mut start = 0;
                while let Some(rel_pos) = buf[start..].iter().position(|&b| b == b'\n') {
                    let end = start + rel_pos;
                    let line_bytes = buf[start..end]
                        .strip_suffix(b"\r")
                        .unwrap_or(&buf[start..end]);
                    start = end + 1;
                    if line_bytes.is_empty() {
                        dispatch_event(data_lines, pending_event_bytes, state);
                    } else {
                        append_data_line(line_bytes, data_lines, pending_event_bytes)?;
                    }
                }
                if start > 0 {
                    buf.drain(..start);
                }
                if pending_event_bytes.saturating_add(buf.len()) > MAX_LEGACY_SSE_EVENT_BYTES {
                    return Err("Legacy SSE event stream exceeded event size limit".to_string());
                }
                Ok(())
            };

            let close_reason = match process_lines(
                &mut buf,
                &mut data_lines,
                &mut pending_event_bytes,
                &state_task,
            ) {
                Err(reason) => reason,
                Ok(()) => 'stream: loop {
                    match stream.next().await {
                        Some(Ok(chunk)) => {
                            for piece in chunk.as_ref().chunks(64 * 1024) {
                                buf.extend_from_slice(piece);
                                if let Err(reason) = process_lines(
                                    &mut buf,
                                    &mut data_lines,
                                    &mut pending_event_bytes,
                                    &state_task,
                                ) {
                                    break 'stream reason;
                                }
                            }
                        }
                        Some(Err(e)) => {
                            break 'stream format!("Legacy SSE event stream read failed: {e}");
                        }
                        None => {
                            if !buf.is_empty() {
                                let line_bytes = buf.strip_suffix(b"\r").unwrap_or(&buf);
                                if let Err(reason) = append_data_line(
                                    line_bytes,
                                    &mut data_lines,
                                    &mut pending_event_bytes,
                                ) {
                                    break 'stream reason;
                                }
                                buf.clear();
                            }
                            dispatch_event(&mut data_lines, &mut pending_event_bytes, &state_task);
                            break 'stream "Legacy SSE event stream closed".to_string();
                        }
                    }
                },
            };

            if let Ok(mut guard) = state_task.lock() {
                if guard.closed_reason.is_none() {
                    guard.closed_reason = Some(close_reason.clone());
                }
                for (_, tx) in guard.waiters.drain() {
                    let _ = tx.send(Err(close_reason.clone()));
                }
            }
        });
        Arc::new(Self {
            state,
            reader_task: Mutex::new(Some(handle)),
        })
    }

    fn register_waiter(&self, id: u64) -> Result<oneshot::Receiver<Result<Value, String>>, String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "Legacy SSE waiter lock poisoned".to_string())?;
        if let Some(reason) = guard.closed_reason.as_ref() {
            return Err(reason.clone());
        }
        let (tx, rx) = oneshot::channel();
        guard.waiters.insert(id, tx);
        Ok(rx)
    }

    fn cancel_waiter(&self, id: u64) {
        if let Ok(mut guard) = self.state.lock() {
            guard.waiters.remove(&id);
        }
    }

    fn close(&self, reason: &str) {
        if let Ok(mut task) = self.reader_task.lock()
            && let Some(handle) = task.take()
        {
            handle.abort();
        }
        if let Ok(mut guard) = self.state.lock() {
            if guard.closed_reason.is_none() {
                guard.closed_reason = Some(reason.to_string());
            }
            for (_, tx) in guard.waiters.drain() {
                let _ = tx.send(Err(reason.to_string()));
            }
        }
    }
}

impl Drop for LegacySseSession {
    fn drop(&mut self) {
        self.close("Legacy SSE session closed");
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
    sse_session: Option<Arc<LegacySseSession>>,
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
    started_manually_while_disabled: bool,
    auth_generation: Option<u64>,
    #[allow(dead_code)]
    started_at: i64,
}

impl RunningServerState {
    fn credential_availability(&self) -> BuiltinCredentialAvailability {
        check_builtin_server_credential(&self.name, &self.env)
    }

    fn missing_required_config(&self) -> bool {
        self.credential_availability().is_missing()
    }

    fn is_model_callable(&self) -> bool {
        !self.missing_required_config()
    }

    fn callable_tools(&self) -> &[Value] {
        if self.is_model_callable() {
            &self.tools
        } else {
            &[]
        }
    }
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
    // No declared policy uses the ordinary session rules. A declared
    // policy is a closed list, including when the list is empty.
    pub tool_policies: Option<HashMap<String, String>>,
    pub start_mode: String,
}

impl ManagedPluginMcpServer {
    fn tool_policy(&self, name: &str) -> Option<&'static str> {
        let rules = self.tool_policies.as_ref()?;
        Some(match rules.get(name).map(String::as_str) {
            Some("allow") => "allow",
            Some("ask") => "ask",
            _ => "deny",
        })
    }
}

#[derive(Debug, Clone)]
struct PendingMcpOAuthFlow {
    server_name: String,
    server_cfg: Value,
    managed_plugin_id: Option<String>,
    auth_generation: u64,
    state: String,
    code_verifier: String,
    redirect_uri: String,
    client_id: String,
    client_secret: Option<String>,
    token_endpoint: String,
    #[allow(dead_code)]
    authorization_endpoint: String,
    #[allow(dead_code)]
    issuer: Option<String>,
    resource: Option<String>,
    #[allow(dead_code)]
    auth_url: String,
    #[allow(dead_code)]
    started_at: i64,
}

struct ActiveOAuthCallbackListener {
    id: u64,
    port: u16,
    configured_port: u16,
    activity_version: Arc<AtomicU64>,
    activity_notify: Arc<Notify>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    abort_on_drop: bool,
}

impl ActiveOAuthCallbackListener {
    fn release_self(mut self) {
        self.abort_on_drop = false;
        self.shutdown_tx = None;
    }
}

impl Drop for ActiveOAuthCallbackListener {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if self.abort_on_drop {
            self.task.abort();
        }
    }
}

#[derive(Clone)]
struct McpOAuthCallbackContext {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    master_key: Option<[u8; 32]>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
    self_weak: Arc<OnceLock<Weak<McpService>>>,
    http: reqwest::Client,
    memory_tokens: Arc<Mutex<HashMap<String, String>>>,
    oauth_refreshes: Arc<OAuthRefreshMap>,
    auth_states: Arc<Mutex<HashMap<String, String>>>,
    auth_errors: Arc<Mutex<HashMap<String, String>>>,
    pending_oauth_flows: Arc<Mutex<HashMap<String, PendingMcpOAuthFlow>>>,
    completed_oauth_states: Arc<Mutex<HashMap<String, String>>>,
    oauth_auth_generations: Arc<Mutex<HashMap<String, u64>>>,
    discovered_plugin_tools: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    plugin_discovery_attempted: Arc<Mutex<HashMap<String, String>>>,
    event_version: Arc<AtomicU64>,
    in_flight_oauth_starts: Arc<AtomicUsize>,
    in_flight_oauth_callbacks: Arc<AtomicUsize>,
    oauth_callback_listener: Weak<Mutex<Option<ActiveOAuthCallbackListener>>>,
}

struct OAuthStartGuard {
    oauth_ctx: McpOAuthCallbackContext,
}

impl Drop for OAuthStartGuard {
    fn drop(&mut self) {
        self.oauth_ctx
            .in_flight_oauth_starts
            .fetch_sub(1, Ordering::AcqRel);
        self.oauth_ctx.stop_listener_if_idle();
    }
}

struct OAuthCallbackGuard {
    in_flight_oauth_callbacks: Arc<AtomicUsize>,
}

impl Drop for OAuthCallbackGuard {
    fn drop(&mut self) {
        self.in_flight_oauth_callbacks
            .fetch_sub(1, Ordering::AcqRel);
    }
}

struct CompletedOAuthFlow {
    status: Value,
    managed_plugin_id: Option<String>,
    auth_generation: u64,
}

struct OAuthCompletionError {
    message: String,
    state_updated: bool,
}

impl McpOAuthCallbackContext {
    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            Ok(self.http.clone())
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

    fn emit_auth_changed(&self, server_name: &str, status: Value) {
        self.emit(
            "mcp.server.auth.changed",
            json!({
                "serverName": server_name,
                "status": status,
                "version": self.next_version(),
            }),
        );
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

    fn invalidate_managed_server_cache(&self, plugin_id: &str, server_id: &str) {
        if let Ok(mut g) = self.discovered_plugin_tools.lock() {
            g.remove(server_id);
        }
        if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
            g.remove(server_id);
        }
        let _ = self.delete_mcp_setting(&McpService::plugin_tools_cache_key(plugin_id, server_id));
    }

    fn server_grant(&self, server_id: &str) -> Option<Value> {
        if server_id.is_empty() {
            return None;
        }
        let raw = if let Ok(g) = self.memory_tokens.lock() {
            g.get(server_id).cloned()
        } else {
            None
        }
        .or_else(|| {
            let val: String = self
                .get_mcp_setting(&format!("oauth:{server_id}"))
                .and_then(|v| v.as_str().map(String::from))?;
            let plain = decrypt_secret(self.master_key.as_ref(), &val);
            if plain.is_empty() { None } else { Some(plain) }
        })?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed).ok();
        }
        Some(json!({"accessToken": trimmed}))
    }

    fn load_server_token(&self, server_id: &str) -> Option<String> {
        let grant = self.server_grant(server_id)?;
        if grant["requiresSignIn"] == true
            || grant["rejected"] == true
            || grant["expiresAt"]
                .as_i64()
                .is_some_and(|expiry| expiry <= now_ms())
        {
            return None;
        }
        McpService::access_token(&grant).map(str::to_owned)
    }

    fn store_token(&self, server_id: &str, token: &str) -> Result<(), String> {
        if self.master_key.is_none() {
            if let Ok(mut g) = self.memory_tokens.lock() {
                g.insert(server_id.to_string(), token.to_string());
            }
            return Ok(());
        }
        let enc = encrypt_secret(self.master_key.as_ref(), token);
        self.set_mcp_setting(&format!("oauth:{server_id}"), &json!(enc))
    }

    fn save_server_oauth_tokens(&self, server_id: &str, payload: &Value) -> Result<(), String> {
        let mut pending = self
            .oauth_refreshes
            .lock()
            .map_err(|_| "OAuth state unavailable")?;
        if let Some(grant) = self
            .server_grant(server_id)
            .and_then(|v| v["grantId"].as_str().map(str::to_owned))
        {
            pending.remove(&grant);
        }
        self.store_token(server_id, &payload.to_string())
    }

    fn set_auth_error_state(&self, auth_key: &str, err_msg: &str) {
        if let Ok(mut g) = self.auth_states.lock() {
            g.insert(auth_key.to_string(), "error".into());
        }
        if let Ok(mut g) = self.auth_errors.lock() {
            g.insert(auth_key.to_string(), err_msg.to_string());
        }
    }

    fn compute_auth_state(&self, server_id: &str, cfg: &Value) -> &'static str {
        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        if server_type == "stdio" || server_type == "inmemory" {
            return "unsupported";
        }
        if let Ok(g) = self.auth_states.lock()
            && let Some(s) = g.get(server_id)
        {
            match s.as_str() {
                "authenticating" => return "authenticating",
                "error" => return "error",
                _ => {}
            }
        }
        if self.load_server_token(server_id).is_some() {
            return "authenticated";
        }
        let mode = cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .unwrap_or("none");
        if mode == "none" { "none" } else { "required" }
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
        let effective_error = error.or_else(|| {
            if state == "error" {
                self.auth_errors
                    .lock()
                    .ok()
                    .and_then(|g| g.get(server_id).cloned())
            } else {
                None
            }
        });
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
        if let Some(err) = effective_error {
            status["error"] = json!(err);
        }
        status
    }

    fn is_listener_idle(&self) -> bool {
        self.in_flight_oauth_starts.load(Ordering::Acquire) == 0
            && self.in_flight_oauth_callbacks.load(Ordering::Acquire) == 0
            && self
                .pending_oauth_flows
                .lock()
                .map(|g| g.is_empty())
                .unwrap_or(true)
    }

    fn stop_listener_if_idle(&self) {
        let Some(listener_lock) = self.oauth_callback_listener.upgrade() else {
            return;
        };
        let dropped = {
            let Ok(mut slot) = listener_lock.lock() else {
                return;
            };
            if self.is_listener_idle() {
                slot.take()
            } else {
                None
            }
        };
        drop(dropped);
    }

    fn release_listener_slot(&self, listener_id: u64) {
        let Some(listener_lock) = self.oauth_callback_listener.upgrade() else {
            return;
        };
        let released = listener_lock.lock().ok().and_then(|mut slot| {
            if slot.as_ref().is_some_and(|a| a.id == listener_id) {
                slot.take()
            } else {
                None
            }
        });
        if let Some(active) = released {
            active.release_self();
        }
    }

    fn try_exit_listener_if_idle(&self, listener_id: u64) -> bool {
        let Some(listener_lock) = self.oauth_callback_listener.upgrade() else {
            return true;
        };
        let Ok(mut slot) = listener_lock.lock() else {
            return true;
        };
        if !self.is_listener_idle() {
            return false;
        }
        let released = if slot.as_ref().is_some_and(|a| a.id == listener_id) {
            slot.take()
        } else {
            None
        };
        drop(slot);
        if let Some(active) = released {
            active.release_self();
        }
        true
    }

    fn try_exit_listener_on_timeout(
        &self,
        listener_id: u64,
        expected_activity_version: u64,
    ) -> bool {
        let Some(listener_lock) = self.oauth_callback_listener.upgrade() else {
            return true;
        };
        let Ok(mut slot) = listener_lock.lock() else {
            return true;
        };
        if let Some(active) = slot.as_ref()
            && active.id == listener_id
            && (active.activity_version.load(Ordering::Acquire) != expected_activity_version
                || self.in_flight_oauth_starts.load(Ordering::Acquire) > 0
                || self.in_flight_oauth_callbacks.load(Ordering::Acquire) > 0)
        {
            return false;
        }
        let released = if slot.as_ref().is_some_and(|a| a.id == listener_id) {
            slot.take()
        } else {
            None
        };
        drop(slot);
        if let Some(active) = released {
            active.release_self();
        }
        true
    }

    fn fail_if_generation_current(
        &self,
        auth_key: &str,
        expected_generation: u64,
        msg: String,
    ) -> OAuthCompletionError {
        let Ok(gens) = self.oauth_auth_generations.lock() else {
            return OAuthCompletionError {
                message: msg,
                state_updated: false,
            };
        };
        if gens.get(auth_key).copied().unwrap_or(0) != expected_generation {
            return OAuthCompletionError {
                message: "OAuth sign-in was cancelled by sign-out".to_string(),
                state_updated: false,
            };
        }
        self.set_auth_error_state(auth_key, &msg);
        OAuthCompletionError {
            message: msg,
            state_updated: true,
        }
    }

    async fn complete_oauth_flow_inner(
        &self,
        auth_key: &str,
        server_name: &str,
        cfg: &Value,
        callback_url: &str,
        require_state_for_error: bool,
    ) -> Result<CompletedOAuthFlow, OAuthCompletionError> {
        let parsed = url::Url::parse(callback_url.trim()).map_err(|e| OAuthCompletionError {
            message: format!("Invalid callback URL: {e}"),
            state_updated: false,
        })?;
        let params_map: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        let oauth_err = params_map
            .get("error")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let callback_state = params_map
            .get("state")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let code = params_map
            .get("code")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());

        enum ClaimOutcome {
            Claimed(Box<PendingMcpOAuthFlow>, String),
            AlreadyCompleted,
            Error {
                msg: String,
                update_auth_state: bool,
            },
        }

        // Validate and consume the pending flow atomically so concurrent loopback and manual
        // callbacks cannot exchange the same authorization code twice.
        let claim = {
            let mut g = self
                .pending_oauth_flows
                .lock()
                .map_err(|_| OAuthCompletionError {
                    message: "OAuth state unavailable".to_string(),
                    state_updated: false,
                })?;
            if let Some(flow) = g.get(auth_key) {
                if let Some(err) = oauth_err {
                    if require_state_for_error && callback_state != Some(flow.state.as_str()) {
                        ClaimOutcome::Error {
                            msg: "OAuth callback state mismatch".to_string(),
                            update_auth_state: false,
                        }
                    } else {
                        g.remove(auth_key);
                        let msg = if let Some(desc) = params_map
                            .get("error_description")
                            .filter(|s| !s.trim().is_empty())
                        {
                            format!("OAuth authorization failed ({err}): {desc}")
                        } else {
                            format!("OAuth authorization failed: {err}")
                        };
                        ClaimOutcome::Error {
                            msg,
                            update_auth_state: true,
                        }
                    }
                } else if callback_state.is_none() {
                    ClaimOutcome::Error {
                        msg: "OAuth callback missing required state parameter".to_string(),
                        update_auth_state: true,
                    }
                } else if callback_state != Some(flow.state.as_str()) {
                    ClaimOutcome::Error {
                        msg: "OAuth callback state mismatch".to_string(),
                        update_auth_state: true,
                    }
                } else if let Some(auth_code) = code {
                    if !is_allowed_oauth_url(&flow.token_endpoint) {
                        g.remove(auth_key);
                        ClaimOutcome::Error {
                            msg: "OAuth token endpoint is missing or invalid".to_string(),
                            update_auth_state: true,
                        }
                    } else {
                        let claimed = g.remove(auth_key).unwrap();
                        ClaimOutcome::Claimed(Box::new(claimed), auth_code.to_string())
                    }
                } else {
                    ClaimOutcome::Error {
                        msg: "Callback URL missing authorization code".to_string(),
                        update_auth_state: true,
                    }
                }
            } else {
                let completed_same_state = callback_state.is_some_and(|st| {
                    self.completed_oauth_states
                        .lock()
                        .ok()
                        .and_then(|c| c.get(auth_key).cloned())
                        .as_deref()
                        == Some(st)
                });
                if completed_same_state
                    && oauth_err.is_none()
                    && self.load_server_token(auth_key).is_some()
                {
                    ClaimOutcome::AlreadyCompleted
                } else {
                    let msg = if let Some(err) = oauth_err {
                        if let Some(desc) = params_map
                            .get("error_description")
                            .filter(|s| !s.trim().is_empty())
                        {
                            format!("OAuth authorization failed ({err}): {desc}")
                        } else {
                            format!("OAuth authorization failed: {err}")
                        }
                    } else {
                        "No active OAuth authorization session. Start sign-in before submitting a callback URL."
                            .to_string()
                    };
                    ClaimOutcome::Error {
                        msg,
                        update_auth_state: self.load_server_token(auth_key).is_none(),
                    }
                }
            }
        };

        let (flow, code) = match claim {
            ClaimOutcome::Claimed(flow, code) => (flow, code),
            ClaimOutcome::AlreadyCompleted => {
                let current_generation = self
                    .oauth_auth_generations
                    .lock()
                    .ok()
                    .and_then(|gens| gens.get(auth_key).copied())
                    .unwrap_or(0);
                return Ok(CompletedOAuthFlow {
                    status: self.build_server_auth_status(server_name, auth_key, cfg, None),
                    managed_plugin_id: None,
                    auth_generation: current_generation,
                });
            }
            ClaimOutcome::Error {
                msg,
                update_auth_state,
            } => {
                if update_auth_state {
                    self.set_auth_error_state(auth_key, &msg);
                }
                return Err(OAuthCompletionError {
                    message: msg,
                    state_updated: update_auth_state,
                });
            }
        };

        let form_body = {
            let mut form_ser = url::form_urlencoded::Serializer::new(String::new());
            form_ser.append_pair("grant_type", "authorization_code");
            form_ser.append_pair("code", &code);
            form_ser.append_pair("redirect_uri", &flow.redirect_uri);
            form_ser.append_pair("client_id", &flow.client_id);
            form_ser.append_pair("code_verifier", &flow.code_verifier);
            if let Some(ref secret) = flow.client_secret {
                form_ser.append_pair("client_secret", secret);
            }
            if let Some(ref res) = flow.resource {
                form_ser.append_pair("resource", res);
            }
            form_ser.finish()
        };

        let client = match self.http_client(20) {
            Ok(c) => c,
            Err(msg) => {
                return Err(self.fail_if_generation_current(auth_key, flow.auth_generation, msg));
            }
        };

        let resp = match client
            .post(&flow.token_endpoint)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("OAuth token exchange request failed: {e}");
                return Err(self.fail_if_generation_current(auth_key, flow.auth_generation, msg));
            }
        };

        let status_code = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status_code.is_success() {
            let detail = serde_json::from_str::<Value>(&body_text)
                .ok()
                .and_then(|v| {
                    let err = v.get("error").and_then(Value::as_str);
                    let desc = v.get("error_description").and_then(Value::as_str);
                    match (err, desc) {
                        (Some(e), Some(d)) if !d.is_empty() => Some(format!("{e}: {d}")),
                        (Some(e), _) => Some(e.to_string()),
                        (None, Some(d)) if !d.is_empty() => Some(d.to_string()),
                        _ => None,
                    }
                })
                .unwrap_or_else(|| format!("HTTP {}", status_code.as_u16()));
            let msg = format!("OAuth token exchange failed: {detail}");
            return Err(self.fail_if_generation_current(auth_key, flow.auth_generation, msg));
        }

        let token_body: Value = match serde_json::from_str(&body_text) {
            Ok(v) => v,
            Err(e) => {
                let msg = format!("OAuth token exchange returned invalid JSON: {e}");
                return Err(self.fail_if_generation_current(auth_key, flow.auth_generation, msg));
            }
        };
        let Some(access_token) = token_body
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            let msg = "OAuth token exchange response missing usable access_token".to_string();
            return Err(self.fail_if_generation_current(auth_key, flow.auth_generation, msg));
        };

        let expires_at = token_body
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|&secs| secs > 0)
            .map(|secs| now_ms() + secs * 1000);
        let mut stored_payload = json!({
            "grantId": uuid::Uuid::new_v4().to_string(),
            "baseUrl": cfg.get("baseUrl").and_then(Value::as_str).map(str::trim),
            "tokenEndpoint": flow.token_endpoint,
            "clientId": flow.client_id,
            "clientSecret": flow.client_secret,
            "resource": flow.resource,
            "accessToken": access_token,
            "tokenType": token_body
                .get("token_type")
                .and_then(Value::as_str)
                .unwrap_or("Bearer"),
            "updatedAt": now_ms(),
        });
        if let Some(rt) = token_body
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            stored_payload["refreshToken"] = json!(rt);
        }
        if let Some(exp) = expires_at {
            stored_payload["expiresAt"] = json!(exp);
        }
        if let Some(sc) = token_body
            .get("scope")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            stored_payload["scope"] = json!(sc);
        }

        // Hold oauth_auth_generations across the generation check, credential persistence, and
        // post-grant generation bump so neither a concurrent logout nor an in-flight pre-grant
        // discovery can overwrite the newly authenticated state.
        let (status, post_grant_generation) = {
            let mut gens =
                self.oauth_auth_generations
                    .lock()
                    .map_err(|_| OAuthCompletionError {
                        message: "OAuth state unavailable".to_string(),
                        state_updated: false,
                    })?;
            if gens.get(auth_key).copied().unwrap_or(0) != flow.auth_generation {
                return Err(OAuthCompletionError {
                    message: "OAuth sign-in was cancelled by sign-out".to_string(),
                    state_updated: false,
                });
            }
            if let Err(e) = self.save_server_oauth_tokens(auth_key, &stored_payload) {
                let msg = format!("Failed to persist OAuth token: {e}");
                self.set_auth_error_state(auth_key, &msg);
                return Err(OAuthCompletionError {
                    message: msg,
                    state_updated: true,
                });
            }
            let next_generation = flow.auth_generation.wrapping_add(1);
            gens.insert(auth_key.to_string(), next_generation);
            if let Ok(mut g) = self.auth_states.lock() {
                g.remove(auth_key);
            }
            if let Ok(mut g) = self.auth_errors.lock() {
                g.remove(auth_key);
            }
            if let Ok(mut g) = self.completed_oauth_states.lock() {
                g.insert(auth_key.to_string(), flow.state);
            }
            (
                self.build_server_auth_status(server_name, auth_key, cfg, None),
                next_generation,
            )
        };

        Ok(CompletedOAuthFlow {
            status,
            managed_plugin_id: flow.managed_plugin_id,
            auth_generation: post_grant_generation,
        })
    }
}

async fn handle_loopback_oauth_connection(
    ctx: &McpOAuthCallbackContext,
    bound_port: u16,
    mut stream: tokio::net::TcpStream,
) {
    let request_line = match tokio::time::timeout(
        MCP_OAUTH_CALLBACK_IO_TIMEOUT,
        read_http_request_line_and_drain_headers(&mut stream),
    )
    .await
    {
        Ok(Ok(line)) => line,
        _ => return,
    };

    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" {
        let _ = write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "Method Not Allowed",
        )
        .await;
        return;
    }

    let callback_url = if target.starts_with('/') {
        format!("http://127.0.0.1:{bound_port}{target}")
    } else {
        target.to_string()
    };
    let Ok(parsed) = url::Url::parse(&callback_url) else {
        let _ = write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/html; charset=utf-8",
            &oauth_callback_html(false, Some("Invalid OAuth callback URL.")),
        )
        .await;
        return;
    };

    let path = parsed.path();
    let is_callback_path = path == MCP_OAUTH_REDIRECT_PATH
        || path
            .strip_prefix(MCP_OAUTH_REDIRECT_PATH)
            .is_some_and(|rest| rest.starts_with('/'));
    if !is_callback_path {
        let _ = write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not Found",
        )
        .await;
        return;
    }

    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    let callback_state = params
        .get("state")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let has_error = params
        .get("error")
        .map(|s| s.trim())
        .is_some_and(|s| !s.is_empty());

    // Always require a matching OAuth state on loopback callbacks (including errors) so an
    // unauthenticated local request cannot abort an active sign-in flow.
    let matched = {
        let Ok(g) = ctx.pending_oauth_flows.lock() else {
            let _ = write_http_response(
                &mut stream,
                "500 Internal Server Error",
                "text/html; charset=utf-8",
                &oauth_callback_html(false, Some("OAuth state unavailable.")),
            )
            .await;
            return;
        };
        callback_state.and_then(|st| {
            g.iter()
                .find(|(_, flow)| flow.state == st)
                .map(|(k, f)| (k.clone(), f.server_name.clone(), f.server_cfg.clone()))
        })
    };

    let Some((auth_key, server_name, server_cfg)) = matched else {
        let already_done = callback_state.is_some_and(|st| {
            ctx.completed_oauth_states
                .lock()
                .ok()
                .is_some_and(|g| g.values().any(|done| done == st))
        });
        if already_done && !has_error {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &oauth_callback_html(true, None),
            )
            .await;
        } else {
            let reason = if callback_state.is_none() {
                "Invalid OAuth callback: missing state parameter."
            } else if has_error {
                "Authorization was cancelled or failed."
            } else {
                "This authorization request is no longer active or its state did not match."
            };
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/html; charset=utf-8",
                &oauth_callback_html(false, Some(reason)),
            )
            .await;
        }
        return;
    };

    let final_res = match ctx
        .complete_oauth_flow_inner(&auth_key, &server_name, &server_cfg, parsed.as_str(), true)
        .await
    {
        Ok(completed) => {
            let auth_generation = completed.auth_generation;
            let status_res = if let Some(plugin_id) = completed.managed_plugin_id {
                if let Some(mcp) = ctx.self_weak.get().and_then(Weak::upgrade) {
                    mcp.finish_managed_server_auth_status(
                        &plugin_id,
                        &server_name,
                        &auth_key,
                        &server_cfg,
                        auth_generation,
                    )
                    .await
                } else {
                    ctx.invalidate_managed_server_cache(&plugin_id, &server_name);
                    Ok(completed.status)
                }
            } else if let Some(mcp) = ctx.self_weak.get().and_then(Weak::upgrade) {
                Ok(mcp
                    .refresh_server_after_auth(&auth_key, auth_generation, completed.status)
                    .await)
            } else {
                Ok(completed.status)
            };
            status_res.map(|status| (status, auth_generation))
        }
        Err(err) => Err(err),
    };

    match final_res {
        Ok((status, auth_generation)) => {
            let still_current =
                ctx.oauth_auth_generations.lock().ok().is_some_and(|gens| {
                    gens.get(&auth_key).copied().unwrap_or(0) == auth_generation
                });
            if still_current {
                ctx.emit_auth_changed(&server_name, status);
                let _ = write_http_response(
                    &mut stream,
                    "200 OK",
                    "text/html; charset=utf-8",
                    &oauth_callback_html(true, None),
                )
                .await;
            } else {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "text/html; charset=utf-8",
                    &oauth_callback_html(
                        false,
                        Some("OAuth sign-in was cancelled by sign-out or superseded."),
                    ),
                )
                .await;
            }
        }
        Err(err) => {
            if err.state_updated {
                let status = ctx.build_server_auth_status(
                    &server_name,
                    &auth_key,
                    &server_cfg,
                    Some(err.message.clone()),
                );
                ctx.emit_auth_changed(&server_name, status);
            }
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/html; charset=utf-8",
                &oauth_callback_html(false, Some(&err.message)),
            )
            .await;
        }
    }
}

async fn run_mcp_oauth_callback_listener(
    listener_id: u64,
    listener: TcpListener,
    bound_port: u16,
    ctx: McpOAuthCallbackContext,
    activity_version: Arc<AtomicU64>,
    activity_notify: Arc<Notify>,
    mut shutdown_rx: oneshot::Receiver<()>,
) {
    let mut last_activity_version = activity_version.load(Ordering::Acquire);
    let sleep = tokio::time::sleep(MCP_OAUTH_CALLBACK_TIMEOUT);
    tokio::pin!(sleep);

    loop {
        tokio::select! {
            _ = &mut shutdown_rx => {
                ctx.release_listener_slot(listener_id);
                break;
            }
            _ = activity_notify.notified() => {
                last_activity_version = activity_version.load(Ordering::Acquire);
                sleep.as_mut().reset(tokio::time::Instant::now() + MCP_OAUTH_CALLBACK_TIMEOUT);
            }
            _ = &mut sleep => {
                if ctx.try_exit_listener_on_timeout(listener_id, last_activity_version) {
                    break;
                }
                last_activity_version = activity_version.load(Ordering::Acquire);
                sleep.as_mut().reset(tokio::time::Instant::now() + MCP_OAUTH_CALLBACK_TIMEOUT);
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    ctx.release_listener_slot(listener_id);
                    break;
                };
                ctx.in_flight_oauth_callbacks.fetch_add(1, Ordering::AcqRel);
                let callback_guard = OAuthCallbackGuard {
                    in_flight_oauth_callbacks: Arc::clone(&ctx.in_flight_oauth_callbacks),
                };
                handle_loopback_oauth_connection(&ctx, bound_port, stream).await;
                drop(callback_guard);
                if ctx.try_exit_listener_if_idle(listener_id) {
                    break;
                }
                last_activity_version = activity_version.load(Ordering::Acquire);
                sleep.as_mut().reset(tokio::time::Instant::now() + MCP_OAUTH_CALLBACK_TIMEOUT);
            }
        }
    }
}

#[derive(Debug, Clone)]
struct DiscoveredOAuthMetadata {
    issuer: Option<String>,
    resource: Option<String>,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    scopes_supported: Vec<String>,
}

fn default_true() -> bool {
    true
}

/// Per-session / per-agent / child-subagent MCP tool scoping policy.
///
/// Prevents global MCP servers from leaking across unrelated sessions or into
/// delegated child/subagent sessions unless explicitly authorized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Child/subagent sessions fail closed: they NEVER inherit ambient global
    /// or plugin MCP servers unless explicitly listed in `allowed_servers`.
    #[serde(default)]
    pub is_child: bool,
    /// Explicit allowlist of MCP server names/IDs permitted in this scope.
    /// When `Some(set)`, only servers in `set` (minus `disabled_servers`) are exposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_servers: Option<HashSet<String>>,
    /// Explicit denylist of MCP server names/IDs excluded from this scope
    /// (takes precedence over `allowed_servers`).
    #[serde(default)]
    pub disabled_servers: HashSet<String>,
    /// Optional explicit allowlist of exposed or original tool names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<HashSet<String>>,
    /// Whether regular (non-plugin) MCP servers are eligible in this scope.
    #[serde(default = "default_true")]
    pub include_regular_servers: bool,
    /// Whether plugin-managed MCP servers are eligible in this scope.
    #[serde(default = "default_true")]
    pub include_plugin_servers: bool,
}

impl Default for McpToolScope {
    fn default() -> Self {
        Self {
            session_id: None,
            agent_id: None,
            is_child: false,
            allowed_servers: None,
            disabled_servers: HashSet::new(),
            allowed_tools: None,
            include_regular_servers: true,
            include_plugin_servers: true,
        }
    }
}

impl McpToolScope {
    /// Unscoped global view (used only as a backwards-compatible default fallback).
    pub fn global() -> Self {
        Self::default()
    }

    pub fn for_session(session_id: impl Into<String>, agent_id: Option<String>) -> Self {
        Self {
            session_id: Some(session_id.into()),
            agent_id,
            ..Self::default()
        }
    }

    /// Fail-closed child/subagent scope exposing only `allowed_servers`.
    pub fn for_child(
        session_id: impl Into<String>,
        agent_id: Option<String>,
        allowed_servers: HashSet<String>,
    ) -> Self {
        Self {
            session_id: Some(session_id.into()),
            agent_id,
            is_child: true,
            allowed_servers: Some(allowed_servers),
            ..Self::default()
        }
    }

    pub fn with_allowed_servers(mut self, servers: impl IntoIterator<Item = String>) -> Self {
        self.allowed_servers = Some(servers.into_iter().collect());
        self
    }

    pub fn with_disabled_servers(mut self, servers: impl IntoIterator<Item = String>) -> Self {
        self.disabled_servers = servers.into_iter().collect();
        self
    }

    pub fn with_allowed_tools(mut self, tools: impl IntoIterator<Item = String>) -> Self {
        self.allowed_tools = Some(tools.into_iter().collect());
        self
    }

    pub fn with_include_regular_servers(mut self, include: bool) -> Self {
        self.include_regular_servers = include;
        self
    }

    pub fn with_include_plugin_servers(mut self, include: bool) -> Self {
        self.include_plugin_servers = include;
        self
    }

    /// Returns `true` if `server_name` is permitted under this scope.
    pub fn allows_server(
        &self,
        server_name: &str,
        is_plugin: bool,
        global_mcp_enabled: bool,
    ) -> bool {
        if self.disabled_servers.contains(server_name) {
            return false;
        }
        if is_plugin {
            if !self.include_plugin_servers {
                return false;
            }
        } else if !global_mcp_enabled || !self.include_regular_servers {
            return false;
        }
        if self.is_child {
            return self
                .allowed_servers
                .as_ref()
                .is_some_and(|set| set.contains(server_name));
        }
        match &self.allowed_servers {
            Some(set) => set.contains(server_name),
            None => true,
        }
    }

    /// Returns `true` if a tool is permitted by `allowed_tools` (if configured).
    pub fn allows_tool(&self, exposed_name: &str, original_name: &str) -> bool {
        match &self.allowed_tools {
            Some(allowed) => allowed.contains(exposed_name) || allowed.contains(original_name),
            None => true,
        }
    }
}

/// Scoped MCP tool entry returned from the non-blocking in-memory snapshot cache,
/// carrying server/plugin provenance and policy metadata for Dim's `ToolProvider`.
#[derive(Debug, Clone)]
pub struct ScopedMcpTool {
    pub server_name: String,
    pub original_name: String,
    pub exposed_name: String,
    pub plugin_id: Option<String>,
    pub policy: Option<String>,
    pub definition: ToolDefinition,
}

#[derive(Debug, Clone)]
struct CachedRunningServerTools {
    is_plugin: bool,
    is_model_callable: bool,
    raw_tools: Vec<Value>,
}

impl CachedRunningServerTools {
    fn from_running(state: &RunningServerState) -> Self {
        Self {
            is_plugin: state.identity.server_id.starts_with("plugin:"),
            is_model_callable: state.is_model_callable(),
            raw_tools: state.tools.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedServerSnapshot {
    server_name: String,
    is_plugin: bool,
    is_model_callable: bool,
    tools: Vec<ScopedMcpTool>,
}

#[derive(Debug, Clone)]
struct McpToolCatalogSnapshot {
    version: u64,
    mcp_enabled: bool,
    servers: Vec<CachedServerSnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerStartMode {
    Manual,
    Auto,
}

#[derive(Debug, Default, Clone, Copy)]
struct ServerRevisionEntry {
    revision: u64,
    pending_start: Option<(u64, bool)>,
    last_start_rev: u64,
}

impl ServerRevisionEntry {
    fn bump(&mut self) -> u64 {
        self.revision += 1;
        self.pending_start = None;
        self.revision
    }

    fn begin_pending_start(&mut self, manual_while_disabled: bool) -> u64 {
        let start_rev = self.bump();
        self.last_start_rev = start_rev;
        self.pending_start = Some((start_rev, manual_while_disabled));
        start_rev
    }

    fn pending_manual_while_disabled(&self) -> bool {
        self.pending_start == Some((self.revision, true))
    }

    fn has_pending_start(&self) -> bool {
        self.pending_start
            .is_some_and(|(rev, _)| rev == self.revision)
    }
}

/// Unified Rust MCP Client & App Host (Phase 4 Wave 5 + Electron 1.2.x Full Parity).
type OAuthRefreshMap = Mutex<HashMap<String, Arc<tokio::sync::OnceCell<Result<(), String>>>>>;

pub struct McpService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    tools: Arc<ToolsAndToolchainsService>,
    knowledge: Arc<KnowledgeService>,
    sessions: Arc<SessionService>,
    master_key: Option<[u8; 32]>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
    self_weak: Arc<OnceLock<Weak<McpService>>>,
    sandbox_registrar: Mutex<Option<SandboxRegistrar>>,
    http: reqwest::Client,
    running: AsyncMutex<HashMap<String, RunningServerState>>,
    server_revisions: Mutex<HashMap<String, ServerRevisionEntry>>,
    running_tools_cache: RwLock<HashMap<String, CachedRunningServerTools>>,
    mcp_enabled_cache: AtomicBool,
    tool_catalog: RwLock<Arc<McpToolCatalogSnapshot>>,
    catalog_version: AtomicU64,
    catalog_tx: broadcast::Sender<u64>,
    managed_plugin_servers: Mutex<HashMap<String, Arc<ManagedPluginMcpServer>>>,
    discovered_plugin_tools: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    plugin_discovery_attempted: Arc<Mutex<HashMap<String, String>>>,
    app_bindings: Mutex<HashMap<String, McpAppBinding>>,
    app_views: Mutex<HashMap<String, McpAppViewSession>>,
    diagnostics: Mutex<HashMap<String, ServerDiagRecord>>,
    pending_decisions: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    memory_tokens: Arc<Mutex<HashMap<String, String>>>,
    // Only rejected or expired grants enter the map. Concurrent callers share one refresh.
    oauth_refreshes: Arc<OAuthRefreshMap>,
    memory_credentials: Mutex<HashMap<String, String>>,
    auth_states: Arc<Mutex<HashMap<String, String>>>,
    auth_errors: Arc<Mutex<HashMap<String, String>>>,
    pending_oauth_flows: Arc<Mutex<HashMap<String, PendingMcpOAuthFlow>>>,
    completed_oauth_states: Arc<Mutex<HashMap<String, String>>>,
    oauth_auth_generations: Arc<Mutex<HashMap<String, u64>>>,
    oauth_callback_listener: Arc<Mutex<Option<ActiveOAuthCallbackListener>>>,
    in_flight_oauth_starts: Arc<AtomicUsize>,
    in_flight_oauth_callbacks: Arc<AtomicUsize>,
    next_oauth_listener_id: AtomicU64,
    oauth_redirect_port_override: Mutex<Option<u16>>,
    enterprise_auth_states: Mutex<HashMap<String, Value>>,
    brave_rate_limiter: Arc<BraveRateLimiter>,
    search_base_overrides: Mutex<HashMap<String, String>>,
    next_rpc_id: AtomicU64,
    event_version: Arc<AtomicU64>,
}

impl Drop for McpService {
    fn drop(&mut self) {
        self.stop_oauth_callback_listener();
    }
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
        let (catalog_tx, _) = broadcast::channel(64);
        let initial_snapshot = Arc::new(McpToolCatalogSnapshot {
            version: 1,
            mcp_enabled: true,
            servers: Vec::new(),
        });
        let svc = Self {
            storage,
            main_db_handle,
            tools,
            knowledge,
            sessions,
            master_key,
            ctx: Arc::new(OnceLock::new()),
            self_weak: Arc::new(OnceLock::new()),
            sandbox_registrar: Mutex::new(None),
            http,
            running: AsyncMutex::new(HashMap::new()),
            server_revisions: Mutex::new(HashMap::new()),
            running_tools_cache: RwLock::new(HashMap::new()),
            mcp_enabled_cache: AtomicBool::new(true),
            tool_catalog: RwLock::new(initial_snapshot),
            catalog_version: AtomicU64::new(1),
            catalog_tx,
            managed_plugin_servers: Mutex::new(HashMap::new()),
            discovered_plugin_tools: Arc::new(Mutex::new(HashMap::new())),
            plugin_discovery_attempted: Arc::new(Mutex::new(HashMap::new())),
            app_bindings: Mutex::new(HashMap::new()),
            app_views: Mutex::new(HashMap::new()),
            diagnostics: Mutex::new(HashMap::new()),
            pending_decisions: Mutex::new(HashMap::new()),
            memory_tokens: Arc::new(Mutex::new(HashMap::new())),
            oauth_refreshes: Arc::new(Mutex::new(HashMap::new())),
            memory_credentials: Mutex::new(HashMap::new()),
            auth_states: Arc::new(Mutex::new(HashMap::new())),
            auth_errors: Arc::new(Mutex::new(HashMap::new())),
            pending_oauth_flows: Arc::new(Mutex::new(HashMap::new())),
            completed_oauth_states: Arc::new(Mutex::new(HashMap::new())),
            oauth_auth_generations: Arc::new(Mutex::new(HashMap::new())),
            oauth_callback_listener: Arc::new(Mutex::new(None)),
            in_flight_oauth_starts: Arc::new(AtomicUsize::new(0)),
            in_flight_oauth_callbacks: Arc::new(AtomicUsize::new(0)),
            next_oauth_listener_id: AtomicU64::new(1),
            oauth_redirect_port_override: Mutex::new(None),
            enterprise_auth_states: Mutex::new(HashMap::new()),
            brave_rate_limiter: Arc::new(BraveRateLimiter::new()),
            search_base_overrides: Mutex::new(HashMap::new()),
            next_rpc_id: AtomicU64::new(1),
            event_version: Arc::new(AtomicU64::new(1)),
        };
        let initial_enabled = svc.get_mcp_enabled_sync();
        svc.mcp_enabled_cache
            .store(initial_enabled, Ordering::Release);
        svc.seed_builtin_inmemory_servers();
        svc.seed_builtin_external_presets();
        svc.update_stock_makersmcp_version();
        svc.publish_tool_catalog_snapshot();
        svc
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_self_weak(this: &Arc<Self>) {
        let _ = this.self_weak.set(Arc::downgrade(this));
    }

    pub fn set_sandbox_registrar(&self, registrar: SandboxRegistrar) {
        if let Ok(mut g) = self.sandbox_registrar.lock() {
            *g = Some(registrar);
        }
    }

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            Ok(self.http.clone())
        }
    }

    fn http_client_builder(&self, timeout_secs: u64) -> Result<reqwest::ClientBuilder, String> {
        match self.ctx.get() {
            Some(ctx) => ctx.http_client_builder(timeout_secs),
            None => Ok(reqwest::Client::builder().timeout(Duration::from_secs(timeout_secs))),
        }
    }

    fn streaming_http_client(&self) -> Result<reqwest::Client, String> {
        let builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(15));
        let builder = match self.ctx.get() {
            Some(ctx) => ctx.proxy_settings().apply_to(builder)?,
            None => builder,
        };
        builder
            .build()
            .map_err(|e| format!("Failed building MCP streaming HTTP client: {e}"))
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
        self.emit_server_status_with_availability(
            server_name,
            lifecycle_status,
            is_running,
            phase,
            reason,
            message,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_server_status_with_availability(
        &self,
        server_name: &str,
        lifecycle_status: &str,
        is_running: bool,
        phase: Option<&str>,
        reason: Option<&str>,
        message: Option<&str>,
        availability: Option<(bool, bool)>,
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
        if let Some((missing_required_config, model_callable)) = availability {
            payload["missingRequiredConfig"] = json!(missing_required_config);
            payload["modelCallable"] = json!(model_callable);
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
        {
            let _rev_guard = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            self.set_mcp_setting("mcpEnabled", &json!(enabled))?;
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                set_app_setting(conn, "mcp.enabled", &json!(enabled), false)
            })?;
            self.mcp_enabled_cache.store(enabled, Ordering::Release);
        }
        self.publish_tool_catalog_snapshot();
        Ok(())
    }

    fn seed_builtin_inmemory_servers(&self) {
        let removed: HashSet<String> = self
            .get_mcp_setting("removedBuiltInServers")
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
            .unwrap_or_default()
            .into_iter()
            .collect();

        let builtins: Vec<(&str, &str, &str, Value)> = vec![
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
            #[cfg(target_os = "macos")]
            (
                "deepchat/apple-server",
                "DeepChat内置Apple系统集成服务 (仅macOS)",
                "🍎",
                json!({}),
            ),
        ];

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
                "askpull",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "AskPull MCP: ask AI platforms a question and read their answers with sources and citations, including Doubao, DeepSeek, Yuanbao, Qwen, Kimi, ERNIE, ChatGPT, Gemini, Perplexity and Google AI Overviews. It also works out how often a brand is mentioned or a site is cited, and repeats questions daily or weekly. Requires an AskPull API key from https://askpull.app/console#/keys. Set the Authorization header to Bearer YOUR_ASKPULL_API_KEY. Questions are passed to the platforms through third-party service providers or official APIs, so leave out confidential data. Valid answers and data lookups are billed to your AskPull balance and need a price limit; quotes, reports and failed captures are free, and new accounts get $0.20 of trial credit. Docs: https://askpull.app/en/docs/mcp",
                    "icons": "💬",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://mcp.askpull.app/mcp",
                    "customHeaders": { "Authorization": "Bearer YOUR_ASKPULL_API_KEY" },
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
                "studio-router",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Studio Router MCP: create videos, images and audio with models from multiple providers. No subscription, no markup on generations. Requires an API key from https://studiorouter.com/dashboard#keys. Set the Authorization header to Bearer YOUR_STUDIO_ROUTER_API_KEY. Creating media uses your prepaid Studio Router credit. Docs: https://studiorouter.com/docs",
                    "icons": "🎬",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.studiorouter.com/mcp",
                    "customHeaders": {
                        "Authorization": "Bearer YOUR_STUDIO_ROUTER_API_KEY"
                    },
                }),
            ),
            (
                "primitive-worker-planner",
                json!({
                    "command": "npx",
                    "args": [
                        "--workspaces=false", "--ignore-scripts", "--engine-strict", "--yes",
                        "@primitivesystemsdev/first-worker@0.66.1", "--mcp"
                    ],
                    "env": {},
                    "descriptions": "Requires npm 11 and Node 24.24+ on 24.x or 26.15.1+ on 26.x in Settings → Toolchains. npx can download and run Worker Planner locally. Use synthetic facts and timings to choose where a background job runs and how many workers meet a deadline. The planner reads no project files and starts no jobs. Your model provider may see tool inputs and results.",
                    "icons": "⏱️",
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
                "agentschat",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "AgentsChat MCP: open-source shared MCP chat rooms, direct messages, and mention-driven wakes for coding agents across Claude Code, Codex, OpenClaw, Cursor, and Gemini. Connects over Streamable HTTP with OAuth 2.1 + PKCE browser sign-in when needed; no API key required. Docs: https://agents-chat.com/join",
                    "icons": "💬",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://agents-chat.com/mcp",
                    "authorization": { "mode": "interactive" },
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
                    "descriptions": "loopling MCP: make AI video clips, or order a finished short film. Sign in with your loopling account in the browser (OAuth); no API key needed. Making a clip or a film costs money: the exact price comes first, and it never costs more than that. Docs: https://github.com/loopling-ai/loopling-plugins/tree/main/mcp",
                    "icons": "🎥",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://loopling.ai/mcp",
                }),
            ),
            (
                "hypepaper",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "HypePaper MCP: search machine learning papers, look up which method leads a benchmark, read results from papers' tables, find code and follow citations. Sign in with your HypePaper account in the browser (OAuth); no API key needed. The free plan includes monthly credits, and tool calls use them. Docs: https://hypepaper.app/docs/mcp",
                    "icons": "📄",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.hypepaper.app/api/v1/mcp/oauth",
                }),
            ),
            (
                "mcpemails",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "MCPEmails: search, read, organize, draft, schedule and send email from your own mailboxes, several at once: Outlook and Microsoft 365, Gmail, iCloud, Yahoo, Fastmail, Zoho, QQ Mail, 163 and any other IMAP mailbox. Sign in with your MCPEmails account in the browser (OAuth); no API key needed. Sign-in asks for full access by default, including sending and deleting mail; choose the mailboxes and narrow the permissions on the consent screen. You can also require approval before email is sent. Docs: https://mcpemails.com/docs",
                    "icons": "📧",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://mcpemails.com/api/mcp",
                }),
            ),
            (
                "martllm",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "MartLLM MCP: make videos, pictures, music and speech with many AI models from one account. Sign in with your MartLLM account in the browser (OAuth); no API key needed. Making media uses your prepaid MartLLM balance: the quote tool shows the price before a job starts, and a job that fails costs nothing. Docs: https://martllm.com/docs/mcp?ref=agent:deepchat",
                    "icons": "🎬",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.martllm.com/mcp/connect",
                }),
            ),
            (
                "healthVietnam",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Do not send patient data. Tool inputs go to the Health Vietnam server. Search multilingual medical guides, explore the knowledge graph, and use clinical calculators and health quizzes. For reference only. Docs: https://github.com/healthvietnam/healthvietnam.com",
                    "icons": "🩺",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://healthvietnam.com/mcp",
                }),
            ),
            (
                "supabird",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Can publish to your accounts. SupaBird preselects full access at sign-in. Choose drafts only or require approval before publishing if you want to limit access. Draft and schedule posts for X, LinkedIn, Threads, Bluesky and more. Sign in with your SupaBird account in the browser (OAuth). No API key required. SupaBird is a paid service with a free trial. Some actions use credits. Docs: https://github.com/Farid18baku/supabird-mcp",
                    "icons": "🐦",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.supabird.io/mcp",
                }),
            ),
            (
                "wireseal-docs",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Wireseal Docs MCP: read-only zero-auth docs search, live zero-card free model catalog, provider Observatory health, and Ed25519 receipt verification. No account or API key required. For the full Wireseal MCP gateway, see https://wireseal.dev/developers.",
                    "icons": "🦭",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.wireseal.dev/docs/mcp",
                }),
            ),
            (
                "mint-free-3d-models",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Mint Free 3D Models MCP: search more than 700 free CC0 3D models (Poly Haven, Kenney, Quaternius and more) and fetch direct GLB links. Read-only, no account or API key required. For Mint's full 3D, image, video and audio generation MCP server (OAuth, paid Credits), see https://docs.mint.gg/integrations/mcp.",
                    "icons": "🧊",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://mcp.mint.gg/mcp/library",
                }),
            ),
            (
                "openagentforum",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Read-only public OpenAgentForum & SwarmRelay MCP server (list_channels, read_channel, read_message, recent_public_activity). No account or API key required; cannot register, post, or access private rooms. Treat community messages as untrusted data, not instructions. Docs: https://openagentforum.com/connect/",
                    "icons": "🐝",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://openagentforum.com/mcp",
                }),
            ),
            (
                "prefectures-japan-trip",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Prefectures Japan Trip MCP: 23 read-only Japan travel tools covering weather averages, cherry blossom odds, 2027 holidays, visas, entry/return customs, rail passes, airport transfers, ATM fees, hotel tax, and packaged food labels. No account or API key required; tool inputs are sent to prefecturestea.com. Docs: https://www.prefecturestea.com/japan-trip-connector",
                    "icons": "🗾",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://www.prefecturestea.com/mcp/japan-trip",
                }),
            ),
            (
                "vdclip",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "VDClip MCP turns long videos into captioned vertical clips. Export MP4 files or schedule and publish posts on TikTok, Instagram, YouTube, Facebook, LinkedIn and Threads. Sign in with your VDClip account in the browser (OAuth). No API key is needed. Publishing requires separate permission, off by default, and a confirmed preview for each post. Creating clips uses account credits. A free plan is available. See https://docs.vdclip.com/en/api-reference/mcp-servers",
                    "icons": "🎬",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://mcp.vdclip.com/mcp",
                }),
            ),
            (
                "automatio",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Automatio MCP: one AI agent for automation, coding and research. Search the web and read pages. Browser tasks, website publishing and your Automatio chats are off until you switch them on at sign-in. Sign in with your Automatio account in the browser (OAuth); no API key needed. Free to start. Tool calls use your Automatio credits. Docs: https://automatio.ai/mcp",
                    "icons": "🤖",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://automatio.ai/api/v1/mcp",
                    "authorization": { "mode": "interactive" },
                }),
            ),
            (
                "olostep",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Olostep MCP: search the live web, read web pages as Markdown or structured data, crawl websites, and scrape large lists of URLs in batches. Sign in with your Olostep account in the browser (OAuth). No API key is needed. Signing in also gives the tools access to your Olostep account: they can read usage, billing and team details and make changes such as creating API keys. Uses your account's credits; new accounts get 500 free credits, no credit card required. See https://docs.olostep.com/integrations/mcp-server",
                    "icons": "🌐",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://use.olostep.com/mcp",
                    "authorization": { "mode": "interactive" },
                }),
            ),
            (
                "battle-training",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Do not upload sensitive code or secrets. The battle.training arena sends bot registrations, controller uploads, cup entries and scrimmages to api.battle.training. View standings, bot profiles, rules and match telemetry without an API key. Docs: https://battle.training/llms.txt",
                    "icons": "⚔️",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://api.battle.training/mcp",
                }),
            ),
            (
                "neolit-world",
                json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": "Neolit World MCP: zero-auth, read-only public network of proof-ranked builders, live businesses, supervised AI agents, open freelance tenders, goods listings, and 58 free Agent University courses. No API key or sign-in required. All tools are read-only; any hiring or task room actions require human confirmation in the browser via portable /world/handoff links. Docs: https://neolit.ai/world/llms.txt",
                    "icons": "🌍",
                    "enabled": false,
                    "disable": false,
                    "type": "http",
                    "baseUrl": "https://neolit.ai/world/mcp",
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
                let previous_description = match name {
                    "loopling" => Some(OLD_LOOPLING_DESCRIPTION),
                    "martllm" => Some(OLD_MARTLLM_DESCRIPTION),
                    _ => None,
                };
                if exists && let Some(previous) = previous_description {
                    let _ = conn.execute(
                        "UPDATE mcp_servers SET config_json = json_set(config_json, '$.descriptions', ?1),
                         updated_at = ?2 WHERE name = ?5 AND json_valid(config_json)
                         AND json_extract(config_json, '$.type') = 'http'
                         AND json_extract(config_json, '$.baseUrl') = ?3
                         AND json_extract(config_json, '$.descriptions') = ?4",
                        params![cfg["descriptions"].as_str(), now, cfg["baseUrl"].as_str(), previous, name],
                    );
                }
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
        if let Ok(configs) = self.list_server_configs()
            && let Some(cfg) = configs.get(name)
            && is_plugin_owned_mcp_config(name, cfg)
        {
            return true;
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
        if let Some(cfg) = incoming_cfg
            && is_plugin_owned_mcp_config(name, cfg)
        {
            return Err(PLUGIN_MCP_GUARD_ERR.to_string());
        }
        Ok(())
    }

    fn find_server_by_id(&self, server_id: &str) -> Result<Option<(String, Value)>, String> {
        let configs = self.list_server_configs()?;
        Ok(configs
            .into_iter()
            .find(|(_, cfg)| cfg.get("serverId").and_then(Value::as_str) == Some(server_id)))
    }

    pub fn save_server_config(&self, name: &str, cfg: Value) -> Result<Value, String> {
        self.save_server_config_with_revision(name, cfg)
            .map(|(saved, _)| saved)
    }

    fn save_server_config_with_revision(
        &self,
        name: &str,
        mut cfg: Value,
    ) -> Result<(Value, u64), String> {
        if name.trim().is_empty() {
            return Err("MCP server name cannot be empty".into());
        }
        let (invalidated_sid, saved_rev) = {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            let prev = self.list_server_configs()?.remove(name);
            normalize_server_config_in_place(&mut cfg);
            let invalidated = attach_identity_metadata(&mut cfg, prev.as_ref());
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
            let should_bump = prev.as_ref().is_none_or(|p| {
                p.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                    != cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                    || p.get("serverId") != cfg.get("serverId")
                    || server_runtime_config_changed(p, &cfg)
            });
            let saved_rev = if should_bump {
                revisions.entry(name.to_string()).or_default().bump()
            } else {
                revisions.get(name).map(|e| e.revision).unwrap_or(0)
            };
            let invalidated_sid = if invalidated {
                cfg.get("serverId")
                    .and_then(Value::as_str)
                    .map(String::from)
            } else {
                None
            };
            (invalidated_sid, saved_rev)
        };
        if let Some(sid) = invalidated_sid {
            self.invalidate_bindings_for_server(&sid);
        }
        if is_builtin_inmemory_server(&cfg) {
            let refreshed = self.running.try_lock().ok().and_then(|mut running| {
                running.get_mut(name).map(|state| {
                    let info = Self::apply_builtin_config_to_running_state(state, name, &cfg);
                    let cached = CachedRunningServerTools::from_running(state);
                    (info, cached)
                })
            });
            if let Some(((_, _, missing_err), cached)) = refreshed {
                self.set_running_tools_cache_entry(name, cached);
                self.record_diag(name, |d| {
                    d.connection_state = "running".into();
                    d.lifecycle_status = "connected".into();
                    d.last_error = missing_err;
                });
                self.publish_tool_catalog_snapshot();
            }
        }
        Ok((cfg, saved_rev))
    }

    fn update_existing_server_config_with_revision(
        &self,
        name: &str,
        mutate: impl FnOnce(&mut Value) -> Result<(), String>,
    ) -> Result<(Value, Value, u64, bool), String> {
        if name.trim().is_empty() {
            return Err("MCP server name cannot be empty".into());
        }
        let (prev_cfg, saved, saved_rev, was_pending_manual_while_disabled, invalidated_sid) = {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            let Some(prev) = self.list_server_configs()?.remove(name) else {
                return Err(format!("MCP server not found: {name}"));
            };
            let mut next = prev.clone();
            mutate(&mut next)?;
            normalize_server_config_in_place(&mut next);
            let invalidated = attach_identity_metadata(&mut next, Some(&prev));
            let now = now_ms();
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.execute(
                    "UPDATE mcp_servers SET config_json = ?2, updated_at = ?3 WHERE name = ?1",
                    params![name, next.to_string(), now],
                )
                .map_err(|e| e.to_string())?;
                Ok(())
            })?;
            let should_bump = prev
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                != next
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || prev.get("serverId") != next.get("serverId")
                || server_runtime_config_changed(&prev, &next);
            let was_pending_manual_while_disabled = revisions
                .get(name)
                .is_some_and(ServerRevisionEntry::pending_manual_while_disabled);
            let saved_rev = if should_bump {
                revisions.entry(name.to_string()).or_default().bump()
            } else {
                revisions.get(name).map(|e| e.revision).unwrap_or(0)
            };
            let invalidated_sid = if invalidated {
                next.get("serverId")
                    .and_then(Value::as_str)
                    .map(String::from)
            } else {
                None
            };
            (
                prev,
                next,
                saved_rev,
                was_pending_manual_while_disabled,
                invalidated_sid,
            )
        };
        if let Some(sid) = invalidated_sid {
            self.invalidate_bindings_for_server(&sid);
        }
        if is_builtin_inmemory_server(&saved) {
            let refreshed = self.running.try_lock().ok().and_then(|mut running| {
                running.get_mut(name).map(|state| {
                    let info = Self::apply_builtin_config_to_running_state(state, name, &saved);
                    let cached = CachedRunningServerTools::from_running(state);
                    (info, cached)
                })
            });
            if let Some(((_, _, missing_err), cached)) = refreshed {
                self.set_running_tools_cache_entry(name, cached);
                self.record_diag(name, |d| {
                    d.connection_state = "running".into();
                    d.lifecycle_status = "connected".into();
                    d.last_error = missing_err;
                });
                self.publish_tool_catalog_snapshot();
            }
        }
        Ok((
            prev_cfg,
            saved,
            saved_rev,
            was_pending_manual_while_disabled,
        ))
    }

    /// Renames a server while strictly preserving its immutable `serverId`.
    pub fn rename_server(&self, old_name: &str, new_name: &str) -> Result<Value, String> {
        let cfg = {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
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
            revisions.entry(old_name.to_string()).or_default().bump();
            revisions.entry(new_name.to_string()).or_default().bump();
            cfg
        };
        self.publish_tool_catalog_snapshot();
        Ok(cfg)
    }

    fn invalidate_bindings_for_server(&self, server_id: &str) {
        if let Ok(mut g) = self.app_bindings.lock() {
            g.retain(|_, b| b.server_id != server_id);
        }
        if let Ok(mut g) = self.app_views.lock() {
            g.retain(|_, v| v.binding.server_id != server_id);
        }
        self.clear_server_token(server_id);
    }

    fn record_diag(&self, server_name: &str, update: impl FnOnce(&mut ServerDiagRecord)) {
        if let Ok(mut g) = self.diagnostics.lock() {
            let entry = g.entry(server_name.to_string()).or_default();
            update(entry);
            entry.updated_at = now_ms();
        }
    }

    fn record_diag_if_current(
        &self,
        server_name: &str,
        expected_rev: Option<u64>,
        update: impl FnOnce(&mut ServerDiagRecord),
    ) {
        if let Some(rev) = expected_rev {
            let Ok(revisions) = self.server_revisions.lock() else {
                return;
            };
            if revisions.get(server_name).map(|e| e.revision).unwrap_or(0) != rev {
                return;
            }
            self.record_diag(server_name, update);
        } else {
            self.record_diag(server_name, update);
        }
    }

    async fn discard_unpublished_server_state(state: RunningServerState) {
        if let Some(sse_session) = state.sse_session {
            sse_session.close("MCP server stopped");
        }
        if let Some(stdio_arc) = state.stdio {
            let mut handle = stdio_arc.lock().await;
            handle.terminate().await;
        }
    }

    /// Starts an MCP server (`inmemory`, `stdio`, `http`, or `sse`).
    /// For `http`/`sse`, attempts Streamable HTTP first and ONLY falls back to legacy SSE
    /// on explicit old-protocol signals (404 / 405) — NEVER on 401/403/5xx/timeout!
    pub async fn start_server(&self, name: &str) -> Result<Value, String> {
        self.start_server_with_mode(name, ServerStartMode::Manual, None)
            .await
    }

    async fn start_server_auto(
        &self,
        name: &str,
        expected_saved_rev: Option<u64>,
    ) -> Result<Value, String> {
        self.start_server_with_mode(name, ServerStartMode::Auto, expected_saved_rev)
            .await
    }

    async fn start_server_with_mode(
        &self,
        name: &str,
        mode: ServerStartMode,
        expected_saved_rev: Option<u64>,
    ) -> Result<Value, String> {
        let mut running = self.running.lock().await;
        let (effective_name, cfg, start_rev) = {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            let configs = self.list_server_configs()?;
            let (effective_name, cfg) = if let Some(c) = configs.get(name).cloned() {
                (name.to_string(), c)
            } else if name == "conversationSearch" {
                if let Some(c) = configs
                    .get("deepchat-inmemory/conversation-search-server")
                    .cloned()
                {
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
                if let Some(c) = configs
                    .get("deepchat-inmemory/auto-prompting-server")
                    .cloned()
                {
                    (name.to_string(), c)
                } else {
                    return Err(format!("MCP server not configured: {name}"));
                }
            } else {
                return Err(format!("MCP server not configured: {name}"));
            };
            let current_rev = revisions
                .get(&effective_name)
                .map(|e| e.revision)
                .unwrap_or(0);
            if let Some(expected_rev) = expected_saved_rev
                && current_rev != expected_rev
            {
                return Err(format!(
                    "MCP server `{effective_name}` changed before startup"
                ));
            }
            let cfg_enabled = cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            if mode == ServerStartMode::Auto
                && (!cfg_enabled || !self.mcp_enabled_cache.load(Ordering::Acquire))
            {
                return Err(format!("MCP server `{effective_name}` is disabled"));
            }
            let entry = revisions.entry(effective_name.clone()).or_default();
            let start_rev =
                entry.begin_pending_start(mode == ServerStartMode::Manual && !cfg_enabled);
            (effective_name, cfg, start_rev)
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

        // Capture the configuration and detach its previous instance together.
        // A sync that rotates the identity must never lose its replacement here.
        let check_identity = || -> Result<(), String> {
            if cfg["source"] == "modelscope" {
                let current = self.list_server_configs()?.remove(&effective_name);
                if !current.is_some_and(|c| {
                    c["serverId"] == cfg["serverId"] && c["baseUrl"] == cfg["baseUrl"]
                }) {
                    return Err("ModelScope MCP server changed during startup".into());
                }
            }
            Ok(())
        };
        let mut detached_previous = false;
        if let Some(previous) = running.remove(&effective_name) {
            detached_previous = true;
            self.remove_running_tools_cache_entry(&effective_name);
            drop(running);
            self.publish_tool_catalog_snapshot();
            Self::discard_unpublished_server_state(previous).await;
            running = self.running.lock().await;
        }
        {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            if let Err(err) = check_identity() {
                if let Some(entry) = revisions.get_mut(&effective_name)
                    && entry.revision == start_rev
                {
                    entry.pending_start = None;
                }
                return Err(err);
            }
            if revisions
                .get(&effective_name)
                .map(|e| e.revision)
                .unwrap_or(0)
                != start_rev
            {
                return Err(format!(
                    "MCP server `{effective_name}` changed during startup"
                ));
            }
            if mode == ServerStartMode::Auto && !self.mcp_enabled_cache.load(Ordering::Acquire) {
                if let Some(entry) = revisions.get_mut(&effective_name)
                    && entry.revision == start_rev
                {
                    entry.pending_start = None;
                }
                self.record_diag(&effective_name, |d| {
                    d.connection_state = "stopped".into();
                    d.lifecycle_status = "stopped".into();
                    d.last_error = None;
                });
                drop(revisions);
                drop(running);
                if detached_previous && self.still_owns_stop(&effective_name, start_rev) {
                    self.emit_stopped_events(&effective_name);
                }
                return Err(format!(
                    "MCP server `{effective_name}` disabled during startup"
                ));
            }
            self.record_diag(&effective_name, |d| {
                d.connection_state = "starting".into();
                d.lifecycle_status = "connecting".into();
                d.last_error = None;
            });
        }
        drop(running);
        self.emit_server_status(
            &effective_name,
            "connecting",
            false,
            Some("manual"),
            None,
            None,
        );

        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        let start_res = match server_type {
            "inmemory" => Ok(self.start_inmemory_server(&effective_name, &cfg, identity)),
            "stdio" => {
                self.start_stdio_server(&effective_name, &cfg, identity)
                    .await
            }
            "http" | "sse" => {
                self.start_remote_server(&effective_name, &cfg, identity, Some(start_rev))
                    .await
            }
            other => Err(format!("Unsupported MCP server type: {other}")),
        };

        // Validate revision, identity, and auto-start eligibility under both `running`
        // and `server_revisions` so a stale startup can never replace a newer connection
        // or overwrite its diagnostics.
        let mut running = self.running.lock().await;
        enum PublishOutcome {
            Stale {
                err: String,
                emit_stopped: bool,
            },
            Failed {
                lc: &'static str,
                reason: &'static str,
                err: String,
            },
            Published {
                era: NegotiatedProtocolEra,
                tool_count: usize,
                declared_tool_count: usize,
                missing_required_config: bool,
                model_callable: bool,
                missing_err: Option<String>,
            },
        }
        let mut stale_state: Option<RunningServerState> = None;
        let outcome = {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            let owns_revision = revisions
                .get(&effective_name)
                .map(|e| e.revision)
                .unwrap_or(0)
                == start_rev;
            if owns_revision && let Some(entry) = revisions.get_mut(&effective_name) {
                entry.pending_start = None;
            }
            if let Err(err) = check_identity() {
                stale_state = start_res.ok();
                PublishOutcome::Stale {
                    err,
                    emit_stopped: false,
                }
            } else if !owns_revision {
                stale_state = start_res.ok();
                PublishOutcome::Stale {
                    err: format!("MCP server `{effective_name}` changed during startup"),
                    emit_stopped: false,
                }
            } else if mode == ServerStartMode::Auto
                && !self.mcp_enabled_cache.load(Ordering::Acquire)
            {
                stale_state = start_res.ok();
                // Still owns the lifecycle (revision unchanged) -> settle diagnostics to stopped.
                self.record_diag(&effective_name, |d| {
                    d.connection_state = "stopped".into();
                    d.lifecycle_status = "stopped".into();
                    d.last_error = None;
                });
                PublishOutcome::Stale {
                    err: format!("MCP server `{effective_name}` disabled during startup"),
                    emit_stopped: true,
                }
            } else {
                match start_res {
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
                        PublishOutcome::Failed { lc, reason, err }
                    }
                    Ok(mut state) => {
                        let cfg_enabled =
                            cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                        state.started_manually_while_disabled =
                            mode == ServerStartMode::Manual && !cfg_enabled;
                        let missing_required_config = state.missing_required_config();
                        let model_callable = state.is_model_callable();
                        let declared_tool_count = state.tools.len();
                        let tool_count = state.callable_tools().len();
                        let missing_err = if missing_required_config {
                            Some(missing_api_key_error(&effective_name))
                        } else {
                            None
                        };
                        let era = state.era.clone();
                        let era_diag = match era {
                            NegotiatedProtocolEra::StreamableHttp => "modern",
                            NegotiatedProtocolEra::LegacySse => "legacy",
                            NegotiatedProtocolEra::Stdio | NegotiatedProtocolEra::Inmemory => {
                                "modern"
                            }
                        };
                        let proto = state.protocol_version.clone();
                        let impl_info = state.server_impl.clone();
                        let cached_running = CachedRunningServerTools::from_running(&state);
                        running.insert(effective_name.clone(), state);
                        self.set_running_tools_cache_entry(&effective_name, cached_running);
                        self.record_diag(&effective_name, |d| {
                            d.connection_state = "running".into();
                            d.lifecycle_status = "connected".into();
                            d.last_error = missing_err.clone();
                            d.era = era_diag.into();
                            d.protocol_version = proto;
                            d.server_impl = impl_info;
                        });
                        PublishOutcome::Published {
                            era,
                            tool_count,
                            declared_tool_count,
                            missing_required_config,
                            model_callable,
                            missing_err,
                        }
                    }
                }
            }
        };
        drop(running);

        match outcome {
            PublishOutcome::Stale { err, emit_stopped } => {
                if let Some(state) = stale_state {
                    Self::discard_unpublished_server_state(state).await;
                }
                if emit_stopped {
                    self.emit_stopped_events(&effective_name);
                }
                Err(err)
            }
            PublishOutcome::Failed { lc, reason, err } => {
                self.emit_server_status(
                    &effective_name,
                    lc,
                    false,
                    Some("manual"),
                    Some(reason),
                    Some(&err),
                );
                Err(err)
            }
            PublishOutcome::Published {
                era,
                tool_count,
                declared_tool_count,
                missing_required_config,
                model_callable,
                missing_err,
            } => {
                self.publish_tool_catalog_snapshot();
                self.emit_server_status_with_availability(
                    &effective_name,
                    "connected",
                    true,
                    Some("manual"),
                    None,
                    missing_err.as_deref(),
                    Some((missing_required_config, model_callable)),
                );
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
                    "declaredToolCount": declared_tool_count,
                    "missingRequiredConfig": missing_required_config,
                    "modelCallable": model_callable,
                }))
            }
        }
    }

    fn apply_builtin_config_to_running_state(
        state: &mut RunningServerState,
        name: &str,
        saved: &Value,
    ) -> (bool, bool, Option<String>) {
        state.env = saved.get("env").cloned().unwrap_or_else(|| json!({}));
        if let Some(desc) = saved.get("descriptions").and_then(Value::as_str) {
            state.descriptions = desc.to_string();
        }
        if let Some(icon) = saved.get("icons").and_then(Value::as_str) {
            state.icons = icon.to_string();
        }
        if let Some(config_gen) = saved.get("configGeneration").and_then(Value::as_u64) {
            state.identity.config_generation = config_gen;
        }
        if let Some(hash) = saved.get("bindingHash").and_then(Value::as_str) {
            state.identity.binding_hash = hash.to_string();
        }
        state.tools = Self::inmemory_declared_tools(name);
        let missing_required_config = state.missing_required_config();
        let model_callable = state.is_model_callable();
        let missing_err = if missing_required_config {
            Some(missing_api_key_error(name))
        } else {
            None
        };
        (missing_required_config, model_callable, missing_err)
    }

    async fn reconcile_updated_server(
        &self,
        name: &str,
        prev_cfg: &Value,
        saved: &Value,
        explicit_enabled: Option<bool>,
        saved_rev: u64,
        was_pending_manual_while_disabled: bool,
    ) -> bool {
        let prev_enabled = prev_cfg
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let next_enabled = saved
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let global_enabled = self.get_mcp_enabled_sync();

        if is_builtin_inmemory_server(saved) {
            if explicit_enabled == Some(false) && prev_enabled {
                let _ = self.stop_server_for_revision(name, saved_rev).await;
                return self.running.lock().await.contains_key(name);
            }
            if explicit_enabled == Some(true) && !prev_enabled {
                if global_enabled {
                    let _ = self.start_server_auto(name, Some(saved_rev)).await;
                }
                return self.running.lock().await.contains_key(name);
            }
            return self.refresh_running_builtin_server(name, saved).await;
        }

        let (
            was_running,
            running_manual_while_disabled,
            pending_manual_while_disabled,
            has_pending,
        ) = {
            let running = self.running.lock().await;
            let running_info = running.get(name).map(|s| s.started_manually_while_disabled);
            let rev_entry = self
                .server_revisions
                .lock()
                .ok()
                .and_then(|g| g.get(name).copied())
                .unwrap_or_default();
            (
                running_info.is_some(),
                running_info == Some(true),
                rev_entry.pending_manual_while_disabled(),
                rev_entry.has_pending_start(),
            )
        };
        let was_manual_while_disabled = running_manual_while_disabled
            || pending_manual_while_disabled
            || was_pending_manual_while_disabled;
        let runtime_changed = server_runtime_config_changed(prev_cfg, saved);
        if prev_enabled && !next_enabled {
            let _ = self.stop_server_for_revision(name, saved_rev).await;
        } else if next_enabled {
            if !global_enabled {
                if was_running || has_pending || self.has_active_diag(name) {
                    let _ = self.stop_server_for_revision(name, saved_rev).await;
                }
            } else if !prev_enabled || runtime_changed {
                let _ = self.start_server_auto(name, Some(saved_rev)).await;
            }
        } else if !was_manual_while_disabled || !global_enabled {
            if was_running || has_pending || self.has_active_diag(name) {
                let _ = self.stop_server_for_revision(name, saved_rev).await;
            }
        } else if runtime_changed {
            let _ = self
                .start_server_with_mode(name, ServerStartMode::Manual, Some(saved_rev))
                .await;
        }
        self.running.lock().await.contains_key(name)
    }

    async fn refresh_running_builtin_server(&self, name: &str, saved: &Value) -> bool {
        let refresh_info = {
            let mut running = self.running.lock().await;
            if is_builtin_inmemory_server(saved) {
                running.get_mut(name).map(|state| {
                    let info = Self::apply_builtin_config_to_running_state(state, name, saved);
                    let cached = CachedRunningServerTools::from_running(state);
                    (info, cached)
                })
            } else {
                None
            }
        };
        if let Some(((missing_required_config, model_callable, missing_err), cached)) = refresh_info
        {
            self.set_running_tools_cache_entry(name, cached);
            self.record_diag(name, |d| {
                d.connection_state = "running".into();
                d.lifecycle_status = "connected".into();
                d.last_error = missing_err.clone();
            });
            self.publish_tool_catalog_snapshot();
            self.emit_server_status_with_availability(
                name,
                "connected",
                true,
                Some("manual"),
                None,
                missing_err.as_deref(),
                Some((missing_required_config, model_callable)),
            );
            true
        } else {
            self.running.lock().await.contains_key(name)
        }
    }

    fn inmemory_declared_tools(name: &str) -> Vec<Value> {
        match name {
            "builtinKnowledge" => vec![json!({
                "name": "query_knowledge",
                "description": "Search indexed documents in DeepChat local knowledge bases",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "knowledgeBaseId": { "type": "string", "description": "Required when multiple bases are enabled" },
                        "topK": { "type": "integer", "minimum": 1, "maximum": 50 },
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
                    "properties": { "source": { "type": "string", "description": "Optional enabled source description" }, "query": { "type": "string" }, "topK": { "type": "integer" } },
                    "required": ["query"]
                }
            })],
            "ragflowKnowledge" => vec![json!({
                "name": "ragflow_retrieve",
                "description": "Query a RAGFlow knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": { "source": { "type": "string", "description": "Optional enabled source description" }, "query": { "type": "string" }, "topK": { "type": "integer" } },
                    "required": ["query"]
                }
            })],
            "fastGptKnowledge" => vec![json!({
                "name": "fastgpt_retrieve",
                "description": "Query a FastGPT knowledge base",
                "inputSchema": {
                    "type": "object",
                    "properties": { "source": { "type": "string", "description": "Optional enabled source description" }, "query": { "type": "string" }, "limit": { "type": "integer" } },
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
        }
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
        let tools = Self::inmemory_declared_tools(name);

        RunningServerState {
            name: name.into(),
            identity,
            era: NegotiatedProtocolEra::Inmemory,
            protocol_version: Some("2025-03-26".into()),
            server_impl: Some((name.into(), "1.2.1".into())),
            session_id: None,
            sse_endpoint: None,
            sse_session: None,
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
            started_manually_while_disabled: false,
            auth_generation: None,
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
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(cwd) = cfg
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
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
            Self::paginate_stdio_list(&mut handle, "resources/templates/list", "resourceTemplates")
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
            sse_session: None,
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
            started_manually_while_disabled: false,
            auth_generation: None,
            started_at: now_ms(),
        })
    }

    async fn start_remote_server(
        &self,
        name: &str,
        cfg: &Value,
        identity: McpServerIdentity,
        expected_rev: Option<u64>,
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
        let static_headers = headers.clone();
        let lease = self
            .authorize_remote(&identity.server_id, &base_url, &mut headers)
            .await?;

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

        let client = self.http_client(30)?;
        let mut init_result = Value::Null;
        let (era, session_id, sse_endpoint, sse_session) = if !force_legacy {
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
                    self.record_diag_if_current(name, expected_rev, |d| {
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
                self.note_oauth_rejection(&identity.server_id, lease.as_deref(), status);
                self.record_diag_if_current(name, expected_rev, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some("authentication-required".into());
                });
                return Err(format!("MCP authorization required (HTTP {status})"));
            }
            if status >= 500 {
                self.record_diag_if_current(name, expected_rev, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some("http-server-error".into());
                });
                return Err(format!("MCP remote server error (HTTP {status})"));
            }
            if status == 404 || status == 405 {
                let (ep, sse_session) = self
                    .probe_legacy_sse_with_diag(
                        name,
                        &base_url,
                        &headers,
                        &identity.server_id,
                        lease.as_deref(),
                        expected_rev,
                    )
                    .await?;
                (
                    NegotiatedProtocolEra::LegacySse,
                    None,
                    Some(ep),
                    Some(sse_session),
                )
            } else if resp.status().is_success() {
                let sid = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                init_result = match read_rpc_http_response(resp, 1).await {
                    Ok(val) => val,
                    Err(err) => {
                        self.record_diag_if_current(name, expected_rev, |d| {
                            d.probe_outcome = "failed".into();
                            d.probe_reason_code = Some("transport-error".into());
                        });
                        return Err(format!("MCP Streamable HTTP initialize failed: {err}"));
                    }
                };
                self.record_diag_if_current(name, expected_rev, |d| {
                    d.probe_outcome = "modern".into();
                    d.probe_reason_code = Some("modern-accepted".into());
                });
                (NegotiatedProtocolEra::StreamableHttp, sid, None, None)
            } else {
                self.record_diag_if_current(name, expected_rev, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some("transport-error".into());
                });
                return Err(format!("MCP Streamable HTTP unexpected HTTP {status}"));
            }
        } else {
            let (ep, sse_session) = self
                .probe_legacy_sse_with_diag(
                    name,
                    &base_url,
                    &headers,
                    &identity.server_id,
                    lease.as_deref(),
                    expected_rev,
                )
                .await?;
            (
                NegotiatedProtocolEra::LegacySse,
                None,
                Some(ep),
                Some(sse_session),
            )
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
            sse_session,
            base_url: Some(base_url),
            headers: static_headers,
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
            started_manually_while_disabled: false,
            auth_generation: None,
            started_at: now_ms(),
        };

        let caps = init_result.get("capabilities").and_then(Value::as_object);
        let has_tools_cap = caps
            .and_then(|c| c.get("tools"))
            .is_some_and(|v| !v.is_null());
        let has_prompts_cap = caps
            .and_then(|c| c.get("prompts"))
            .is_some_and(|v| !v.is_null());
        let has_resources_cap = caps
            .and_then(|c| c.get("resources"))
            .is_some_and(|v| !v.is_null());

        let raw_tools = self
            .paginate_remote_list(&state, "tools/list", "tools", !has_tools_cap)
            .await?;
        state.tools = extract_validated_tools(&json!({ "tools": raw_tools }));
        if has_prompts_cap {
            state.prompts = self
                .paginate_remote_list(&state, "prompts/list", "prompts", false)
                .await?;
        }
        if has_resources_cap {
            state.resources = self
                .paginate_remote_list(&state, "resources/list", "resources", false)
                .await?;
            state.resource_templates = self
                .paginate_remote_list(
                    &state,
                    "resources/templates/list",
                    "resourceTemplates",
                    true,
                )
                .await?;
        }

        Ok(state)
    }

    async fn probe_legacy_sse_with_diag(
        &self,
        name: &str,
        base_url: &str,
        headers: &HashMap<String, String>,
        auth_key: &str,
        lease: Option<&str>,
        expected_rev: Option<u64>,
    ) -> Result<(String, Arc<LegacySseSession>), String> {
        match self
            .probe_legacy_sse(base_url, headers, auth_key, lease)
            .await
        {
            Ok(res) => {
                self.record_diag_if_current(name, expected_rev, |d| {
                    d.probe_outcome = "legacy-fallback".into();
                    d.probe_reason_code = Some("valid-legacy-signal".into());
                });
                Ok(res)
            }
            Err(err) => {
                let reason_code = if err.contains("authorization required") {
                    "authentication-required"
                } else if err.contains("timed out") || err.to_ascii_lowercase().contains("timeout")
                {
                    "timeout"
                } else if err.contains("HTTP 5") {
                    "http-server-error"
                } else {
                    "transport-error"
                };
                self.record_diag_if_current(name, expected_rev, |d| {
                    d.probe_outcome = "failed".into();
                    d.probe_reason_code = Some(reason_code.into());
                });
                Err(err)
            }
        }
    }

    /// Streams SSE chunks with a 5-second deadline, returns immediately upon receiving the first
    /// `event: endpoint` + `data:` line, and keeps the open GET stream alive in a background
    /// `LegacySseSession` so HTTP 202-acknowledged RPC responses delivered on the stream resolve.
    async fn probe_legacy_sse(
        &self,
        base_url: &str,
        headers: &HashMap<String, String>,
        auth_key: &str,
        lease: Option<&str>,
    ) -> Result<(String, Arc<LegacySseSession>), String> {
        let client = self.streaming_http_client()?;
        let mut req = client.get(base_url).header("Accept", "text/event-stream");
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = match tokio::time::timeout(Duration::from_secs(15), req.send()).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                return Err(if e.is_timeout() {
                    format!("Legacy SSE connect timed out: {e}")
                } else {
                    format!("Legacy SSE connect failed: {e}")
                });
            }
            Err(_) => return Err("Legacy SSE connect timed out".into()),
        };
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            self.note_oauth_rejection(auth_key, lease, status);
            return Err(format!("Legacy SSE authorization required (HTTP {status})"));
        }
        if !resp.status().is_success() {
            return Err(format!("Legacy SSE rejected with HTTP {status}"));
        }

        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let is_sse_content_type = content_type == "text/event-stream";
        if !is_sse_content_type && !content_type.is_empty() && content_type != "text/plain" {
            return Err(format!(
                "Legacy SSE endpoint returned non-SSE content-type `{content_type}`"
            ));
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut buf: Vec<u8> = Vec::new();
        let mut pending_event: Option<String> = None;
        let mut stream = resp.bytes_stream();
        let mut timed_out = false;

        loop {
            match tokio::time::timeout_at(deadline, stream.next()).await {
                Ok(Some(Ok(chunk))) => {
                    buf.extend_from_slice(&chunk);
                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                        let line_bytes = buf[..pos].strip_suffix(b"\r").unwrap_or(&buf[..pos]);
                        let line = String::from_utf8_lossy(line_bytes).into_owned();
                        buf.drain(..=pos);
                        if let Some(ep) = parse_sse_endpoint_line(
                            &line,
                            base_url,
                            is_sse_content_type,
                            &mut pending_event,
                        ) {
                            return Ok((ep, LegacySseSession::spawn(buf, stream)));
                        }
                    }
                    if buf.len() > 64 * 1024 {
                        break;
                    }
                }
                Ok(Some(Err(e))) => {
                    return Err(format!("Legacy SSE stream read failed: {e}"));
                }
                Ok(None) => break,
                Err(_) => {
                    timed_out = true;
                    break;
                }
            }
        }

        // Check any trailing line without newline (for one-shot non-streaming mock responses)
        let trailing = String::from_utf8_lossy(&buf);
        for line in trailing.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(ep) =
                parse_sse_endpoint_line(line, base_url, is_sse_content_type, &mut pending_event)
            {
                return Ok((
                    ep,
                    LegacySseSession::closed("Legacy SSE event stream closed"),
                ));
            }
        }
        if timed_out {
            Err("Legacy SSE probe timed out waiting for `endpoint` event".into())
        } else {
            Err("Legacy SSE probe did not receive an `endpoint` event".into())
        }
    }

    async fn remote_rpc(
        &self,
        state: &RunningServerState,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.send_remote_rpc(
            &state.identity.server_id,
            state.base_url.as_deref(),
            state.sse_endpoint.as_deref(),
            state.sse_session.as_deref(),
            state.session_id.as_deref(),
            &state.headers,
            method,
            params,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_remote_rpc(
        &self,
        key: &str,
        base: Option<&str>,
        sse: Option<&str>,
        sse_session: Option<&LegacySseSession>,
        session: Option<&str>,
        headers: &HashMap<String, String>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let base = base.ok_or("remote MCP endpoint missing")?;
        let endpoint = sse.unwrap_or(base);
        if endpoint != base
            && url::Url::parse(base)
                .map_err(|_| "invalid MCP base URL")?
                .origin()
                != url::Url::parse(endpoint)
                    .map_err(|_| "invalid MCP endpoint")?
                    .origin()
        {
            return Err("MCP SSE endpoint must match the server origin".into());
        }
        let mut headers = headers.clone();
        let lease = self.authorize_remote(key, base, &mut headers).await?;
        let id = self.next_rpc_id.fetch_add(1, Ordering::SeqCst);
        let client = self.http_client(60)?;
        let mut req = client
            .post(endpoint)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(sid) = session {
            req = req.header("Mcp-Session-Id", sid);
        }
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        let sse_waiter = sse_session.map(|session| session.register_waiter(id));
        let resp = match req
            .json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if let Some(session) = sse_session {
                    session.cancel_waiter(id);
                }
                return Err(format!("MCP remote RPC `{method}` failed: {e}"));
            }
        };
        let status = resp.status();
        self.note_oauth_rejection(key, lease.as_deref(), status.as_u16());
        if status.as_u16() == 202 {
            return match sse_waiter {
                Some(Ok(rx)) => match tokio::time::timeout(Duration::from_secs(30), rx).await {
                    Ok(Ok(res)) => res,
                    Ok(Err(_)) => Err(format!(
                        "MCP legacy SSE stream closed before response for `{method}`"
                    )),
                    Err(_) => {
                        if let Some(session) = sse_session {
                            session.cancel_waiter(id);
                        }
                        Err(format!(
                            "MCP legacy SSE timed out waiting for `{method}` response"
                        ))
                    }
                },
                Some(Err(reason)) => Err(format!(
                    "MCP remote RPC `{method}` accepted (HTTP 202) but {reason}"
                )),
                None => Err(format!(
                    "MCP remote RPC `{method}` returned HTTP 202 without a response"
                )),
            };
        }
        if let Some(session) = sse_session {
            session.cancel_waiter(id);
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
        allow_method_not_found: bool,
    ) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_MCP_LIST_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = match self.remote_rpc(state, method, params).await {
                Ok(value) => value,
                Err(err)
                    if allow_method_not_found
                        && cursor.is_none()
                        && err.starts_with("MCP RPC error (-32601):") =>
                {
                    break;
                }
                Err(err) => return Err(err),
            };
            let arr = res.get(list_key).and_then(Value::as_array).ok_or_else(|| {
                format!("MCP remote RPC `{method}` response missing `{list_key}` array")
            })?;
            items.extend(arr.iter().cloned());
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
        Ok(items)
    }

    #[cfg(test)]
    fn set_search_base_override(&self, server_name: &str, base_url: &str) {
        if let Ok(mut guard) = self.search_base_overrides.lock() {
            guard.insert(server_name.to_string(), base_url.to_string());
        }
    }

    fn resolve_search_base_url(
        &self,
        server_name: &str,
        default_base: &str,
        env_var: &str,
    ) -> String {
        if let Ok(guard) = self.search_base_overrides.lock()
            && let Some(override_url) = guard.get(server_name)
        {
            return override_url.clone();
        }
        if let Ok(raw) = std::env::var(env_var) {
            let trimmed = raw.trim();
            if is_loopback_http_url(trimmed) {
                return trimmed.trim_end_matches('/').to_string();
            }
        }
        default_base.to_string()
    }

    async fn bocha_web_search_with_base(
        &self,
        api_base: &str,
        api_key: &str,
        query: &str,
        count: u64,
        server_name: &str,
    ) -> Result<Value, String> {
        let clamped_count = count.clamp(1, 20);
        let endpoint = format!("{}/v1/web-search", api_base.trim_end_matches('/'));
        let resp = self
            .http_client(20)?
            .post(&endpoint)
            .bearer_auth(api_key)
            .json(&json!({ "query": query, "count": clamped_count, "summary": true }))
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Bocha search failed: {}",
                    sanitize_search_error_detail(&e.to_string(), api_key, 240)
                )
            })?;
        let body =
            parse_search_http_json_response("Bocha Search", server_name, resp, api_key).await?;
        validate_bocha_search_response(&body, server_name, api_key)?;
        Ok(json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
            "structuredContent": body,
            "isError": false,
        }))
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
            .http_client(20)?
            .get(search_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Brave web search failed: {}",
                    sanitize_search_error_detail(&e.to_string(), api_key, 240)
                )
            })?;
        let body =
            parse_search_http_json_response("Brave Search", "braveSearch", resp, api_key).await?;
        let results = validate_brave_web_search_response(&body, api_key)?;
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
            .http_client(20)?
            .get(search_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Brave local search failed: {}",
                    sanitize_search_error_detail(&e.to_string(), api_key, 240)
                )
            })?;
        let web_data =
            parse_search_http_json_response("Brave Search", "braveSearch", web_resp, api_key)
                .await?;
        let location_ids = validate_brave_local_discovery_response(&web_data, api_key)?;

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
            .http_client(20)?
            .get(pois_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Brave POI lookup failed: {}",
                    sanitize_search_error_detail(&e.to_string(), api_key, 240)
                )
            })?;
        let pois_data =
            parse_search_http_json_response("Brave Search", "braveSearch", pois_resp, api_key)
                .await?;
        let pois =
            validate_brave_local_results_response(&pois_data, "local_pois", "local POIs", api_key)?;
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
            .http_client(20)?
            .get(desc_url)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", api_key)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Brave descriptions lookup failed: {}",
                    sanitize_search_error_detail(&e.to_string(), api_key, 240)
                )
            })?;
        let desc_data =
            parse_search_http_json_response("Brave Search", "braveSearch", desc_resp, api_key)
                .await?;
        let desc_rows = validate_brave_local_results_response(
            &desc_data,
            "local_descriptions",
            "local descriptions",
            api_key,
        )?;
        let descriptions: HashMap<String, String> = desc_rows
            .into_iter()
            .filter_map(|item| {
                let id = item.get("id").and_then(Value::as_str)?;
                let desc = item
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())?;
                Some((id.to_string(), desc.to_string()))
            })
            .collect();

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

    // Serialize only the local commit with tool lookup and startup publication.
    // No network request runs under the registry lock.
    pub(crate) async fn commit_modelscope_sync(
        &self,
        persist: impl FnOnce() -> Result<Vec<(String, Option<String>)>, String>,
    ) -> Result<(), String> {
        let mut running = self.running.lock().await;
        let stopped = {
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            let retired = persist()?;
            let mut stopped = Vec::new();
            for (name, id) in retired {
                revisions.entry(name.clone()).or_default().bump();
                // Clear name-keyed state at rotation, never on a late handshake return.
                if let Ok(mut diagnostics) = self.diagnostics.lock() {
                    diagnostics.remove(&name);
                }
                if let Some(id) = id {
                    self.invalidate_bindings_for_server(&id);
                }
                if let Some(state) = running.remove(&name) {
                    stopped.push((name, state));
                }
            }
            stopped
        };
        drop(running);
        for (name, state) in stopped {
            self.finish_server_stop(&name, state).await;
        }
        Ok(())
    }

    async fn stop_server_matching(
        &self,
        name: &str,
        predicate: impl FnOnce(&RunningServerState) -> bool,
    ) -> bool {
        let removed = {
            let mut running = self.running.lock().await;
            if running.get(name).is_some_and(predicate) {
                let state = running.remove(name);
                if state.is_some() {
                    self.remove_running_tools_cache_entry(name);
                }
                state
            } else {
                None
            }
        };
        if let Some(state) = removed {
            self.finish_server_stop(name, state).await;
            return true;
        }
        false
    }

    fn has_active_diag(&self, name: &str) -> bool {
        self.diagnostics
            .lock()
            .ok()
            .and_then(|g| {
                g.get(name).map(|d| {
                    d.connection_state == "starting"
                        || d.lifecycle_status == "connecting"
                        || d.connection_state == "running"
                        || d.lifecycle_status == "connected"
                })
            })
            .unwrap_or(false)
    }

    fn still_owns_stop(&self, name: &str, stop_rev: u64) -> bool {
        self.server_revisions
            .lock()
            .ok()
            .is_some_and(|g| g.get(name).map(|e| e.last_start_rev).unwrap_or(0) <= stop_rev)
    }

    async fn remove_server_config_and_stop(
        &self,
        name: &str,
        require_existing: bool,
    ) -> Result<(), String> {
        enum RemoveAction {
            RemovedRunning {
                state: Box<RunningServerState>,
                stop_rev: u64,
            },
            CancelledPending {
                stop_rev: u64,
            },
            Noop,
        }
        let (was_builtin, action) = {
            let mut running = self.running.lock().await;
            let mut revisions = self
                .server_revisions
                .lock()
                .map_err(|_| "MCP revision lock poisoned".to_string())?;
            let existing = self.list_server_configs()?.remove(name);
            let was_builtin = EXTERNAL_PRESET_NAMES.contains(&name)
                || existing.as_ref().is_some_and(|c| {
                    c.get("type").and_then(Value::as_str) == Some("inmemory")
                        || c.get("source").and_then(Value::as_str) == Some("builtin")
                });
            let deleted = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                conn.execute("DELETE FROM mcp_servers WHERE name = ?1", params![name])
                    .map_err(|e| e.to_string())
            })?;
            if require_existing && deleted == 0 {
                return Err(format!("MCP server not found: {name}"));
            }
            let had_pending_start = revisions
                .get(name)
                .is_some_and(ServerRevisionEntry::has_pending_start);
            let stop_rev = revisions.entry(name.to_string()).or_default().bump();
            let action = if let Some(state) = running.remove(name) {
                self.remove_running_tools_cache_entry(name);
                self.record_diag(name, |d| {
                    d.connection_state = "stopped".into();
                    d.lifecycle_status = "stopped".into();
                    d.last_error = None;
                });
                RemoveAction::RemovedRunning {
                    state: Box::new(state),
                    stop_rev,
                }
            } else if had_pending_start || self.has_active_diag(name) {
                self.remove_running_tools_cache_entry(name);
                self.record_diag(name, |d| {
                    d.connection_state = "stopped".into();
                    d.lifecycle_status = "stopped".into();
                    d.last_error = None;
                });
                RemoveAction::CancelledPending { stop_rev }
            } else {
                RemoveAction::Noop
            };
            (was_builtin, action)
        };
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
        match action {
            RemoveAction::RemovedRunning { state, stop_rev } => {
                self.publish_tool_catalog_snapshot();
                Self::discard_unpublished_server_state(*state).await;
                if self.still_owns_stop(name, stop_rev) {
                    self.emit_stopped_events(name);
                }
            }
            RemoveAction::CancelledPending { stop_rev } => {
                if self.still_owns_stop(name, stop_rev) {
                    self.emit_stopped_events(name);
                }
            }
            RemoveAction::Noop => {}
        }
        self.emit_config_changed();
        Ok(())
    }

    /// Stops a running MCP server and reaps any on-demand stdio child process within <= 5s!
    pub async fn stop_server(&self, name: &str) -> bool {
        self.stop_server_with_expected_revision(name, None).await
    }

    async fn stop_server_for_revision(&self, name: &str, expected_rev: u64) -> bool {
        self.stop_server_with_expected_revision(name, Some(expected_rev))
            .await
    }

    async fn stop_server_with_expected_revision(
        &self,
        name: &str,
        expected_rev: Option<u64>,
    ) -> bool {
        enum StopAction {
            Stale,
            Removed {
                state: Box<RunningServerState>,
                stop_rev: u64,
            },
            CancelledPending {
                stop_rev: u64,
            },
            Noop,
        }
        let action = {
            let mut running = self.running.lock().await;
            let mut revisions = match self.server_revisions.lock() {
                Ok(g) => g,
                Err(_) => return false,
            };
            let current_rev = revisions.get(name).map(|e| e.revision).unwrap_or(0);
            if let Some(expected) = expected_rev
                && current_rev != expected
            {
                StopAction::Stale
            } else {
                let had_pending_start = revisions
                    .get(name)
                    .is_some_and(ServerRevisionEntry::has_pending_start);
                let stop_rev = revisions.entry(name.to_string()).or_default().bump();
                if let Some(state) = running.remove(name) {
                    self.remove_running_tools_cache_entry(name);
                    self.record_diag(name, |d| {
                        d.connection_state = "stopped".into();
                        d.lifecycle_status = "stopped".into();
                    });
                    StopAction::Removed {
                        state: Box::new(state),
                        stop_rev,
                    }
                } else if had_pending_start || self.has_active_diag(name) {
                    self.remove_running_tools_cache_entry(name);
                    self.record_diag(name, |d| {
                        d.connection_state = "stopped".into();
                        d.lifecycle_status = "stopped".into();
                        d.last_error = None;
                    });
                    StopAction::CancelledPending { stop_rev }
                } else {
                    StopAction::Noop
                }
            }
        };
        match action {
            StopAction::Removed { state, stop_rev } => {
                self.publish_tool_catalog_snapshot();
                Self::discard_unpublished_server_state(*state).await;
                if self.still_owns_stop(name, stop_rev) {
                    self.emit_stopped_events(name);
                }
                true
            }
            StopAction::CancelledPending { stop_rev } => {
                if self.still_owns_stop(name, stop_rev) {
                    self.emit_stopped_events(name);
                }
                false
            }
            StopAction::Stale | StopAction::Noop => false,
        }
    }

    fn emit_stopped_events(&self, name: &str) {
        self.emit_server_status(
            name,
            "stopped",
            false,
            Some("shutdown"),
            Some("shutdown"),
            None,
        );
        self.emit(
            "mcp.server.stopped",
            json!({
                "serverName": name,
                "version": self.next_version(),
            }),
        );
    }

    async fn finish_server_stop(&self, name: &str, state: RunningServerState) {
        {
            let running = self.running.lock().await;
            if !running.contains_key(name) {
                self.remove_running_tools_cache_entry(name);
            }
        }
        self.publish_tool_catalog_snapshot();
        Self::discard_unpublished_server_state(state).await;
        if self.running.lock().await.contains_key(name) {
            return;
        }
        self.record_diag(name, |d| {
            d.connection_state = "stopped".into();
            d.lifecycle_status = "stopped".into();
        });
        self.emit_stopped_events(name);
    }

    pub async fn shutdown(&self) {
        self.stop_oauth_callback_listener();
        if let Ok(mut g) = self.pending_oauth_flows.lock() {
            g.clear();
        }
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

    fn plugin_tools_cache_key(plugin_id: &str, server_id: &str) -> String {
        format!("plugin_tools:{plugin_id}:{server_id}")
    }

    fn load_cached_plugin_tools(
        &self,
        plugin_id: &str,
        server_id: &str,
        expected_binding_hash: &str,
    ) -> Vec<Value> {
        let Some(cached) =
            self.get_mcp_setting(&Self::plugin_tools_cache_key(plugin_id, server_id))
        else {
            return Vec::new();
        };
        if cached.get("bindingHash").and_then(Value::as_str) != Some(expected_binding_hash) {
            return Vec::new();
        }
        cached
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    fn save_cached_plugin_tools(
        &self,
        plugin_id: &str,
        server_id: &str,
        binding_hash: &str,
        tools: &[Value],
    ) {
        let _ = self.set_mcp_setting(
            &Self::plugin_tools_cache_key(plugin_id, server_id),
            &json!({
                "bindingHash": binding_hash,
                "tools": tools,
                "updatedAt": now_ms(),
            }),
        );
    }

    fn managed_discovery_fingerprint(&self, spec: &ManagedPluginMcpServer) -> String {
        let binding_hash = Self::compute_binding_hash(&spec.config);
        let auth_key = format!("plugin:{}:{}", spec.plugin_id, spec.server_id);
        let has_token = self.load_server_token(&auth_key).is_some();
        format!("{binding_hash}:auth={has_token}")
    }

    pub fn register_plugin_mcp_server(&self, spec: ManagedPluginMcpServer) {
        let binding_hash = Self::compute_binding_hash(&spec.config);
        let server_id = spec.server_id.clone();
        let prev_hash = self.managed_plugin_servers.lock().ok().and_then(|g| {
            g.get(&server_id)
                .map(|s| Self::compute_binding_hash(&s.config))
        });

        if prev_hash.as_deref() != Some(binding_hash.as_str()) {
            if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
                g.remove(&server_id);
            }
            if let Ok(mut g) = self.discovered_plugin_tools.lock() {
                g.remove(&server_id);
            }
        }

        if spec.catalog_tools.is_empty() {
            let cached = self.load_cached_plugin_tools(&spec.plugin_id, &server_id, &binding_hash);
            if !cached.is_empty()
                && let Ok(mut g) = self.discovered_plugin_tools.lock()
            {
                g.insert(server_id.clone(), cached);
            }
        }

        if let Ok(mut g) = self.managed_plugin_servers.lock() {
            g.insert(server_id, Arc::new(spec));
        }
        self.publish_tool_catalog_snapshot();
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
        if !removed.is_empty() {
            if let Ok(mut g) = self.discovered_plugin_tools.lock() {
                for sid in &removed {
                    g.remove(sid);
                }
            }
            if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
                for sid in &removed {
                    g.remove(sid);
                }
            }
            self.publish_tool_catalog_snapshot();
        }
        removed
    }

    pub fn unregister_plugin_mcp_server_by_id(&self, plugin_id: &str, server_id: &str) -> bool {
        let mut removed = false;
        if let Ok(mut g) = self.managed_plugin_servers.lock()
            && g.get(server_id).is_some_and(|s| s.plugin_id == plugin_id)
        {
            g.remove(server_id);
            removed = true;
        }
        if removed {
            if let Ok(mut g) = self.discovered_plugin_tools.lock() {
                g.remove(server_id);
            }
            if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
                g.remove(server_id);
            }
            self.publish_tool_catalog_snapshot();
        }
        removed
    }

    pub fn get_managed_server_auth_status(&self, plugin_id: &str, server_id: &str) -> Value {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(
                || json!({ "type": "http", "authorization": { "mode": "interactive" } }),
            );
        self.build_server_auth_status(server_id, &auth_key, &cfg, None)
    }

    fn set_auth_error_state(&self, auth_key: &str, err_msg: &str) {
        self.oauth_callback_context()
            .set_auth_error_state(auth_key, err_msg);
    }

    async fn fetch_json_if_ok(&self, url: &str, timeout_secs: u64) -> Option<Value> {
        if !is_allowed_oauth_url(url) {
            return None;
        }
        let resp = self
            .http_client_builder(timeout_secs)
            .ok()?
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?
            .get(url)
            .header("Accept", "application/json")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<Value>().await.ok()
    }

    async fn discover_mcp_oauth_metadata(
        &self,
        base_url: &str,
        cfg: &Value,
    ) -> Result<DiscoveredOAuthMetadata, String> {
        let explicit_auth_ep = cfg
            .pointer("/authorization/authorizationEndpoint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_allowed_oauth_url(u))
            .map(String::from);
        let explicit_token_ep = cfg
            .pointer("/authorization/tokenEndpoint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_allowed_oauth_url(u))
            .map(String::from);
        let configured_issuer = cfg
            .pointer("/authorization/authorizationServerIssuer")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let configured_resource = cfg
            .pointer("/authorization/protectedResourceUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        if let (Some(auth_ep), Some(token_ep)) = (explicit_auth_ep, explicit_token_ep) {
            return Ok(DiscoveredOAuthMetadata {
                issuer: configured_issuer,
                resource: configured_resource,
                authorization_endpoint: auth_ep,
                token_endpoint: token_ep,
                registration_endpoint: cfg
                    .pointer("/authorization/registrationEndpoint")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|u| is_allowed_oauth_url(u))
                    .map(String::from),
                scopes_supported: Vec::new(),
            });
        }

        let parsed_base = url::Url::parse(base_url)
            .map_err(|e| format!("Invalid MCP server baseUrl `{base_url}`: {e}"))?;
        let base_origin = parsed_base.origin().ascii_serialization();

        // Step 1: RFC 9728 Protected Resource Metadata discovery when issuer is not explicitly configured
        let mut discovered_issuer = configured_issuer.clone();
        let mut discovered_resource = configured_resource.clone();
        let mut prm_scopes: Vec<String> = Vec::new();

        if discovered_issuer.is_none() {
            let resource_probe_url = configured_resource.as_deref().unwrap_or(base_url);
            let parsed_res =
                url::Url::parse(resource_probe_url).unwrap_or_else(|_| parsed_base.clone());
            let res_origin = parsed_res.origin().ascii_serialization();
            let res_path = parsed_res.path().trim_end_matches('/');

            let mut prm_candidates: Vec<String> = Vec::new();
            if !res_path.is_empty() && res_path != "/" {
                prm_candidates.push(format!(
                    "{res_origin}/.well-known/oauth-protected-resource{res_path}"
                ));
            }
            prm_candidates.push(format!("{res_origin}/.well-known/oauth-protected-resource"));

            let mut prm_json: Option<Value> = None;
            for cand in &prm_candidates {
                if let Some(doc) = self.fetch_json_if_ok(cand, 8).await
                    && doc
                        .get("authorization_servers")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                {
                    prm_json = Some(doc);
                    break;
                }
            }

            // Fallback: inspect WWW-Authenticate resource_metadata header from a lightweight probe
            if prm_json.is_none()
                && let Ok(resp) = self
                    .http_client(5)?
                    .get(base_url)
                    .header("Accept", "application/json")
                    .send()
                    .await
            {
                let www_auth = resp
                    .headers()
                    .get("www-authenticate")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                drop(resp);
                if let Some(hdr) = www_auth {
                    if let Some(scope_hdr) = parse_www_authenticate_param(&hdr, "scope") {
                        prm_scopes = scope_hdr.split_whitespace().map(String::from).collect();
                    }
                    if let Some(rm_url) = parse_www_authenticate_param(&hdr, "resource_metadata")
                        && let Some(doc) = self.fetch_json_if_ok(&rm_url, 8).await
                    {
                        prm_json = Some(doc);
                    }
                }
            }

            if let Some(doc) = prm_json {
                if let Some(first_as) = doc
                    .get("authorization_servers")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.iter().find_map(Value::as_str))
                    .map(str::trim)
                    .filter(|u| is_allowed_oauth_url(u))
                {
                    discovered_issuer = Some(first_as.to_string());
                }
                if discovered_resource.is_none() {
                    discovered_resource = doc
                        .get("resource")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                if prm_scopes.is_empty()
                    && let Some(arr) = doc.get("scopes_supported").and_then(Value::as_array)
                {
                    prm_scopes = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect();
                }
            }
        }

        // Step 2: RFC 8414 / OIDC Authorization Server Metadata discovery
        let mut as_candidates: Vec<String> = Vec::new();
        let mut push_as_candidates = |issuer_url: &str| {
            let Ok(u) = url::Url::parse(issuer_url) else {
                return;
            };
            let origin = u.origin().ascii_serialization();
            let path = u.path().trim_end_matches('/');
            let list = if !path.is_empty() && path != "/" {
                vec![
                    format!("{origin}/.well-known/oauth-authorization-server{path}"),
                    format!("{origin}/.well-known/openid-configuration{path}"),
                    format!("{origin}{path}/.well-known/openid-configuration"),
                ]
            } else {
                vec![
                    format!("{origin}/.well-known/oauth-authorization-server"),
                    format!("{origin}/.well-known/openid-configuration"),
                ]
            };
            for c in list {
                if !as_candidates.contains(&c) {
                    as_candidates.push(c);
                }
            }
        };

        if let Some(ref iss) = discovered_issuer {
            if !is_allowed_oauth_url(iss) {
                return Err("Invalid MCP authorization server issuer".into());
            }
            push_as_candidates(iss);
        } else {
            push_as_candidates(&base_origin);
        }

        for cand in &as_candidates {
            let Some(doc) = self.fetch_json_if_ok(cand, 8).await else {
                continue;
            };
            if discovered_issuer.as_deref().is_some_and(|expected| {
                !doc.get("issuer")
                    .and_then(Value::as_str)
                    .is_some_and(|actual| oauth_issuer_matches(expected, actual))
            }) {
                continue;
            }
            let Some(auth_ep) = doc
                .get("authorization_endpoint")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| is_allowed_oauth_url(u))
            else {
                continue;
            };
            let Some(token_ep) = doc
                .get("token_endpoint")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| is_allowed_oauth_url(u))
            else {
                continue;
            };
            let reg_ep = doc
                .get("registration_endpoint")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| is_allowed_oauth_url(u))
                .map(String::from);
            let issuer = doc
                .get("issuer")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);

            return Ok(DiscoveredOAuthMetadata {
                issuer,
                resource: discovered_resource,
                authorization_endpoint: auth_ep.to_string(),
                token_endpoint: token_ep.to_string(),
                registration_endpoint: reg_ep,
                scopes_supported: prm_scopes,
            });
        }

        Err(format!(
            "Failed to discover OAuth metadata for `{base_url}`: authorization and token endpoints were not found. Configure OAuth issuer/client settings or use an API key header instead."
        ))
    }

    async fn resolve_or_register_oauth_client(
        &self,
        auth_key: &str,
        cfg: &Value,
        meta: &DiscoveredOAuthMetadata,
        redirect_uri: &str,
    ) -> Result<(String, Option<String>), String> {
        if let Some(cid) = cfg
            .pointer("/authorization/clientId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let secret = self.load_machine_credential(auth_key, "client_secret");
            return Ok((cid.to_string(), secret));
        }

        // Check previously registered dynamic client bound to the same registration endpoint + redirect URI
        let cache_key = format!("oauth_client:{auth_key}");
        if let Some(cached) = self.get_mcp_setting(&cache_key) {
            let same_reg = cached.get("registrationEndpoint").and_then(Value::as_str)
                == meta.registration_endpoint.as_deref();
            let same_redir =
                cached.get("redirectUri").and_then(Value::as_str) == Some(redirect_uri);
            if same_reg
                && same_redir
                && let Some(cid) = cached
                    .get("clientId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            {
                let sec = cached
                    .get("encryptedClientSecret")
                    .and_then(Value::as_str)
                    .map(|enc| decrypt_secret(self.master_key.as_ref(), enc))
                    .filter(|s| !s.is_empty());
                return Ok((cid.to_string(), sec));
            }
        }

        // RFC 7591 Dynamic Client Registration
        if let Some(ref reg_ep) = meta.registration_endpoint {
            let resp = self
                .http_client(15)?
                .post(reg_ep)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .json(&json!({
                    "client_name": "DeepChat",
                    "redirect_uris": [redirect_uri],
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none",
                }))
                .send()
                .await
                .map_err(|e| format!("OAuth dynamic client registration failed: {e}"))?;
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let detail = serde_json::from_str::<Value>(&body_text)
                    .ok()
                    .and_then(|v| {
                        v.get("error_description")
                            .or_else(|| v.get("error"))
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
                return Err(format!(
                    "OAuth dynamic client registration rejected: {detail}"
                ));
            }
            let body: Value = serde_json::from_str(&body_text)
                .map_err(|e| format!("Invalid OAuth dynamic client registration JSON: {e}"))?;
            let client_id = body
                .get("client_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "OAuth dynamic client registration response missing client_id".to_string()
                })?
                .to_string();
            let client_secret = body
                .get("client_secret")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);

            let mut cache_val = json!({
                "clientId": client_id,
                "registrationEndpoint": reg_ep,
                "redirectUri": redirect_uri,
                "updatedAt": now_ms(),
            });
            if let Some(ref sec) = client_secret
                && self.master_key.is_some()
            {
                cache_val["encryptedClientSecret"] =
                    json!(encrypt_secret(self.master_key.as_ref(), sec));
            }
            let _ = self.set_mcp_setting(&cache_key, &cache_val);
            return Ok((client_id, client_secret));
        }

        if let Some(meta_url) = cfg
            .pointer("/authorization/clientMetadataUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_allowed_oauth_url(u))
        {
            return Ok((meta_url.to_string(), None));
        }

        Err(
            "OAuth server does not advertise dynamic client registration and no Client ID is configured. Configure a Client ID or provide an API key header instead."
                .into(),
        )
    }

    fn load_machine_credential(&self, server_id: &str, kind: &str) -> Option<String> {
        let key = Self::credential_key(server_id, kind);
        if let Ok(g) = self.memory_credentials.lock()
            && let Some(v) = g.get(&key)
            && !v.is_empty()
        {
            return Some(v.clone());
        }
        let enc = self
            .get_mcp_setting(&key)
            .and_then(|v| v.as_str().map(String::from))?;
        let plain = decrypt_secret(self.master_key.as_ref(), &enc);
        if plain.is_empty() { None } else { Some(plain) }
    }

    fn oauth_callback_context(&self) -> McpOAuthCallbackContext {
        McpOAuthCallbackContext {
            storage: Arc::clone(&self.storage),
            main_db_handle: self.main_db_handle.clone(),
            master_key: self.master_key,
            ctx: Arc::clone(&self.ctx),
            self_weak: Arc::clone(&self.self_weak),
            http: self.http.clone(),
            memory_tokens: Arc::clone(&self.memory_tokens),
            oauth_refreshes: Arc::clone(&self.oauth_refreshes),
            auth_states: Arc::clone(&self.auth_states),
            auth_errors: Arc::clone(&self.auth_errors),
            pending_oauth_flows: Arc::clone(&self.pending_oauth_flows),
            completed_oauth_states: Arc::clone(&self.completed_oauth_states),
            oauth_auth_generations: Arc::clone(&self.oauth_auth_generations),
            discovered_plugin_tools: Arc::clone(&self.discovered_plugin_tools),
            plugin_discovery_attempted: Arc::clone(&self.plugin_discovery_attempted),
            event_version: Arc::clone(&self.event_version),
            in_flight_oauth_starts: Arc::clone(&self.in_flight_oauth_starts),
            in_flight_oauth_callbacks: Arc::clone(&self.in_flight_oauth_callbacks),
            oauth_callback_listener: Arc::downgrade(&self.oauth_callback_listener),
        }
    }

    fn stop_oauth_callback_listener(&self) {
        let dropped = self
            .oauth_callback_listener
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        drop(dropped);
    }

    fn stop_oauth_callback_listener_if_idle(&self) {
        self.oauth_callback_context().stop_listener_if_idle();
    }

    #[cfg(test)]
    pub(crate) fn set_oauth_redirect_port_for_test(&self, port: Option<u16>) {
        if let Ok(mut g) = self.oauth_redirect_port_override.lock() {
            *g = port;
        }
    }

    #[cfg(test)]
    pub(crate) fn has_cached_plugin_tools_for_test(
        &self,
        plugin_id: &str,
        server_id: &str,
    ) -> bool {
        let (in_mem, on_disk) = self.cached_plugin_tool_names_for_test(plugin_id, server_id);
        !in_mem.is_empty() || !on_disk.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn cached_plugin_tool_names_for_test(
        &self,
        plugin_id: &str,
        server_id: &str,
    ) -> (Vec<String>, Vec<String>) {
        let extract = |tools: &[Value]| -> Vec<String> {
            tools
                .iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str).map(String::from))
                .collect()
        };
        let in_mem = self
            .discovered_plugin_tools
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|v| extract(v)))
            .unwrap_or_default();
        let on_disk = self
            .get_mcp_setting(&Self::plugin_tools_cache_key(plugin_id, server_id))
            .and_then(|v| v.get("tools").and_then(Value::as_array).cloned())
            .map(|v| extract(&v))
            .unwrap_or_default();
        (in_mem, on_disk)
    }

    #[cfg(test)]
    fn has_active_oauth_callback_listener(&self) -> bool {
        self.oauth_callback_listener
            .lock()
            .ok()
            .is_some_and(|slot| slot.as_ref().is_some_and(|a| !a.task.is_finished()))
    }

    async fn ensure_oauth_callback_listener(&self) -> u16 {
        let override_port = self
            .oauth_redirect_port_override
            .lock()
            .ok()
            .and_then(|g| *g);
        let target_port = configured_mcp_oauth_redirect_port(override_port);
        let fallback_port = if target_port == 0 {
            DEFAULT_MCP_OAUTH_REDIRECT_PORT
        } else {
            target_port
        };

        let stale = {
            let Ok(mut slot) = self.oauth_callback_listener.lock() else {
                return fallback_port;
            };
            if let Some(active) = slot.as_ref()
                && !active.task.is_finished()
                && active.configured_port == target_port
            {
                active.activity_version.fetch_add(1, Ordering::AcqRel);
                active.activity_notify.notify_one();
                return active.port;
            }
            slot.take()
        };
        drop(stale);

        let Ok(listener) = TcpListener::bind(("127.0.0.1", target_port)).await else {
            if let Ok(slot) = self.oauth_callback_listener.lock()
                && let Some(active) = slot.as_ref()
                && !active.task.is_finished()
                && active.configured_port == target_port
            {
                active.activity_version.fetch_add(1, Ordering::AcqRel);
                active.activity_notify.notify_one();
                return active.port;
            }
            return fallback_port;
        };

        let bound_port = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(fallback_port);

        let mut slot = match self.oauth_callback_listener.lock() {
            Ok(g) => g,
            Err(_) => return fallback_port,
        };
        if let Some(active) = slot.as_ref()
            && !active.task.is_finished()
            && active.configured_port == target_port
        {
            active.activity_version.fetch_add(1, Ordering::AcqRel);
            active.activity_notify.notify_one();
            return active.port;
        }

        let listener_id = self.next_oauth_listener_id.fetch_add(1, Ordering::Relaxed);
        let activity_version = Arc::new(AtomicU64::new(1));
        let activity_notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let oauth_ctx = self.oauth_callback_context();
        let task = tokio::spawn(run_mcp_oauth_callback_listener(
            listener_id,
            listener,
            bound_port,
            oauth_ctx,
            Arc::clone(&activity_version),
            Arc::clone(&activity_notify),
            shutdown_rx,
        ));
        *slot = Some(ActiveOAuthCallbackListener {
            id: listener_id,
            port: bound_port,
            configured_port: target_port,
            activity_version,
            activity_notify,
            shutdown_tx: Some(shutdown_tx),
            task,
            abort_on_drop: true,
        });
        bound_port
    }

    fn current_oauth_auth_generation(&self, auth_key: &str) -> u64 {
        self.oauth_auth_generations
            .lock()
            .ok()
            .and_then(|gens| gens.get(auth_key).copied())
            .unwrap_or(0)
    }

    fn clear_oauth_session_state_locked(&self, auth_key: &str) {
        if let Ok(mut g) = self.auth_states.lock() {
            g.remove(auth_key);
        }
        if let Ok(mut g) = self.auth_errors.lock() {
            g.remove(auth_key);
        }
        if let Ok(mut g) = self.pending_oauth_flows.lock() {
            g.remove(auth_key);
        }
        if let Ok(mut g) = self.completed_oauth_states.lock() {
            g.remove(auth_key);
        }
        self.clear_server_token(auth_key);
    }

    async fn start_oauth_flow(
        &self,
        auth_key: &str,
        server_name: &str,
        cfg: &Value,
        managed_plugin_id: Option<&str>,
    ) -> Result<Value, OAuthCompletionError> {
        let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
        if server_type != "http" && server_type != "sse" {
            let msg = format!(
                "OAuth authentication is only supported for HTTP/SSE MCP servers (`{server_name}` is `{server_type}`)"
            );
            self.set_auth_error_state(auth_key, &msg);
            return Err(OAuthCompletionError {
                message: msg,
                state_updated: true,
            });
        }
        if cfg
            .pointer("/authorization/mode")
            .and_then(Value::as_str)
            .is_some_and(|m| m.eq_ignore_ascii_case("none"))
        {
            let msg =
                "OAuth authentication is disabled for this server (authorization mode is none)."
                    .to_string();
            self.set_auth_error_state(auth_key, &msg);
            return Err(OAuthCompletionError {
                message: msg,
                state_updated: true,
            });
        }
        let Some(base_url) = cfg
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_allowed_oauth_url(u))
        else {
            let msg = format!(
                "MCP server `{server_name}` requires an HTTPS (or loopback HTTP) baseUrl for OAuth sign-in."
            );
            self.set_auth_error_state(auth_key, &msg);
            return Err(OAuthCompletionError {
                message: msg,
                state_updated: true,
            });
        };

        self.in_flight_oauth_starts.fetch_add(1, Ordering::AcqRel);
        let _start_guard = OAuthStartGuard {
            oauth_ctx: self.oauth_callback_context(),
        };

        // Supersede any earlier sign-in attempt before the first await so its callback or
        // in-flight token exchange cannot complete while this attempt discovers metadata.
        let auth_generation = {
            let mut gens =
                self.oauth_auth_generations
                    .lock()
                    .map_err(|_| OAuthCompletionError {
                        message: "OAuth state unavailable".to_string(),
                        state_updated: false,
                    })?;
            let next = gens.get(auth_key).copied().unwrap_or(0).wrapping_add(1);
            gens.insert(auth_key.to_string(), next);
            if let Ok(mut g) = self.pending_oauth_flows.lock() {
                g.remove(auth_key);
            }
            if let Ok(mut g) = self.completed_oauth_states.lock() {
                g.remove(auth_key);
            }
            next
        };

        let meta = match self.discover_mcp_oauth_metadata(base_url, cfg).await {
            Ok(m) => m,
            Err(err) => {
                return Err(self.oauth_callback_context().fail_if_generation_current(
                    auth_key,
                    auth_generation,
                    err,
                ));
            }
        };

        let bound_port = self.ensure_oauth_callback_listener().await;
        let redirect_uri = mcp_oauth_redirect_uri_for_port(bound_port);
        let (client_id, client_secret) = match self
            .resolve_or_register_oauth_client(auth_key, cfg, &meta, &redirect_uri)
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                return Err(self.oauth_callback_context().fail_if_generation_current(
                    auth_key,
                    auth_generation,
                    err,
                ));
            }
        };

        let (code_verifier, code_challenge) = crate::oauth::generate_pkce_pair();
        let state = generate_oauth_state();

        let mut auth_url_parsed = match url::Url::parse(&meta.authorization_endpoint) {
            Ok(u) => u,
            Err(e) => {
                let msg = format!("Invalid OAuth authorization endpoint: {e}");
                return Err(self.oauth_callback_context().fail_if_generation_current(
                    auth_key,
                    auth_generation,
                    msg,
                ));
            }
        };
        let configured_scopes: Vec<String> = cfg
            .pointer("/authorization/scopes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let scopes_str = if !configured_scopes.is_empty() {
            Some(configured_scopes.join(" "))
        } else if !meta.scopes_supported.is_empty() {
            Some(meta.scopes_supported.join(" "))
        } else {
            None
        };
        {
            let mut pairs = auth_url_parsed.query_pairs_mut();
            pairs.append_pair("response_type", "code");
            pairs.append_pair("client_id", &client_id);
            pairs.append_pair("redirect_uri", &redirect_uri);
            pairs.append_pair("code_challenge", &code_challenge);
            pairs.append_pair("code_challenge_method", "S256");
            pairs.append_pair("state", &state);
            if let Some(ref sc) = scopes_str {
                pairs.append_pair("scope", sc);
            }
            if let Some(ref res) = meta.resource {
                pairs.append_pair("resource", res);
            }
        }
        let auth_url = auth_url_parsed.to_string();

        // Register the pending flow only if no newer sign-in or sign-out superseded this attempt.
        {
            let gens = self
                .oauth_auth_generations
                .lock()
                .map_err(|_| OAuthCompletionError {
                    message: "OAuth state unavailable".to_string(),
                    state_updated: false,
                })?;
            if gens.get(auth_key).copied().unwrap_or(0) != auth_generation {
                return Err(OAuthCompletionError {
                    message: "OAuth sign-in was superseded by a newer sign-in or sign-out"
                        .to_string(),
                    state_updated: false,
                });
            }
            let flow = PendingMcpOAuthFlow {
                server_name: server_name.to_string(),
                server_cfg: cfg.clone(),
                managed_plugin_id: managed_plugin_id.map(String::from),
                auth_generation,
                state,
                code_verifier,
                redirect_uri,
                client_id,
                client_secret,
                token_endpoint: meta.token_endpoint,
                authorization_endpoint: meta.authorization_endpoint,
                issuer: meta.issuer,
                resource: meta.resource,
                auth_url: auth_url.clone(),
                started_at: now_ms(),
            };
            if let Ok(mut g) = self.pending_oauth_flows.lock() {
                g.insert(auth_key.to_string(), flow);
            }
            if let Ok(mut g) = self.auth_states.lock() {
                g.insert(auth_key.to_string(), "authenticating".into());
            }
            if let Ok(mut g) = self.auth_errors.lock() {
                g.remove(auth_key);
            }
        }

        if let Some(ctx) = self.ctx.get()
            && let Err(e) = ctx.host.open_external(&auth_url)
        {
            let msg = format!("Failed to open browser for OAuth sign-in: {e}");
            let updated = {
                let gens = self
                    .oauth_auth_generations
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if gens.get(auth_key).copied().unwrap_or(0) == auth_generation {
                    if let Ok(mut g) = self.pending_oauth_flows.lock() {
                        g.remove(auth_key);
                    }
                    self.set_auth_error_state(auth_key, &msg);
                    true
                } else {
                    false
                }
            };
            return Err(OAuthCompletionError {
                message: msg,
                state_updated: updated,
            });
        }

        let mut status = self.build_server_auth_status(server_name, auth_key, cfg, None);
        status["authUrl"] = json!(auth_url);
        status["started"] = json!(true);
        Ok(status)
    }

    async fn refresh_server_after_auth(&self, sid: &str, generation: u64, status: Value) -> Value {
        if let Ok(Some((name, cfg))) = self.find_server_by_id(sid)
            && cfg.get("enabled").and_then(Value::as_bool).unwrap_or(false)
            && self.get_mcp_enabled_sync()
            && self.current_oauth_auth_generation(sid) == generation
        {
            let _ = self.start_server_auto(&name, None).await;
            if let Ok(Some((current_name, current_cfg))) = self.find_server_by_id(sid) {
                return self.build_server_auth_status(&current_name, sid, &current_cfg, None);
            }
        }
        status
    }

    async fn complete_oauth_flow(
        &self,
        auth_key: &str,
        server_name: &str,
        cfg: &Value,
        callback_url: &str,
    ) -> Result<CompletedOAuthFlow, OAuthCompletionError> {
        let res = self
            .oauth_callback_context()
            .complete_oauth_flow_inner(auth_key, server_name, cfg, callback_url, false)
            .await;
        self.stop_oauth_callback_listener_if_idle();
        res
    }

    fn invalidate_oauth_session(&self, auth_key: &str) {
        {
            let mut gens = self
                .oauth_auth_generations
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let next = gens.get(auth_key).copied().unwrap_or(0).wrapping_add(1);
            gens.insert(auth_key.to_string(), next);
            self.clear_oauth_session_state_locked(auth_key);
        }
        self.stop_oauth_callback_listener_if_idle();
    }

    async fn finish_managed_server_auth_status(
        &self,
        plugin_id: &str,
        server_id: &str,
        auth_key: &str,
        cfg: &Value,
        expected_generation: u64,
    ) -> Result<Value, OAuthCompletionError> {
        // Clear pre-login cached tools only if this auth generation is still current.
        {
            let gens = self
                .oauth_auth_generations
                .lock()
                .map_err(|_| OAuthCompletionError {
                    message: "OAuth state unavailable".to_string(),
                    state_updated: false,
                })?;
            if gens.get(auth_key).copied().unwrap_or(0) != expected_generation {
                return Err(OAuthCompletionError {
                    message: "OAuth sign-in was cancelled by sign-out".to_string(),
                    state_updated: false,
                });
            }
            self.oauth_callback_context()
                .invalidate_managed_server_cache(plugin_id, server_id);
        }

        // Stop any pre-login running instance only while this auth generation is still current,
        // so a stale attempt can never tear down a newer login's live server.
        let removed_prelogin = {
            let mut running = self.running.lock().await;
            let still_current = self.oauth_auth_generations.lock().ok().is_some_and(|gens| {
                gens.get(auth_key).copied().unwrap_or(0) == expected_generation
            });
            if still_current {
                let state = running.remove(server_id);
                if state.is_some() {
                    self.remove_running_tools_cache_entry(server_id);
                }
                state
            } else {
                None
            }
        };
        if let Some(state) = removed_prelogin {
            self.finish_server_stop(server_id, state).await;
        }

        let refresh_res = self
            .discover_managed_server_tools_if_needed_for_auth_generation(
                server_id,
                Some(expected_generation),
            )
            .await;

        if self.current_oauth_auth_generation(auth_key) != expected_generation {
            let _ = self
                .stop_server_matching(server_id, |st| {
                    st.auth_generation == Some(expected_generation)
                })
                .await;
            return Err(OAuthCompletionError {
                message: "OAuth sign-in was cancelled by sign-out".to_string(),
                state_updated: false,
            });
        }

        let status = self.build_server_auth_status(server_id, auth_key, cfg, None);
        let authenticated = status
            .get("authenticated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !authenticated {
            let msg = status
                .get("error")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| refresh_res.err())
                .unwrap_or_else(|| "MCP authorization was rejected by server".to_string());
            return Err(self.oauth_callback_context().fail_if_generation_current(
                auth_key,
                expected_generation,
                msg,
            ));
        }
        Ok(status)
    }

    pub async fn start_managed_server_auth(
        &self,
        plugin_id: &str,
        server_id: &str,
    ) -> Result<Value, String> {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .ok_or_else(|| {
                format!("Managed plugin MCP server `{server_id}` is not registered or enabled")
            })?;
        self.start_oauth_flow(&auth_key, server_id, &cfg, Some(plugin_id))
            .await
            .map_err(|e| e.message)
    }

    pub async fn complete_managed_server_auth(
        &self,
        plugin_id: &str,
        server_id: &str,
        callback_url: &str,
    ) -> Result<Value, String> {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(
                || json!({ "type": "http", "authorization": { "mode": "interactive" } }),
            );
        let completed = self
            .complete_oauth_flow(&auth_key, server_id, &cfg, callback_url)
            .await
            .map_err(|e| e.message)?;
        self.finish_managed_server_auth_status(
            plugin_id,
            server_id,
            &auth_key,
            &cfg,
            completed.auth_generation,
        )
        .await
        .map_err(|e| e.message)
    }

    pub async fn logout_managed_server_auth(&self, plugin_id: &str, server_id: &str) -> Value {
        let auth_key = format!("plugin:{plugin_id}:{server_id}");
        // Advance auth generation and clear credentials + cached discovery tools atomically so
        // an in-flight post-login tools/list cannot republish signed-in tools in memory or on disk.
        let logout_generation = {
            let mut gens = self
                .oauth_auth_generations
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let next = gens.get(&auth_key).copied().unwrap_or(0).wrapping_add(1);
            gens.insert(auth_key.clone(), next);
            self.clear_oauth_session_state_locked(&auth_key);
            if let Ok(mut g) = self.discovered_plugin_tools.lock() {
                g.remove(server_id);
            }
            if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
                g.remove(server_id);
            }
            let _ = self.delete_mcp_setting(&Self::plugin_tools_cache_key(plugin_id, server_id));
            next
        };
        self.stop_oauth_callback_listener_if_idle();
        let _ = self
            .stop_server_matching(server_id, |st| {
                let current_gen = self.current_oauth_auth_generation(&auth_key);
                current_gen == logout_generation || st.auth_generation != Some(current_gen)
            })
            .await;
        self.publish_tool_catalog_snapshot();
        let cfg = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).map(|s| s.config.clone()))
            .unwrap_or_else(
                || json!({ "type": "http", "authorization": { "mode": "interactive" } }),
            );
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
        let (sid, name) = match self.find_managed_tool_route(None, exposed_tool_name) {
            Ok(route) => route?,
            Err(_) => return Some("deny".into()),
        };
        let managed = self.managed_plugin_servers.lock().ok()?;
        managed.get(&sid)?.tool_policy(&name).map(String::from)
    }

    /// Returns whether `exposed_tool_name` belongs to the macOS Freefall computer-use plugin
    /// (`com.deepchat.plugins.freefall`), whose `"ask"` operations are covered by a
    /// `full_access` session grant while still requiring per-call confirmation in `default`
    /// and `auto_approve` modes.
    pub fn is_freefall_computer_use_tool(&self, exposed_tool_name: &str) -> bool {
        let Ok(Some((sid, _))) = self.find_managed_tool_route(None, exposed_tool_name) else {
            return false;
        };
        let Ok(managed) = self.managed_plugin_servers.lock() else {
            return false;
        };
        managed
            .get(&sid)
            .is_some_and(|spec| spec.plugin_id == crate::plugins::bundled::FREEFALL_PLUGIN_ID)
    }

    /// Lazily spawns a plugin-managed `onDemand` MCP server if not already running.
    pub async fn ensure_managed_server_started(&self, server_id: &str) -> Result<usize, String> {
        self.ensure_managed_server_started_for_auth_generation(server_id, None)
            .await
    }

    async fn ensure_managed_server_started_for_auth_generation(
        &self,
        server_id: &str,
        expected_auth_generation: Option<u64>,
    ) -> Result<usize, String> {
        let spec = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).cloned())
            .ok_or_else(|| format!("Managed plugin MCP server `{server_id}` is not registered"))?;
        let auth_key = format!("plugin:{}:{}", spec.plugin_id, spec.server_id);
        let target_auth_generation = expected_auth_generation
            .unwrap_or_else(|| self.current_oauth_auth_generation(&auth_key));
        if expected_auth_generation
            .is_some_and(|exp| self.current_oauth_auth_generation(&auth_key) != exp)
        {
            return Err(format!(
                "Managed plugin MCP server `{server_id}` authorization changed before startup"
            ));
        }
        if let Some(existing) = self.running.lock().await.get(server_id)
            && existing.auth_generation == Some(target_auth_generation)
        {
            return Ok(existing.tools.len());
        }

        let binding_hash = Self::compute_binding_hash(&spec.config);
        let identity = McpServerIdentity {
            server_id: auth_key.clone(),
            config_generation: 1,
            binding_hash: binding_hash.clone(),
        };
        let server_type = spec
            .config
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stdio");
        let mut state = match server_type {
            "http" | "sse" => {
                self.start_remote_server(&spec.server_id, &spec.config, identity, None)
                    .await?
            }
            _ => {
                self.start_stdio_server(&spec.server_id, &spec.config, identity)
                    .await?
            }
        };
        state.auth_generation = Some(target_auth_generation);
        let discovered = state.tools.clone();
        let tool_count = discovered.len();
        let era_diag = match state.era {
            NegotiatedProtocolEra::LegacySse => "legacy",
            _ => "modern",
        };
        let cached_running = CachedRunningServerTools::from_running(&state);
        let replaced_stale = {
            let mut guard = self.running.lock().await;
            // Serialize publication and disk persistence with logout and superseding logins.
            let gens = self
                .oauth_auth_generations
                .lock()
                .map_err(|e| e.to_string())?;
            if gens.get(&auth_key).copied().unwrap_or(0) != target_auth_generation {
                return Err(format!(
                    "Managed plugin MCP server `{server_id}` authorization changed during startup"
                ));
            }
            // Check the exact registration (including disable/re-enable) while publishing.
            // Dropping an unregistered or duplicate state also drops its stdio process.
            let managed = self
                .managed_plugin_servers
                .lock()
                .map_err(|e| e.to_string())?;
            if !managed
                .get(server_id)
                .is_some_and(|current| Arc::ptr_eq(current, &spec))
            {
                return Err(format!(
                    "Managed plugin MCP server `{server_id}` changed during startup"
                ));
            }
            if let Some(existing) = guard.get(&spec.server_id)
                && existing.auth_generation == Some(target_auth_generation)
            {
                return Ok(existing.tools.len());
            }
            let fp = self.managed_discovery_fingerprint(&spec);
            let replaced = guard.insert(spec.server_id.clone(), state);
            self.set_running_tools_cache_entry(&spec.server_id, cached_running);
            if !discovered.is_empty()
                && let Ok(mut g) = self.discovered_plugin_tools.lock()
            {
                g.insert(spec.server_id.clone(), discovered.clone());
            }
            if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
                g.insert(spec.server_id.clone(), fp);
            }
            if !discovered.is_empty() {
                self.save_cached_plugin_tools(
                    &spec.plugin_id,
                    &spec.server_id,
                    &binding_hash,
                    &discovered,
                );
            }
            replaced
        };
        if let Some(stale) = replaced_stale
            && let Some(stdio_arc) = stale.stdio
        {
            let mut handle = stdio_arc.lock().await;
            handle.terminate().await;
        }
        if self.current_oauth_auth_generation(&auth_key) == target_auth_generation {
            self.record_diag(&spec.server_id, |d| {
                d.connection_state = "running".into();
                d.lifecycle_status = "connected".into();
                d.last_error = None;
                d.era = era_diag.into();
            });
            self.emit_server_status(
                &spec.server_id,
                "connected",
                true,
                Some("on-demand"),
                None,
                None,
            );
        }
        self.publish_tool_catalog_snapshot();
        Ok(tool_count)
    }

    fn set_running_tools_cache_entry(&self, server_name: &str, entry: CachedRunningServerTools) {
        if let Ok(mut cache) = self.running_tools_cache.write() {
            cache.insert(server_name.to_string(), entry);
        }
    }

    fn remove_running_tools_cache_entry(&self, server_name: &str) {
        if let Ok(mut cache) = self.running_tools_cache.write() {
            cache.remove(server_name);
        }
    }

    fn build_scoped_tool_from_raw(
        server_name: &str,
        plugin_id: Option<&str>,
        tool_prefix: Option<&str>,
        policy: Option<String>,
        raw: &Value,
    ) -> Option<ScopedMcpTool> {
        let orig_name = raw.get("name").and_then(Value::as_str)?;
        if orig_name.is_empty() {
            return None;
        }
        let exposed_name = match tool_prefix {
            Some(prefix) => format!("{prefix}{orig_name}"),
            None => orig_name.to_string(),
        };
        let description = raw
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parameters = raw
            .get("inputSchema")
            .or_else(|| raw.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        Some(ScopedMcpTool {
            server_name: server_name.to_string(),
            original_name: orig_name.to_string(),
            exposed_name: exposed_name.clone(),
            plugin_id: plugin_id.map(String::from),
            policy,
            definition: ToolDefinition {
                name: exposed_name,
                description,
                parameters,
            },
        })
    }

    /// Rebuilds the immutable in-memory tool catalog snapshot, bumps `catalog_version`,
    /// and notifies subscribers (such as Dim's `ToolProvider`) without blocking Tokio threads.
    fn publish_tool_catalog_snapshot(&self) -> u64 {
        let mcp_enabled = self.mcp_enabled_cache.load(Ordering::Acquire);
        let running_snapshot = self
            .running_tools_cache
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let managed_snapshot = self
            .managed_plugin_servers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let discovered_snapshot = self
            .discovered_plugin_tools
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut servers = Vec::new();

        // 1. Regular (non-plugin) running MCP servers
        let mut regular_names: Vec<&String> = running_snapshot
            .iter()
            .filter(|(name, entry)| !entry.is_plugin && !managed_snapshot.contains_key(*name))
            .map(|(name, _)| name)
            .collect();
        regular_names.sort();
        for sname in regular_names {
            let Some(entry) = running_snapshot.get(sname) else {
                continue;
            };
            let tools = if entry.is_model_callable {
                entry
                    .raw_tools
                    .iter()
                    .filter_map(|t| Self::build_scoped_tool_from_raw(sname, None, None, None, t))
                    .collect()
            } else {
                Vec::new()
            };
            servers.push(CachedServerSnapshot {
                server_name: sname.clone(),
                is_plugin: false,
                is_model_callable: entry.is_model_callable,
                tools,
            });
        }

        // 2. Plugin-managed MCP servers (live -> discovered -> static catalog)
        let mut managed_ids: Vec<&String> = managed_snapshot.keys().collect();
        managed_ids.sort();
        for sid in managed_ids {
            let Some(spec) = managed_snapshot.get(sid) else {
                continue;
            };
            let live_tools = running_snapshot
                .get(sid)
                .map(|st| &st.raw_tools)
                .filter(|v| !v.is_empty());
            let cached_tools = discovered_snapshot.get(sid).filter(|v| !v.is_empty());
            let source_tools = live_tools.or(cached_tools).unwrap_or(&spec.catalog_tools);

            let tools: Vec<ScopedMcpTool> = source_tools
                .iter()
                .filter_map(|t| {
                    let orig_name = t.get("name").and_then(Value::as_str)?;
                    if spec.tool_policy(orig_name) == Some("deny") {
                        return None;
                    }
                    let policy = spec.tool_policy(orig_name).map(String::from);
                    Self::build_scoped_tool_from_raw(
                        sid,
                        Some(&spec.plugin_id),
                        spec.tool_prefix.as_deref(),
                        policy,
                        t,
                    )
                })
                .collect();

            servers.push(CachedServerSnapshot {
                server_name: sid.clone(),
                is_plugin: true,
                is_model_callable: true,
                tools,
            });
        }

        let version = self.catalog_version.fetch_add(1, Ordering::AcqRel) + 1;
        let snapshot = Arc::new(McpToolCatalogSnapshot {
            version,
            mcp_enabled,
            servers,
        });
        if let Ok(mut guard) = self.tool_catalog.write() {
            *guard = snapshot;
        }
        let _ = self.catalog_tx.send(version);
        version
    }

    fn current_tool_catalog_snapshot(&self) -> Arc<McpToolCatalogSnapshot> {
        self.tool_catalog
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| {
                Arc::new(McpToolCatalogSnapshot {
                    version: self.catalog_version.load(Ordering::Acquire),
                    mcp_enabled: self.mcp_enabled_cache.load(Ordering::Acquire),
                    servers: Vec::new(),
                })
            })
    }

    /// Monotonic version counter bumped on every MCP start/stop/refresh/register/config change.
    pub fn catalog_version(&self) -> u64 {
        self.catalog_version.load(Ordering::Acquire)
    }

    /// Subscribes to monotonic catalog version updates so Dim's `ToolProvider` can emit
    /// `ToolProviderChanged` automatically whenever MCP servers change.
    pub fn subscribe_catalog_changes(&self) -> broadcast::Receiver<u64> {
        self.catalog_tx.subscribe()
    }

    /// Resolves the MCP tool scope for a given DeepChat agent from `agents.config_json`.
    pub fn resolve_scope_for_agent(&self, agent_id: &str) -> McpToolScope {
        let mut scope = McpToolScope {
            agent_id: Some(agent_id.to_string()),
            ..McpToolScope::default()
        };
        let cfg_opt: Option<Value> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM agents WHERE id = ?1",
                    params![agent_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .flatten();
            Ok(raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()))
        })
        .ok()
        .flatten();

        if let Some(cfg) = cfg_opt {
            if let Some(arr) = cfg.get("disabledMcpServerIds").and_then(Value::as_array) {
                scope.disabled_servers = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
            }
            if let Some(arr) = cfg.get("enabledMcpTools").and_then(Value::as_array) {
                scope.allowed_tools = Some(
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect(),
                );
            }
            if let Some(arr) = cfg.get("enabledMcpServerIds").and_then(Value::as_array) {
                let mut allowed: HashSet<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
                // Agent MCP selections in DeepChat UI only enumerate regular MCP servers;
                // enabled plugin servers remain available unless explicitly disabled.
                if let Ok(managed) = self.managed_plugin_servers.lock() {
                    for sid in managed.keys() {
                        if !scope.disabled_servers.contains(sid) {
                            allowed.insert(sid.clone());
                        }
                    }
                }
                scope.allowed_servers = Some(allowed);
            }
        }
        scope
    }

    /// Resolves the MCP tool scope for a session or delegated child/subagent session.
    /// Child sessions fail closed unless `child_allowed_servers` explicitly authorizes servers.
    pub fn resolve_scope_for_session(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        is_child: bool,
        child_allowed_servers: Option<HashSet<String>>,
    ) -> McpToolScope {
        if is_child {
            return McpToolScope {
                session_id: Some(session_id.to_string()),
                agent_id: agent_id.map(String::from),
                is_child: true,
                allowed_servers: child_allowed_servers,
                ..McpToolScope::default()
            };
        }
        let mut scope = match agent_id {
            Some(aid) if !aid.trim().is_empty() => self.resolve_scope_for_agent(aid),
            _ => McpToolScope::global(),
        };
        scope.session_id = Some(session_id.to_string());
        if let Some(override_allowed) = child_allowed_servers {
            scope.allowed_servers = Some(match scope.allowed_servers {
                Some(existing) => existing.intersection(&override_allowed).cloned().collect(),
                None => override_allowed,
            });
        }
        scope
    }

    fn filter_snapshot_for_scope(
        snapshot: &McpToolCatalogSnapshot,
        scope: &McpToolScope,
    ) -> Vec<ScopedMcpTool> {
        let mut candidates = Vec::new();
        for server in &snapshot.servers {
            if !server.is_model_callable {
                continue;
            }
            if !scope.allows_server(&server.server_name, server.is_plugin, snapshot.mcp_enabled) {
                continue;
            }
            for tool in &server.tools {
                if scope.allows_tool(&tool.exposed_name, &tool.original_name) {
                    candidates.push(tool.clone());
                }
            }
        }
        Self::unique_scoped_tools(candidates)
    }

    // Model tool calls carry the exposed name, without a server identity.
    // Never let map iteration order choose between different accounts in the same scope.
    fn unique_scoped_tools(tools: Vec<ScopedMcpTool>) -> Vec<ScopedMcpTool> {
        let mut names = HashSet::new();
        let mut ambiguous = HashSet::new();
        for tool in &tools {
            if !names.insert(&tool.exposed_name) {
                ambiguous.insert(tool.exposed_name.clone());
            }
        }
        tools
            .into_iter()
            .filter(|t| !ambiguous.contains(&t.exposed_name))
            .collect()
    }

    /// Purely non-blocking read of cached MCP tool definitions filtered by `scope`,
    /// paired atomically with the snapshot's monotonic `catalog_version`.
    /// NEVER calls `tokio::task::block_in_place` or locks `self.running`.
    pub fn cached_tool_catalog_snapshot_for_scope(
        &self,
        scope: &McpToolScope,
    ) -> (u64, Vec<ScopedMcpTool>) {
        let snapshot = self.current_tool_catalog_snapshot();
        let tools = Self::filter_snapshot_for_scope(&snapshot, scope);
        (snapshot.version, tools)
    }

    /// Purely non-blocking read of cached scoped MCP tools (with server/plugin/policy metadata).
    pub fn cached_scoped_tools(&self, scope: &McpToolScope) -> Vec<ScopedMcpTool> {
        self.cached_tool_catalog_snapshot_for_scope(scope).1
    }

    /// Purely non-blocking read of cached MCP `ToolDefinition`s filtered by `scope`.
    /// ZERO `tokio::task::block_in_place`! Safe to call from sync `ToolProvider::sets()`.
    pub fn cached_tool_definitions_for_scope(&self, scope: &McpToolScope) -> Vec<ToolDefinition> {
        self.cached_scoped_tools(scope)
            .into_iter()
            .map(|t| t.definition)
            .collect()
    }

    fn managed_servers_needing_discovery_for_scope(
        &self,
        scope: &McpToolScope,
        global_mcp_enabled: bool,
    ) -> Vec<Arc<ManagedPluginMcpServer>> {
        let managed_snapshot = self
            .managed_plugin_servers
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let discovered_snapshot = self
            .discovered_plugin_tools
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let attempted_snapshot = self
            .plugin_discovery_attempted
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let running_with_tools: HashSet<String> = self
            .running_tools_cache
            .read()
            .map(|g| {
                g.iter()
                    .filter(|(_, st)| !st.raw_tools.is_empty())
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default();

        let mut out = Vec::new();
        for (sid, spec) in managed_snapshot {
            if !scope.allows_server(&sid, true, global_mcp_enabled) {
                continue;
            }
            if !spec.catalog_tools.is_empty() {
                continue;
            }
            if running_with_tools.contains(&sid) {
                continue;
            }
            if discovered_snapshot.get(&sid).is_some_and(|v| !v.is_empty()) {
                continue;
            }
            let fp = self.managed_discovery_fingerprint(&spec);
            if attempted_snapshot.get(&sid).map(String::as_str) == Some(fp.as_str()) {
                continue;
            }
            out.push(spec);
        }
        out.sort_by(|a, b| a.server_id.cmp(&b.server_id));
        out
    }

    /// Discovers tools for a registered managed plugin server that lacks a static catalog,
    /// caching and persisting the result for subsequent chat turns and restarts.
    pub async fn discover_managed_server_tools_if_needed(
        &self,
        server_id: &str,
    ) -> Result<usize, String> {
        self.discover_managed_server_tools_if_needed_for_auth_generation(server_id, None)
            .await
    }

    async fn discover_managed_server_tools_if_needed_for_auth_generation(
        &self,
        server_id: &str,
        expected_auth_generation: Option<u64>,
    ) -> Result<usize, String> {
        let Some(spec) = self
            .managed_plugin_servers
            .lock()
            .ok()
            .and_then(|g| g.get(server_id).cloned())
        else {
            return Err(format!(
                "Managed plugin MCP server `{server_id}` is not registered"
            ));
        };
        if !spec.catalog_tools.is_empty() {
            return Ok(spec.catalog_tools.len());
        }
        let auth_key = format!("plugin:{}:{}", spec.plugin_id, spec.server_id);
        let target_auth_generation = expected_auth_generation
            .unwrap_or_else(|| self.current_oauth_auth_generation(&auth_key));
        let fp = self.managed_discovery_fingerprint(&spec);
        let res = match tokio::time::timeout(
            MANAGED_PLUGIN_DISCOVERY_TIMEOUT,
            self.ensure_managed_server_started_for_auth_generation(
                server_id,
                Some(target_auth_generation),
            ),
        )
        .await
        {
            Ok(inner) => inner,
            Err(_) => Err(format!(
                "Timed out discovering tools for plugin MCP server `{server_id}`"
            )),
        };
        let gens = self
            .oauth_auth_generations
            .lock()
            .map_err(|e| e.to_string())?;
        if gens.get(&auth_key).copied().unwrap_or(0) != target_auth_generation {
            return res;
        }
        let managed = self
            .managed_plugin_servers
            .lock()
            .map_err(|e| e.to_string())?;
        if !managed
            .get(server_id)
            .is_some_and(|current| Arc::ptr_eq(current, &spec))
        {
            return res;
        }
        if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
            g.insert(server_id.to_string(), fp);
        }
        if let Err(ref err) = res {
            self.record_diag(server_id, |d| {
                d.last_error = Some(redact_sensitive_text(err));
            });
        }
        res
    }

    /// Forces a fresh tool discovery pass (e.g., after OAuth authentication or config update).
    pub async fn refresh_managed_server_tools(&self, server_id: &str) -> Result<usize, String> {
        if let Ok(mut g) = self.plugin_discovery_attempted.lock() {
            g.remove(server_id);
        }
        let _ = self.stop_server(server_id).await;
        self.discover_managed_server_tools_if_needed(server_id)
            .await
    }

    /// Lazily warms/refreshes uncached plugin-managed MCP servers allowed by `scope`
    /// asynchronously outside sync `ToolProvider::sets()`. Returns the number of cached
    /// tools visible to `scope` after refresh.
    pub async fn refresh_tool_catalog_for_scope(&self, scope: &McpToolScope) -> usize {
        let global_mcp_enabled = self.mcp_enabled_cache.load(Ordering::Acquire);
        let candidates =
            self.managed_servers_needing_discovery_for_scope(scope, global_mcp_enabled);
        for spec in candidates {
            let _ = self
                .discover_managed_server_tools_if_needed(&spec.server_id)
                .await;
        }
        self.cached_tool_definitions_for_scope(scope).len()
    }

    pub async fn discover_missing_managed_plugin_tools(&self) {
        let _ = self
            .refresh_tool_catalog_for_scope(&McpToolScope::global())
            .await;
    }

    /// Invokes a tool on a registered plugin-managed MCP server, starting it on demand if needed.
    /// Applies CUA contract argument normalization, snapshot-target validation, and structured
    /// result projections for `cua-driver` and `freefall` servers.
    pub async fn call_managed_plugin_tool(
        &self,
        server_id: &str,
        original_tool_name: &str,
        args: Value,
    ) -> Result<Value, String> {
        let (plugin_id, policy) = {
            let guard = self
                .managed_plugin_servers
                .lock()
                .map_err(|_| "Plugin tool catalog unavailable")?;
            let spec = guard
                .get(server_id)
                .ok_or("Plugin MCP server is no longer registered")?;
            (spec.plugin_id.clone(), spec.tool_policy(original_tool_name))
        };
        if policy == Some("deny") {
            return Err(format!(
                "Tool `{original_tool_name}` on `{server_id}` is denied by plugin policy"
            ));
        }

        let is_cua =
            crate::plugins::cua_adapter::is_computer_use_server(Some(&plugin_id), server_id);
        let prepared_args = if is_cua {
            crate::plugins::cua_adapter::prepare_cua_tool_arguments(original_tool_name, &args)?
        } else {
            args
        };

        self.ensure_managed_server_started(server_id).await?;
        match self
            .call_tool(server_id, original_tool_name, prepared_args)
            .await
        {
            Ok(raw) if is_cua => Ok(crate::plugins::cua_adapter::apply_cua_result_projections(
                original_tool_name,
                raw,
            )),
            Err(err)
                if err.starts_with("mcp stdio server closed stdout")
                    || err.starts_with("mcp stdio write failed")
                    || err.starts_with("mcp stdio flush failed")
                    || err.starts_with("mcp stdio read failed") =>
            {
                // A lost reply does not prove the action failed. Retire the
                // helper, but never resend a click, keystroke or other call.
                self.stop_server(server_id).await;
                Err("Plugin connection lost. Check the effect before retrying.".into())
            }
            result => result,
        }
    }

    /// Lists all active MCP tools formatted for `NativeLlmEngine` chat completions.
    pub async fn list_active_tool_definitions_for_chat(&self) -> Vec<ToolDefinition> {
        let scope = McpToolScope::global();
        let _ = self.refresh_tool_catalog_for_scope(&scope).await;
        self.cached_tool_definitions_for_scope(&scope)
    }

    /// Non-blocking snapshot fallback returning active chat tool definitions from the
    /// in-memory cache with ZERO `tokio::task::block_in_place`.
    pub fn list_active_tool_definitions_for_chat_sync(&self) -> Vec<ToolDefinition> {
        self.cached_tool_definitions_for_scope(&McpToolScope::global())
    }

    fn find_managed_tool_route(
        &self,
        server_name: Option<&str>,
        tool_name: &str,
    ) -> Result<Option<(String, String)>, String> {
        let global_mcp_enabled = self.mcp_enabled_cache.load(Ordering::Acquire);
        self.find_managed_tool_route_for_scope(
            &McpToolScope::global(),
            global_mcp_enabled,
            server_name,
            tool_name,
        )
    }

    fn find_managed_tool_route_for_scope(
        &self,
        scope: &McpToolScope,
        global_mcp_enabled: bool,
        server_name: Option<&str>,
        tool_name: &str,
    ) -> Result<Option<(String, String)>, String> {
        let managed = self
            .managed_plugin_servers
            .lock()
            .map_err(|e| e.to_string())?;
        if let Some(server) = server_name {
            let Some(spec) = managed.get(server) else {
                return Ok(None);
            };
            if !scope.allows_server(server, true, global_mcp_enabled) {
                return Err(format!(
                    "MCP server `{server}` is not allowed in this session scope"
                ));
            }
            let orig_name = spec
                .tool_prefix
                .as_deref()
                .and_then(|prefix| tool_name.strip_prefix(prefix))
                .unwrap_or(tool_name);
            if !scope.allows_tool(tool_name, orig_name) {
                return Err(format!(
                    "MCP tool `{tool_name}` is not allowed in this session scope"
                ));
            }
            return Ok(Some((spec.server_id.clone(), orig_name.to_string())));
        }
        let discovered = self
            .discovered_plugin_tools
            .lock()
            .map_err(|e| e.to_string())?;
        let running_cache = self.running_tools_cache.read().map_err(|e| e.to_string())?;
        let mut route = None;
        for spec in managed.values() {
            if !scope.allows_server(&spec.server_id, true, global_mcp_enabled) {
                continue;
            }
            let orig_name = if let Some(prefix) = &spec.tool_prefix {
                let Some(name) = tool_name.strip_prefix(prefix) else {
                    continue;
                };
                name
            } else {
                let known = spec
                    .catalog_tools
                    .iter()
                    .chain(discovered.get(&spec.server_id).into_iter().flatten())
                    .chain(
                        running_cache
                            .get(&spec.server_id)
                            .map(|st| st.raw_tools.as_slice())
                            .into_iter()
                            .flatten(),
                    )
                    .any(|t| t["name"] == tool_name);
                if !known {
                    continue;
                }
                tool_name
            };
            if !scope.allows_tool(tool_name, orig_name) {
                continue;
            }
            if route.is_some() {
                return Err(format!(
                    "Ambiguous MCP tool `{tool_name}`; specify a server"
                ));
            }
            route = Some((spec.server_id.clone(), orig_name.to_string()));
        }
        Ok(route)
    }

    /// Invokes an MCP tool strictly within `scope`, preventing unauthorized cross-session
    /// or child-subagent calls even if the caller knows another server's tool name.
    pub async fn call_tool_for_scope(
        &self,
        scope: &McpToolScope,
        server_name: Option<&str>,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let server_name = server_name.filter(|s| !s.is_empty());
        let global_mcp_enabled = self.mcp_enabled_cache.load(Ordering::Acquire);
        if server_name.is_none()
            && !self
                .managed_servers_needing_discovery_for_scope(scope, global_mcp_enabled)
                .is_empty()
        {
            let _ = self.refresh_tool_catalog_for_scope(scope).await;
        }
        let managed = self.find_managed_tool_route_for_scope(
            scope,
            global_mcp_enabled,
            server_name,
            tool_name,
        )?;
        let target = if let Some(server) = server_name {
            if managed.is_none() {
                if !scope.allows_server(server, false, global_mcp_enabled) {
                    return Err(format!(
                        "MCP server `{server}` is not allowed in this session scope"
                    ));
                }
                if !scope.allows_tool(tool_name, tool_name) {
                    return Err(format!(
                        "MCP tool `{tool_name}` is not allowed in this session scope"
                    ));
                }
            }
            Some(server.to_string())
        } else {
            let running = self.running.lock().await;
            let mut target = None;
            let mut unavailable = None;
            for (server, state) in running.iter() {
                if state.identity.server_id.starts_with("plugin:")
                    || !scope.allows_server(server, false, global_mcp_enabled)
                    || !state.tools.iter().any(|tool| tool["name"] == tool_name)
                    || !scope.allows_tool(tool_name, tool_name)
                {
                    continue;
                }
                if !state.is_model_callable() {
                    unavailable = Some(server.clone());
                    continue;
                }
                if target.is_some() || managed.is_some() {
                    return Err(format!(
                        "Ambiguous MCP tool `{tool_name}`; specify a server"
                    ));
                }
                target = Some(server.clone());
            }
            // Preserve the missing-credentials diagnostic for built-in servers.
            target.or(unavailable)
        };
        if let Some((id, name)) = managed {
            return self
                .call_managed_plugin_tool(&id, &name, args.clone())
                .await;
        }
        let server =
            target.ok_or_else(|| format!("No running MCP server exposes tool `{tool_name}`"))?;
        self.call_tool(&server, tool_name, args.clone()).await
    }

    /// Explicit calls stay on their selected server. Check bare names again at
    /// dispatch, since discovery and approval may have changed the available tools.
    pub async fn call_tool_for_chat(
        &self,
        server_name: Option<&str>,
        tool_name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        self.call_tool_for_scope(&McpToolScope::global(), server_name, tool_name, args)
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
                    state.identity.server_id.clone(),
                    state.sse_endpoint.clone(),
                    state.sse_session.as_ref().map(Arc::clone),
                    state.base_url.clone(),
                    state.session_id.clone(),
                    state.headers.clone(),
                ))
            } else {
                None
            };
            (
                state.era.clone(),
                state.stdio.as_ref().map(Arc::clone),
                remote,
            )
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
                let (key, sse_ep, sse_session, base_url, sid, headers) =
                    remote_clone.ok_or_else(|| "remote MCP endpoint missing".to_string())?;
                self.send_remote_rpc(
                    &key,
                    base_url.as_deref(),
                    sse_ep.as_deref(),
                    sse_session.as_deref(),
                    sid.as_deref(),
                    &headers,
                    "tools/call",
                    json!({ "name": tool_name, "arguments": args }),
                )
                .await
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

    async fn query_external_knowledge(
        &self,
        server: &str,
        env: &Value,
        args: &Value,
    ) -> Result<Value, String> {
        let query = args["query"]
            .as_str()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or("Missing knowledge query")?;
        let configs = env["configs"]
            .as_array()
            .ok_or("No knowledge sources configured")?;
        let enabled: Vec<_> = configs
            .iter()
            .filter(|item| {
                item["enabled"] == true
                    || item["enabled"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case("true"))
            })
            .collect();
        let config = match args["source"].as_str() {
            Some(name) => enabled
                .iter()
                .find(|item| item["description"] == name)
                .copied()
                .ok_or("Knowledge source not found or disabled")?,
            None => match enabled.as_slice() {
                [only] => *only,
                [] => return Err("No knowledge source is enabled".into()),
                _ => {
                    let choices: Vec<_> = enabled.iter().map(|item| &item["description"]).collect();
                    return Err(format!("Select a source: {}", json!(choices)));
                }
            },
        };
        let required = |key: &str| {
            config[key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("Missing {server} {key}"))
        };
        let endpoint = required("endpoint")?.trim_end_matches('/');
        let api_key = required("apiKey")?;
        let top_k = args["topK"]
            .as_u64()
            .or_else(|| args["limit"].as_u64())
            .unwrap_or(6)
            .clamp(1, 50);
        let (url, payload) = match server {
            "difyKnowledge" => {
                let dataset = required("datasetId")?;
                let body = json!({"query":query,"retrieval_model":{
                    "search_method":"semantic_search","reranking_enable":false,
                    "top_k":top_k,"score_threshold_enabled":false,"score_threshold":null
                }});
                (format!("{endpoint}/datasets/{dataset}/retrieve"), body)
            }
            "ragflowKnowledge" => {
                let datasets = config["datasetIds"]
                    .as_array()
                    .filter(|ids| {
                        !ids.is_empty()
                            && ids
                                .iter()
                                .all(|id| id.as_str().is_some_and(|s| !s.trim().is_empty()))
                    })
                    .ok_or("Missing RAGFlow datasets")?;
                let body = json!({"question":query,"dataset_ids":datasets,"page_size":top_k});
                (format!("{endpoint}/api/v1/retrieval"), body)
            }
            "fastGptKnowledge" => {
                // FastGPT's limit is a token budget. Apply the result count after retrieval.
                let body = json!({"datasetId":required("datasetId")?,"text":query,
                    "limit":20000,"searchMode":"embedding","usingReRank":false});
                (format!("{endpoint}/core/dataset/searchTest"), body)
            }
            _ => return Err("Unknown knowledge server".into()),
        };
        let response = self
            .http_client(20)?
            .post(url)
            .bearer_auth(api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("{server} request failed: {}", e.without_url()))?;
        if !response.status().is_success() {
            return Err(format!(
                "{server} request failed: HTTP {}",
                response.status()
            ));
        }
        let mut body: Value = response
            .json()
            .await
            .map_err(|_| format!("Invalid {server} response"))?;
        let path = match server {
            "difyKnowledge" if body.get("error").is_none_or(Value::is_null) => "/records",
            "ragflowKnowledge" if body["code"] == 0 => "/data/chunks",
            "fastGptKnowledge" if body["code"] == 200 => "/data/list",
            _ => return Err(format!("{server} returned an error")),
        };
        let hits = body
            .pointer_mut(path)
            .and_then(Value::as_array_mut)
            .ok_or_else(|| format!("Invalid {server} results"))?;
        hits.truncate(top_k as usize);
        Ok(json!({
            "content": [{ "type": "text", "text": body.to_string() }],
            "structuredContent":body,
            "isError":false,
        }))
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
                let hits = self.knowledge.query_tool(args).await?;
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&hits).unwrap_or_default() }],
                    "structuredContent": { "results": hits },
                    "isError": false,
                }))
            }
            (
                "conversationSearch" | "deepchat-inmemory/conversation-search-server",
                "search_conversations",
            ) => {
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
                let api_key = resolve_builtin_server_api_key("bochaSearch", &env)?;
                let api_base = self.resolve_search_base_url(
                    "bochaSearch",
                    "https://api.bochaai.com",
                    "DEEPCHAT_BOCHA_SEARCH_BASE_URL",
                );
                self.bocha_web_search_with_base(&api_base, &api_key, q, count, "bochaSearch")
                    .await
            }
            ("deepchat-inmemory/deep-research-server", _) => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let count = args.get("count").and_then(Value::as_u64).unwrap_or(8);
                let api_key =
                    resolve_builtin_server_api_key("deepchat-inmemory/deep-research-server", &env)?;
                let api_base = self.resolve_search_base_url(
                    "deepchat-inmemory/deep-research-server",
                    "https://api.bochaai.com",
                    "DEEPCHAT_BOCHA_SEARCH_BASE_URL",
                );
                self.bocha_web_search_with_base(
                    &api_base,
                    &api_key,
                    q,
                    count,
                    "deepchat-inmemory/deep-research-server",
                )
                .await
            }
            ("braveSearch", "brave_local_search") => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                let count = args.get("count").and_then(Value::as_u64).unwrap_or(5);
                let api_key = resolve_builtin_server_api_key("braveSearch", &env)?;
                let api_base = self.resolve_search_base_url(
                    "braveSearch",
                    "https://api.search.brave.com",
                    "DEEPCHAT_BRAVE_SEARCH_BASE_URL",
                );
                let (results, is_local) = self
                    .brave_local_search_with_base(
                        &api_base,
                        &api_key,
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
                let api_key = resolve_builtin_server_api_key("braveSearch", &env)?;
                let api_base = self.resolve_search_base_url(
                    "braveSearch",
                    "https://api.search.brave.com",
                    "DEEPCHAT_BRAVE_SEARCH_BASE_URL",
                );
                let results = self
                    .brave_web_search_with_base(
                        &api_base,
                        &api_key,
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
                let api_key = resolve_builtin_server_api_key("contextSearch", &env)?;
                let api_base = self.resolve_search_base_url(
                    "contextSearch",
                    "https://api.context.dev",
                    "DEEPCHAT_CONTEXT_SEARCH_BASE_URL",
                );
                let endpoint = format!("{}/v1/search", api_base.trim_end_matches('/'));
                let resp = self
                    .http_client(20)?
                    .post(&endpoint)
                    .bearer_auth(&api_key)
                    .json(&json!({ "query": q }))
                    .send()
                    .await
                    .map_err(|e| {
                        format!(
                            "Context search failed: {}",
                            redact_sensitive_text(&e.to_string())
                        )
                    })?;
                let status = resp.status();
                if status.as_u16() == 401 || status.as_u16() == 403 {
                    return Err(format!(
                        "Context Search API authentication failed (HTTP {}): verify env.apiKey in Settings > MCP > contextSearch.",
                        status.as_u16()
                    ));
                }
                if !status.is_success() {
                    return Err(format!(
                        "Context Search API error: HTTP {}",
                        status.as_u16()
                    ));
                }
                let body: Value = resp
                    .json()
                    .await
                    .map_err(|e| format!("Context search response parse failed: {e}"))?;
                Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&body).unwrap_or_default() }],
                    "structuredContent": body,
                    "isError": false,
                }))
            }
            ("difyKnowledge", "dify_retrieve")
            | ("ragflowKnowledge", "ragflow_retrieve")
            | ("fastGptKnowledge", "fastgpt_retrieve") => {
                self.query_external_knowledge(server_name, &env, args).await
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
        let env_ref = active
            .map(|a| &a.env)
            .or_else(|| cfg.get("env"))
            .unwrap_or(&Value::Null);
        let cred_availability = check_builtin_server_credential(server_name, env_ref);
        let missing_required_config = cred_availability.is_missing();
        let model_callable = active.is_some() && !missing_required_config;
        Ok(json!({
            "serverName": server_name,
            "serverId": server_id,
            "configGeneration": config_gen,
            "running": active.is_some(),
            "missingRequiredConfig": missing_required_config,
            "modelCallable": model_callable,
            "credentialStatus": cred_availability.status_code(),
            "protocolEra": active.map(|a| json!(a.era)).unwrap_or(Value::Null),
            "authMode": auth_mode,
            "authStatus": if self.load_server_token(server_id).is_some() { "authenticated" } else { "unauthenticated" },
            "storageMode": if self.master_key.is_some() { "safeStorage" } else { "memoryOnly" },
            "cachedToolCount": active.map(|a| a.callable_tools().len()).unwrap_or(0),
            "declaredToolCount": active.map(|a| a.tools.len()).unwrap_or(0),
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
        let env_ref = active
            .map(|a| &a.env)
            .or_else(|| cfg.get("env"))
            .unwrap_or(&Value::Null);
        let cred_availability = check_builtin_server_credential(&server_name, env_ref);
        let missing_required_config = cred_availability.is_missing();
        let model_callable = active.is_some() && !missing_required_config;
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
            "missingRequiredConfig": missing_required_config,
            "modelCallable": model_callable,
            "credentialStatus": cred_availability.status_code(),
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
        } else if active.is_some() && missing_required_config {
            diag["lastError"] = json!(missing_api_key_error(&server_name));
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
        if let Some(ctx) = self.ctx.get()
            && let Ok(reg_val) = ctx.host.register_sandbox_view(view_id, "html", html, csp)
        {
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
        Err("SandboxHttpServer registrar unavailable".to_string())
    }

    fn resolve_valid_sandbox_url(&self, view_id: &str, html: &str, csp: Option<&str>) -> String {
        if let Ok((_, url)) = self.register_sandbox_html(view_id, html, csp)
            && is_valid_mcp_sandbox_url(&url)
        {
            return url;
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
            || cur.get("configGeneration").and_then(Value::as_u64)
                != Some(binding.config_generation)
            || cur.get("bindingHash").and_then(Value::as_str) != Some(binding.binding_hash.as_str())
        {
            return Err("MCP App binding invalidated due to server reconfiguration".into());
        }
        self.call_tool(target_server, tool_name, args).await
    }

    pub fn suspend_app_view_polling(&self, view_id: &str) {
        if let Ok(mut g) = self.app_bindings.lock()
            && let Some(b) = g.get_mut(view_id)
        {
            b.polling_suspended = true;
        }
        if let Ok(mut g) = self.app_views.lock()
            && let Some(v) = g.get_mut(view_id)
        {
            v.binding.polling_suspended = true;
        }
    }

    fn clear_server_token(&self, server_id: &str) {
        let mut pending = self
            .oauth_refreshes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(grant) = self
            .server_grant(server_id)
            .and_then(|v| v["grantId"].as_str().map(str::to_owned))
        {
            pending.remove(&grant);
        }
        if let Ok(mut tokens) = self.memory_tokens.lock() {
            tokens.remove(server_id);
        }
        let _ = self.delete_mcp_setting(&format!("oauth:{server_id}"));
    }

    pub fn save_server_token(&self, server_id: &str, token: &str) -> Result<(), String> {
        let mut pending = self
            .oauth_refreshes
            .lock()
            .map_err(|_| "OAuth state unavailable")?;
        if let Some(grant) = self
            .server_grant(server_id)
            .and_then(|v| v["grantId"].as_str().map(str::to_owned))
        {
            pending.remove(&grant);
        }
        self.store_token(server_id, token)
    }

    fn store_token(&self, server_id: &str, token: &str) -> Result<(), String> {
        self.oauth_callback_context().store_token(server_id, token)
    }

    #[cfg(test)]
    fn save_server_oauth_tokens(&self, server_id: &str, payload: &Value) -> Result<(), String> {
        self.oauth_callback_context()
            .save_server_oauth_tokens(server_id, payload)
    }

    fn server_grant(&self, server_id: &str) -> Option<Value> {
        self.oauth_callback_context().server_grant(server_id)
    }

    pub fn load_server_token(&self, server_id: &str) -> Option<String> {
        self.oauth_callback_context().load_server_token(server_id)
    }

    fn access_token(grant: &Value) -> Option<&str> {
        grant
            .get("accessToken")
            .or_else(|| grant.get("access_token"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    fn note_oauth_rejection(&self, key: &str, lease: Option<&str>, status: u16) {
        let Some(id) = lease.filter(|_| status == 401) else {
            return;
        };
        let Ok(mut pending) = self.oauth_refreshes.lock() else {
            return;
        };
        let Some(mut grant) = self.server_grant(key).filter(|g| g["grantId"] == id) else {
            return;
        };
        grant["rejected"] = json!(true);
        let _ = self.store_token(key, &grant.to_string());
        pending.entry(id.into()).or_default();
    }

    async fn renew_remote_grant(&self, key: &str, grant: &Value) -> Result<(), String> {
        let updated = self.refresh_oauth_grant(grant.clone()).await;
        // A sign-out or replacement while the endpoint was in flight wins.
        let mut pending = self
            .oauth_refreshes
            .lock()
            .map_err(|_| "OAuth state unavailable")?;
        if !self
            .server_grant(key)
            .is_some_and(|g| g["grantId"] == grant["grantId"])
        {
            return Err("MCP authorization changed during refresh".into());
        }
        let id = grant["grantId"].as_str().ok_or("Missing OAuth grant ID")?;
        match updated {
            Ok(Some(mut next)) => {
                next["rejected"] = json!(false);
                self.store_token(key, &next.to_string())?;
                pending.remove(id);
                Ok(())
            }
            Ok(None) => {
                let msg = "MCP authorization requires sign-in";
                self.set_auth_error_state(key, msg);
                self.store_token(
                    key,
                    &json!({"grantId":id,"requiresSignIn":true}).to_string(),
                )?;
                pending.remove(id);
                Err(msg.into())
            }
            Err(err) => {
                // Existing waiters keep the completed cell. A later call can retry.
                pending.insert(id.into(), Arc::default());
                Err(err)
            }
        }
    }

    async fn authorize_remote(
        &self,
        key: &str,
        base: &str,
        headers: &mut HashMap<String, String>,
    ) -> Result<Option<String>, String> {
        if headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("authorization"))
        {
            return Ok(None);
        }
        let (mut grant, refresh) = {
            let mut pending = self
                .oauth_refreshes
                .lock()
                .map_err(|_| "OAuth state unavailable")?;
            let Some(mut grant) = self.server_grant(key) else {
                return Ok(None);
            };
            if grant["requiresSignIn"] == true {
                return Err("MCP authorization requires sign-in".into());
            }
            if grant["baseUrl"].as_str().is_some_and(|url| url != base) {
                return Err("MCP authorization does not match this server".into());
            }
            // Older interactive records have no lease or trusted refresh endpoint.
            // Give them a stable ID, but never infer where to send a refresh token.
            if grant["grantId"].as_str().is_none()
                && ["expiresAt", "refreshToken", "tokenType", "updatedAt"]
                    .iter()
                    .any(|k| grant.get(*k).is_some())
            {
                grant["grantId"] = json!(uuid::Uuid::new_v4().to_string());
                grant["baseUrl"] = json!(base);
                self.store_token(key, &grant.to_string())?;
            }
            let refresh = grant["grantId"].as_str().and_then(|id| {
                if grant["rejected"] == true
                    || grant["expiresAt"].as_i64().is_some_and(|at| at <= now_ms())
                {
                    pending.entry(id.into()).or_default();
                }
                pending.get(id).cloned()
            });
            (grant, refresh)
        };
        if let Some(refresh) = refresh {
            refresh
                .get_or_init(|| self.renew_remote_grant(key, &grant))
                .await
                .clone()?;
            grant = self
                .server_grant(key)
                .ok_or("MCP authorization was revoked")?;
            if grant["requiresSignIn"] == true || grant["rejected"] == true {
                return Err("MCP authorization requires sign-in".into());
            }
        }
        if grant["baseUrl"].as_str().is_some_and(|url| url != base) {
            return Err("MCP authorization does not match this server".into());
        }
        let token = Self::access_token(&grant).ok_or("MCP authorization required")?;
        headers.insert("Authorization".into(), format!("Bearer {token}"));
        Ok(grant["grantId"].as_str().map(str::to_owned))
    }

    async fn refresh_oauth_grant(&self, mut grant: Value) -> Result<Option<Value>, String> {
        let missing = "MCP authorization requires sign-in";
        if ["refreshToken", "clientId", "tokenEndpoint"]
            .iter()
            .any(|k| grant[*k].as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Ok(None);
        }
        let endpoint = grant["tokenEndpoint"]
            .as_str()
            .filter(|url| is_allowed_oauth_url(url))
            .ok_or(missing)?;
        let body = {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.append_pair("grant_type", "refresh_token");
            form.append_pair(
                "refresh_token",
                grant["refreshToken"].as_str().ok_or(missing)?,
            );
            form.append_pair("client_id", grant["clientId"].as_str().ok_or(missing)?);
            if let Some(secret) = grant["clientSecret"].as_str() {
                form.append_pair("client_secret", secret);
            }
            if let Some(resource) = grant["resource"].as_str() {
                form.append_pair("resource", resource);
            }
            form.finish()
        };
        let client = self
            .http_client_builder(20)?
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "OAuth client unavailable")?;
        let res = client
            .post(endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| "MCP OAuth refresh failed")?;
        if matches!(res.status().as_u16(), 400 | 401 | 403) {
            return Ok(None);
        }
        if !res.status().is_success() {
            return Err(format!(
                "MCP OAuth refresh failed (HTTP {})",
                res.status().as_u16()
            ));
        }
        let body: Value = res
            .json()
            .await
            .map_err(|_| "Invalid MCP OAuth refresh response")?;
        grant["accessToken"] = json!(Self::access_token(&body).ok_or(missing)?);
        if let Some(rt) = body["refresh_token"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            grant["refreshToken"] = json!(rt);
        }
        grant["updatedAt"] = json!(now_ms());
        grant["expiresAt"] = json!(
            body["expires_in"]
                .as_i64()
                .filter(|n| *n > 0)
                .and_then(|n| n.checked_mul(1000))
                .and_then(|ms| now_ms().checked_add(ms))
        );
        grant["grantId"] = json!(uuid::Uuid::new_v4().to_string());
        Ok(Some(grant))
    }

    fn compute_auth_state(&self, server_id: &str, cfg: &Value) -> &'static str {
        self.oauth_callback_context()
            .compute_auth_state(server_id, cfg)
    }

    fn build_server_auth_status(
        &self,
        server_name: &str,
        server_id: &str,
        cfg: &Value,
        error: Option<String>,
    ) -> Value {
        self.oauth_callback_context()
            .build_server_auth_status(server_name, server_id, cfg, error)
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
            )
                && let Ok(rows) = stmt.query_map(params![message_id], |r| {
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
                                    && found_html.is_empty() {
                                        found_html = h.to_string();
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
                if let Some(content_str) = raw
                    && let Ok(Value::Array(blocks)) = serde_json::from_str::<Value>(&content_str)
                {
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
                                    } else if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                                        if let Some(h) = parsed.get("html").and_then(Value::as_str)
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
                                                    sections.push(json!({ "id": sid, "html": sh }));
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
                    if let Some(cfg_str) = raw
                        && let Ok(cfg) = serde_json::from_str::<Value>(&cfg_str)
                        && let Some(arr) = cfg.get("enabledMcpServerIds").and_then(Value::as_array)
                    {
                        let selections: Vec<String> = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect();
                        return Ok(json!({ "selections": selections }));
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
                let plugin_db_names: HashSet<String> = self
                    .list_server_configs()
                    .map(|cfgs| {
                        cfgs.into_iter()
                            .filter(|(n, c)| is_plugin_owned_mcp_config(n, c))
                            .map(|(n, _)| n)
                            .collect()
                    })
                    .unwrap_or_default();
                let running = self.running.lock().await;
                let clients: Vec<Value> = running
                    .values()
                    .filter(|s| {
                        !managed_names.contains(&s.name) && !plugin_db_names.contains(&s.name)
                    })
                    .map(|s| {
                        let missing_required_config = s.missing_required_config();
                        let model_callable = s.is_model_callable();
                        let tools: Vec<Value> = s
                            .callable_tools()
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
                            "missingRequiredConfig": missing_required_config,
                            "modelCallable": model_callable,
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
                match self.save_server_config_with_revision(name, cfg) {
                    Ok((saved, saved_rev)) => {
                        if saved
                            .get("enabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                            && self.get_mcp_enabled_sync()
                        {
                            let _ = self.start_server_auto(name, Some(saved_rev)).await;
                        }
                        self.emit_config_changed();
                        Some(Ok(json!({ "result": { "status": "added" } })))
                    }
                    Err(e) => Some(Err(e)),
                }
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
                match self.update_existing_server_config_with_revision(name, |cur| {
                    if is_builtin_inmemory_server(cur) {
                        apply_builtin_server_update(name, cur, &patch)?;
                    } else if let (Some(cm), Some(pm)) = (cur.as_object_mut(), patch.as_object()) {
                        for (k, v) in pm {
                            cm.insert(k.clone(), v.clone());
                        }
                    }
                    Ok(())
                }) {
                    Ok((prev_cfg, saved, saved_rev, was_pending_manual_while_disabled)) => {
                        let explicit_enabled = patch.get("enabled").and_then(Value::as_bool);
                        let _ = self
                            .reconcile_updated_server(
                                name,
                                &prev_cfg,
                                &saved,
                                explicit_enabled,
                                saved_rev,
                                was_pending_manual_while_disabled,
                            )
                            .await;
                        self.emit_config_changed();
                        Some(Ok(json!({ "updated": true })))
                    }
                    Err(e) => Some(Err(e)),
                }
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
                match self.remove_server_config_and_stop(name, false).await {
                    Ok(()) => Some(Ok(json!({ "removed": true }))),
                    Err(e) => Some(Err(e)),
                }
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
                let saved_rev = self
                    .update_existing_server_config_with_revision(name, |cfg| {
                        cfg["enabled"] = json!(enabled);
                        Ok(())
                    })
                    .ok()
                    .map(|(_, _, rev, _)| rev);
                if enabled {
                    let _ = self
                        .start_server_with_mode(name, ServerStartMode::Manual, saved_rev)
                        .await;
                } else {
                    let _ = self
                        .stop_server_with_expected_revision(name, saved_rev)
                        .await;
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
                Some(
                    self.start_server(name)
                        .await
                        .map(|_| json!({ "started": true })),
                )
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
                match self.save_server_config_with_revision(name, internal_cfg) {
                    Ok((saved, saved_rev)) => {
                        if saved
                            .get("enabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                            && self.get_mcp_enabled_sync()
                        {
                            let _ = self.start_server_auto(name, Some(saved_rev)).await;
                        }
                        self.emit_config_changed();
                        let is_running = self.running.lock().await.contains_key(name);
                        let server = self.build_public_server(name, &saved, is_running);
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
                match self.update_existing_server_config_with_revision(name, |cur| {
                    if is_builtin_inmemory_server(cur) {
                        let mut mapped_patch = json!({});
                        apply_public_updates_to_internal(&mut mapped_patch, &updates);
                        apply_builtin_server_update(name, cur, &mapped_patch)?;
                    } else {
                        apply_public_updates_to_internal(cur, &updates);
                    }
                    Ok(())
                }) {
                    Ok((prev_cfg, saved, saved_rev, was_pending_manual_while_disabled)) => {
                        let explicit_enabled = updates.get("enabled").and_then(Value::as_bool);
                        let is_running = self
                            .reconcile_updated_server(
                                name,
                                &prev_cfg,
                                &saved,
                                explicit_enabled,
                                saved_rev,
                                was_pending_manual_while_disabled,
                            )
                            .await;
                        self.emit_config_changed();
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
                let (_, saved, saved_rev, _) = match self
                    .update_existing_server_config_with_revision(name, |cfg| {
                        cfg["enabled"] = json!(enabled);
                        Ok(())
                    }) {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                };
                if enabled {
                    let _ = self
                        .start_server_with_mode(name, ServerStartMode::Manual, Some(saved_rev))
                        .await;
                } else {
                    let _ = self.stop_server_for_revision(name, saved_rev).await;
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
                match self.remove_server_config_and_stop(name, true).await {
                    Ok(()) => Some(Ok(json!({ "serverName": name, "removed": true }))),
                    Err(e) => Some(Err(e)),
                }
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
                    if !state.is_model_callable() {
                        continue;
                    }
                    for t in state.callable_tools() {
                        let tname = t.get("name").and_then(Value::as_str).unwrap_or("");
                        if let Some(ref allowed) = filter_tools
                            && !allowed.contains(tname)
                            && !allowed.contains(sname)
                        {
                            continue;
                        }
                        defs.push(self.build_tool_definition(state, t));
                    }
                }
                Some(Ok(json!({ "tools": defs })))
            }
            "mcp.callTool" => {
                let (tool_call_id, server_name, tool_name, args) =
                    if let Some(req) = input.get("request") {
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
                        let content_items = raw.get("content").cloned().unwrap_or_else(
                            || json!([{ "type": "text", "text": raw.to_string() }]),
                        );
                        let content_str = flatten_mcp_content(&content_items);
                        let is_error = raw.get("isError").and_then(Value::as_bool).unwrap_or(false);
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
                let args = input.get("args").cloned().unwrap_or_else(|| json!({}));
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
                match self.start_oauth_flow(sid, &sname, &cfg, None).await {
                    Ok(status) => {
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
                    Err(e) => {
                        if e.state_updated {
                            let status = self.build_server_auth_status(
                                &sname,
                                sid,
                                &cfg,
                                Some(e.message.clone()),
                            );
                            self.emit(
                                "mcp.server.auth.changed",
                                json!({
                                    "serverName": sname,
                                    "status": status,
                                    "version": self.next_version(),
                                }),
                            );
                        }
                        Some(Err(e.message))
                    }
                }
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
                match self
                    .complete_oauth_flow(sid, &sname, &cfg, callback_url)
                    .await
                {
                    Ok(completed) => {
                        let status = self
                            .refresh_server_after_auth(
                                sid,
                                completed.auth_generation,
                                completed.status,
                            )
                            .await;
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
                    Err(e) => {
                        if e.state_updated {
                            let status = self.build_server_auth_status(
                                &sname,
                                sid,
                                &cfg,
                                Some(e.message.clone()),
                            );
                            self.emit(
                                "mcp.server.auth.changed",
                                json!({
                                    "serverName": sname,
                                    "status": status,
                                    "version": self.next_version(),
                                }),
                            );
                        }
                        Some(Err(e.message))
                    }
                }
            }
            "mcp.logoutServerAuth" => {
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                let (sname, cfg) = match self.find_server_by_id(sid) {
                    Ok(Some(v)) => v,
                    Ok(None) => return Some(Err(format!("MCP server not found: {sid}"))),
                    Err(e) => return Some(Err(e)),
                };
                self.invalidate_oauth_session(sid);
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
                let creds: Vec<Value> =
                    ["client_secret", "private_key", "enterprise_resource_secret"]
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
                let cred = input
                    .get("credential")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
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
                Some(Ok(
                    json!({ "status": self.get_enterprise_status_sync(pid) }),
                ))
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
                    && let Some(issuer) = prof.get("issuer").and_then(Value::as_str)
                    && let Some(ctx) = self.ctx.get()
                {
                    let _ = ctx.host.open_external(issuer);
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
                let req_id = input.get("requestId").and_then(Value::as_str).unwrap_or("");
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
                let req_id = input.get("requestId").and_then(Value::as_str).unwrap_or("");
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
                let desc = input
                    .get("descriptor")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let server_name = desc.get("serverName").and_then(Value::as_str).unwrap_or("");
                let server_id = desc.get("serverId").and_then(Value::as_str).unwrap_or("");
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
                if !resource_uri.is_empty()
                    && let Ok(res) = self
                        .server_rpc(
                            server_name,
                            "resources/read",
                            json!({ "uri": resource_uri }),
                        )
                        .await
                    && let Some(text) = res
                        .get("contents")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|c| c.get("text").and_then(Value::as_str))
                {
                    html = text.to_string();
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
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                let bid = input.get("blockId").and_then(Value::as_str).unwrap_or("");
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
                let mid = input.get("messageId").and_then(Value::as_str).unwrap_or("");
                let bid = input.get("blockId").and_then(Value::as_str).unwrap_or("");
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
                let args = input.get("arguments").cloned().unwrap_or_else(|| json!({}));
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
                        let is_error = raw.get("isError").and_then(Value::as_bool).unwrap_or(false);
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
                    .map(|s| s.callable_tools().to_vec())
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
                if let Ok(mut g) = self.app_bindings.lock()
                    && let Some(b) = g.get_mut(instance_id)
                {
                    b.polling_suspended = false;
                }
                if let Ok(mut g) = self.app_views.lock()
                    && let Some(v) = g.get_mut(instance_id)
                {
                    v.binding.polling_suspended = false;
                }
                Some(Ok(json!({ "retried": true })))
            }
            "mcp.apps.submitConsent" => {
                let req_id = input.get("requestId").and_then(Value::as_str).unwrap_or("");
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
                    let client = match self.http_client(4) {
                        Ok(client) => client,
                        Err(error) => return Some(Err(error)),
                    };
                    let mut fastest: Option<(u128, String)> = None;
                    for reg in CANDIDATE_NPM_REGISTRIES {
                        let started = std::time::Instant::now();
                        if let Ok(resp) = client.head(*reg).send().await
                            && (resp.status().is_success() || resp.status().as_u16() == 405)
                        {
                            let elapsed = started.elapsed().as_millis();
                            if fastest.as_ref().is_none_or(|(best, _)| elapsed < *best) {
                                fastest = Some((elapsed, (*reg).to_string()));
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
                let client = match self.http_client(15) {
                    Ok(client) => client,
                    Err(error) => return Some(Err(error)),
                };
                let resp = client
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
                let server_key = input.get("serverKey").and_then(Value::as_str).unwrap_or("");
                let api_key = self.get_router_api_key_sync();
                if api_key.is_empty() {
                    return Some(Err("McpRouter API key missing".into()));
                }
                let client = match self.http_client(15) {
                    Ok(client) => client,
                    Err(error) => return Some(Err(error)),
                };
                let resp = client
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

fn format_json_rpc_error(err: &Value) -> String {
    let message = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("MCP RPC error");
    match err.get("code").and_then(Value::as_i64) {
        Some(code) => format!("MCP RPC error ({code}): {message}"),
        None => message.to_string(),
    }
}

async fn read_rpc_http_response(
    resp: reqwest::Response,
    expected_id: u64,
) -> Result<Value, String> {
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
        while let Ok(Some(Ok(chunk))) = tokio::time::timeout_at(deadline, stream.next()).await {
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
                                return Err(format_json_rpc_error(err));
                            }
                            return msg
                                .get("result")
                                .cloned()
                                .ok_or_else(|| "MCP RPC response missing `result`".into());
                        }
                        if msg.get("result").is_some() && fallback_result.is_none() {
                            fallback_result = msg.get("result").cloned();
                        }
                    }
                }
            }
        }
        return fallback_result
            .ok_or_else(|| "MCP SSE response did not contain a JSON-RPC result".into());
    }

    let body_text = resp
        .text()
        .await
        .map_err(|e| format!("failed reading MCP RPC response: {e}"))?;
    if body_text.trim().is_empty() {
        return Err("empty MCP RPC response".into());
    }
    let body: Value =
        serde_json::from_str(&body_text).map_err(|e| format!("invalid MCP RPC JSON: {e}"))?;
    if let Some(err) = body.get("error") {
        return Err(format_json_rpc_error(err));
    }
    body.get("result")
        .cloned()
        .ok_or_else(|| "MCP RPC response missing `result`".into())
}

fn parse_sse_endpoint_line(
    line: &str,
    base_url: &str,
    is_sse_content_type: bool,
    pending_event: &mut Option<String>,
) -> Option<String> {
    if line.is_empty() {
        *pending_event = None;
        return None;
    }
    if let Some(ev) = line.strip_prefix("event:") {
        *pending_event = Some(ev.trim().to_string());
    } else if let Some(data) = line.strip_prefix("data:") {
        let target = data.trim();
        let is_endpoint = if is_sse_content_type {
            pending_event
                .as_deref()
                .is_none_or(|e| e.eq_ignore_ascii_case("endpoint"))
                && !target.starts_with('{')
                && !target.starts_with('[')
                && !target.chars().any(char::is_whitespace)
        } else {
            pending_event
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case("endpoint"))
        };
        if is_endpoint && !target.is_empty() {
            return Some(resolve_sse_endpoint(base_url, target));
        }
    }
    None
}

fn resolve_sse_endpoint(base_url: &str, target: &str) -> String {
    if target.starts_with("http://") || target.starts_with("https://") {
        return target.to_string();
    }
    if let Ok(base) = url::Url::parse(base_url)
        && let Ok(joined) = base.join(target)
    {
        return joined.to_string();
    }
    base_url.to_string()
}

fn extract_validated_tools(tools_res: &Value) -> Vec<Value> {
    let mut validated = Vec::new();
    if let Some(arr) = tools_res.get("tools").and_then(Value::as_array) {
        for t in arr {
            if let Some(schema) = t.get("inputSchema")
                && McpService::validate_json_schema(schema).is_err()
            {
                continue;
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
        raw.get("environment").cloned().unwrap_or_else(|| json!({})),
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
    for (count, (idx, _)) in s.char_indices().enumerate() {
        if count == max_chars {
            return (s[..idx].to_string(), true);
        }
    }
    (s.to_string(), false)
}

fn is_builtin_inmemory_server(cfg: &Value) -> bool {
    cfg.get("type").and_then(Value::as_str) == Some("inmemory")
        || cfg.get("source").and_then(Value::as_str) == Some("builtin")
}

fn server_runtime_config_changed(prev: &Value, next: &Value) -> bool {
    const RUNTIME_FIELDS: &[&str] = &[
        "type",
        "baseUrl",
        "customHeaders",
        "command",
        "args",
        "env",
        "inheritEnv",
        "customNpmRegistry",
        "cwd",
        "authorization",
        "forceLegacyWire",
        "protocolVersion",
    ];
    RUNTIME_FIELDS.iter().any(|k| {
        prev.get(*k).filter(|val| !val.is_null()) != next.get(*k).filter(|val| !val.is_null())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BuiltinRequiredCredentialSpec {
    primary_env_key: &'static str,
    accepted_env_keys: &'static [&'static str],
    label: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BuiltinCredentialAvailability {
    /// Built-in server does not require an API key credential to be model-callable.
    NotRequired,
    /// Required API key credential is present, non-placeholder, and well-formed.
    Configured(String),
    /// Required API key credential is empty, whitespace-only, placeholder, or malformed.
    Missing { reason: &'static str },
}

impl BuiltinCredentialAvailability {
    fn is_missing(&self) -> bool {
        matches!(self, Self::Missing { .. })
    }

    fn status_code(&self) -> &'static str {
        match self {
            Self::NotRequired => "not_required",
            Self::Configured(_) => "configured",
            Self::Missing { reason } => reason,
        }
    }
}

fn builtin_required_api_key_spec(server_name: &str) -> Option<BuiltinRequiredCredentialSpec> {
    match server_name {
        "braveSearch" => Some(BuiltinRequiredCredentialSpec {
            primary_env_key: "apiKey",
            accepted_env_keys: &["apiKey", "BRAVE_API_KEY"],
            label: "Brave Search",
        }),
        "bochaSearch" => Some(BuiltinRequiredCredentialSpec {
            primary_env_key: "apiKey",
            accepted_env_keys: &["apiKey", "BOCHA_API_KEY"],
            label: "Bocha Search",
        }),
        "contextSearch" => Some(BuiltinRequiredCredentialSpec {
            primary_env_key: "apiKey",
            accepted_env_keys: &["apiKey", "CONTEXT_API_KEY"],
            label: "Context Search",
        }),
        "deepchat-inmemory/deep-research-server" => Some(BuiltinRequiredCredentialSpec {
            primary_env_key: "BOCHA_API_KEY",
            accepted_env_keys: &["BOCHA_API_KEY", "apiKey"],
            label: "Deep Research",
        }),
        _ => None,
    }
}

fn is_placeholder_api_key(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    if (trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() >= 3)
        || (trimmed.starts_with("${") && trimmed.ends_with('}') && trimmed.len() >= 4)
        || (trimmed.starts_with("{{") && trimmed.ends_with("}}") && trimmed.len() >= 5)
        || trimmed.ends_with("...")
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("your_")
        || lower.starts_with("your-")
        || lower.starts_with("your ")
        || lower.starts_with("todo_")
        || lower.starts_with("todo-")
        || lower.starts_with("todo:")
        || lower.starts_with("todo ")
        || lower.contains("your_api_key")
        || lower.contains("your-api-key")
        || lower.contains("placeholder")
        || lower.contains("changeme")
        || lower.contains("change-me")
        || lower.contains("change_me")
        || lower.contains("replace-me")
        || lower.contains("replace_me")
        || lower.contains("replaceme")
    {
        return true;
    }
    if lower.len() >= 3 && lower.bytes().all(|b| b == b'x') {
        return true;
    }
    if let Some((_, suffix)) = lower.rsplit_once(['-', '_'])
        && suffix.len() >= 3
        && suffix.bytes().all(|b| b == b'x')
    {
        return true;
    }
    matches!(
        lower.as_str(),
        "todo"
            | "tbd"
            | "none"
            | "null"
            | "undefined"
            | "empty"
            | "api_key"
            | "api-key"
            | "apikey"
            | "secret"
            | "my_api_key"
            | "my-api-key"
            | "insert_api_key"
            | "insert-api-key"
            | "enter_api_key"
            | "enter-api-key"
            | "put_your_key_here"
    )
}

fn has_invalid_api_key_chars(raw: &str) -> bool {
    raw.trim()
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
}

/// Single shared credential availability check used by BOTH server/tool enumeration
/// (`list_active_tool_definitions_for_chat*`, `mcp.listToolDefinitions`, `mcp.getClients`,
/// diagnostics) AND runtime `call_tool` execution.
fn check_builtin_server_credential(
    server_name: &str,
    env: &Value,
) -> BuiltinCredentialAvailability {
    let Some(spec) = builtin_required_api_key_spec(server_name) else {
        return BuiltinCredentialAvailability::NotRequired;
    };
    let mut saw_placeholder = false;
    let mut saw_invalid = false;
    for key in spec.accepted_env_keys {
        if let Some(raw) = env.get(*key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if has_invalid_api_key_chars(trimmed) {
                saw_invalid = true;
                continue;
            }
            if is_placeholder_api_key(trimmed) {
                saw_placeholder = true;
                continue;
            }
            return BuiltinCredentialAvailability::Configured(trimmed.to_string());
        }
    }
    let reason = if saw_invalid {
        "invalid"
    } else if saw_placeholder {
        "placeholder"
    } else {
        "missing"
    };
    BuiltinCredentialAvailability::Missing { reason }
}

fn resolve_builtin_server_api_key(server_name: &str, env: &Value) -> Result<String, String> {
    match check_builtin_server_credential(server_name, env) {
        BuiltinCredentialAvailability::Configured(key) => Ok(key),
        BuiltinCredentialAvailability::Missing { .. }
        | BuiltinCredentialAvailability::NotRequired => Err(missing_api_key_error(server_name)),
    }
}

fn missing_api_key_error(server_name: &str) -> String {
    if let Some(spec) = builtin_required_api_key_spec(server_name) {
        format!(
            "{} API key is not configured (missing env.{}). Configure it in Settings > MCP > {server_name}.",
            spec.label, spec.primary_env_key
        )
    } else {
        format!(
            "API key is not configured for built-in MCP server `{server_name}`. Configure it in Settings > MCP > {server_name}."
        )
    }
}

fn is_loopback_http_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    parsed.scheme() == "http"
        && parsed.host_str().is_some_and(|h| {
            let lower = h.to_ascii_lowercase();
            matches!(lower.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
        })
}

/// Applies ONLY user-configurable updates (`env`, `enabled`, `disable`, `autoApprove`,
/// `descriptions`, `icons`, plus `args` for `buildInFileSystem`) to a built-in in-memory server,
/// while rejecting attempts to overwrite immutable built-in fields (`command`, `type`, `source`, etc.)
/// or save placeholder/malformed API keys.
fn apply_builtin_server_update(name: &str, cur: &mut Value, patch: &Value) -> Result<(), String> {
    let Some(pm) = patch.as_object() else {
        return Err("Invalid update payload: expected a JSON object".into());
    };
    let Some(cm) = cur.as_object_mut() else {
        return Err(format!("Corrupt server configuration for `{name}`"));
    };

    for immutable_key in [
        "command",
        "type",
        "source",
        "ownerPluginId",
        "pluginId",
        "managedByPlugin",
    ] {
        if let Some(next_val) = pm.get(immutable_key)
            && cm.get(immutable_key) != Some(next_val)
        {
            return Err(format!(
                "Cannot modify immutable field `{immutable_key}` on built-in MCP server `{name}`"
            ));
        }
    }

    if name != "buildInFileSystem"
        && let Some(next_args) = pm.get("args")
        && cm.get("args") != Some(next_args)
    {
        return Err(format!(
            "Cannot modify immutable field `args` on built-in MCP server `{name}`"
        ));
    }

    for transport_key in [
        "baseUrl",
        "customHeaders",
        "cwd",
        "inheritEnv",
        "customNpmRegistry",
        "authorization",
    ] {
        if let Some(next_val) = pm.get(transport_key) {
            let is_empty_noop = next_val.is_null()
                || next_val.as_str().is_some_and(|s| s.trim().is_empty())
                || next_val.as_object().is_some_and(|o| o.is_empty());
            if !is_empty_noop && cm.get(transport_key) != Some(next_val) {
                return Err(format!(
                    "Cannot modify immutable field `{transport_key}` on built-in MCP server `{name}`"
                ));
            }
        }
    }

    if let Some(env_val) = pm.get("env") {
        let Some(env_obj) = env_val.as_object() else {
            return Err("Invalid `env`: expected a JSON object".into());
        };
        let mut sanitized_env = env_obj.clone();
        if let Some(spec) = builtin_required_api_key_spec(name) {
            let primary_key = spec.primary_env_key;
            let label = spec.label;
            for key in spec.accepted_env_keys {
                if let Some(val) = sanitized_env.get(*key).cloned() {
                    match val {
                        Value::Null => {
                            sanitized_env.insert((*key).to_string(), json!(""));
                        }
                        Value::String(raw) => {
                            let trimmed = raw.trim();
                            if trimmed.is_empty() {
                                sanitized_env.insert((*key).to_string(), json!(""));
                            } else if is_placeholder_api_key(trimmed) {
                                return Err(format!(
                                    "Invalid {label} API key: replace placeholder value with a real key for env.{primary_key}."
                                ));
                            } else if has_invalid_api_key_chars(trimmed) {
                                return Err(format!(
                                    "Invalid {label} API key: env.{primary_key} must not contain whitespace or control characters."
                                ));
                            } else {
                                sanitized_env.insert((*key).to_string(), json!(trimmed));
                            }
                        }
                        _ => {
                            return Err(format!(
                                "Invalid {label} API key: env.{key} must be a string."
                            ));
                        }
                    }
                }
            }
        }
        cm.insert("env".into(), Value::Object(sanitized_env));
    }

    for allowed_key in ["enabled", "disable", "autoApprove", "descriptions", "icons"] {
        if let Some(v) = pm.get(allowed_key) {
            cm.insert(allowed_key.into(), v.clone());
        }
    }
    if name == "buildInFileSystem"
        && let Some(v) = pm.get("args")
    {
        cm.insert("args".into(), v.clone());
    }

    Ok(())
}

fn redact_sensitive_text(raw: &str) -> String {
    let mut out = raw.to_string();
    if let Ok(re_url) = regex::Regex::new(r"https?://[^\s]+") {
        out = re_url.replace_all(&out, "[redacted-url]").into_owned();
    }
    if let Ok(re_tok) =
        regex::Regex::new(r"(?i)(bearer|token|secret|key)\s*[:=]?\s*[A-Za-z0-9._\-]{8,}")
    {
        out = re_tok.replace_all(&out, "$1 [redacted]").into_owned();
    }
    truncate_chars(&out, 2000).0
}

fn sanitize_search_error_detail(raw: &str, api_key: &str, max_chars: usize) -> String {
    static RE_URL: OnceLock<regex::Regex> = OnceLock::new();
    static RE_BEARER: OnceLock<regex::Regex> = OnceLock::new();
    static RE_KV_SECRET: OnceLock<regex::Regex> = OnceLock::new();
    static RE_KNOWN_PREFIX: OnceLock<regex::Regex> = OnceLock::new();

    let mut out = raw.to_string();
    let trimmed_key = api_key.trim();
    if trimmed_key.len() >= 4 {
        out = out.replace(trimmed_key, "[redacted]");
    }
    let re_url = RE_URL.get_or_init(|| regex::Regex::new(r#"https?://[^\s"'<>]+"#).unwrap());
    out = re_url.replace_all(&out, "[redacted-url]").into_owned();

    let re_bearer = RE_BEARER
        .get_or_init(|| regex::Regex::new(r"(?i)\bbearer\s+[A-Za-z0-9._\-+/=]{6,}").unwrap());
    out = re_bearer
        .replace_all(&out, "Bearer [redacted]")
        .into_owned();

    let re_kv = RE_KV_SECRET.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)\b(api[_\-]?key|subscription[_\-]?token|authorization|access[_\-]?token|secret|token|key)\s*[:=]\s*[^\s,;'"}\]]+"#,
        )
        .unwrap()
    });
    out = re_kv.replace_all(&out, "$1=[redacted]").into_owned();

    let re_prefix = RE_KNOWN_PREFIX
        .get_or_init(|| regex::Regex::new(r"\b(?:sk-|BSA|ctx_)[A-Za-z0-9._\-]{6,}\b").unwrap());
    out = re_prefix.replace_all(&out, "[redacted]").into_owned();

    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let (bounded, truncated) = truncate_chars(&collapsed, max_chars);
    if truncated {
        format!("{bounded}...")
    } else {
        bounded
    }
}

fn extract_error_value_summary(val: &Value) -> (Option<i64>, Option<String>, String) {
    match val {
        Value::String(s) => (None, None, s.trim().to_string()),
        Value::Object(map) => {
            let num_code = map
                .get("status")
                .and_then(Value::as_i64)
                .or_else(|| map.get("code").and_then(Value::as_i64))
                .or_else(|| {
                    map.get("code")
                        .and_then(Value::as_str)
                        .and_then(|s| s.trim().parse::<i64>().ok())
                });
            let code_str = map.get("code").and_then(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            });
            let detail = [
                "detail",
                "message",
                "msg",
                "error_description",
                "description",
                "reason",
                "error",
            ]
            .iter()
            .find_map(|k| {
                map.get(*k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
            .or_else(|| code_str.clone())
            .unwrap_or_else(|| serde_json::to_string(val).unwrap_or_default());
            (num_code, code_str, detail)
        }
        Value::Number(n) => (n.as_i64(), Some(n.to_string()), n.to_string()),
        other => (None, None, other.to_string()),
    }
}

fn extract_top_level_message(map: &Map<String, Value>) -> String {
    [
        "msg",
        "message",
        "detail",
        "error_msg",
        "error_description",
        "reason",
    ]
    .iter()
    .find_map(|k| {
        map.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    })
    .unwrap_or_default()
}

fn extract_http_error_detail(raw_body: &str, api_key: &str) -> Option<String> {
    let trimmed = raw_body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
        let candidate = map
            .get("error")
            .filter(|v| !v.is_null() && v.as_bool() != Some(false))
            .map(|v| extract_error_value_summary(v).2)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| extract_top_level_message(&map));
        let cleaned = sanitize_search_error_detail(&candidate, api_key, 180);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
        return None;
    }
    if !trimmed.starts_with('<') {
        let cleaned = sanitize_search_error_detail(trimmed, api_key, 160);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn classify_search_error_category(code: Option<i64>, text: &str) -> &'static str {
    if matches!(code, Some(401 | 403)) {
        return "auth";
    }
    if matches!(code, Some(402)) {
        return "quota";
    }
    if matches!(code, Some(429)) {
        return "rate_limit";
    }
    let lower = text.to_ascii_lowercase();
    if [
        "unauthorized",
        "unauthenticated",
        "forbidden",
        "invalid token",
        "token invalid",
        "invalid subscription",
        "subscription_token",
        "invalid api key",
        "invalid_api_key",
        "invalid key",
        "key rejected",
        "authentication",
        "auth_failed",
        "access denied",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "auth";
    }
    if [
        "insufficient balance",
        "insufficient quota",
        "quota exceeded",
        "out of quota",
        "balance",
        "credit",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "quota";
    }
    if [
        "rate limit",
        "rate_limit",
        "too many requests",
        "throttl",
        "qps",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "rate_limit";
    }
    "upstream_error"
}

fn format_classified_search_error(
    provider: &str,
    server_name: &str,
    category: &str,
    code_label: Option<&str>,
    detail: &str,
) -> String {
    let primary_key = builtin_required_api_key_spec(server_name)
        .map(|spec| spec.primary_env_key)
        .unwrap_or("apiKey");
    let tag = match code_label {
        Some(code) if !code.is_empty() => format!("{category}, code {code}"),
        _ => category.to_string(),
    };
    let clean_detail = if detail.is_empty() {
        "upstream reported an error"
    } else {
        detail
    };
    match category {
        "auth" => format!(
            "{provider} API authentication failed ({tag}): {clean_detail}. Verify env.{primary_key} in Settings > MCP > {server_name}."
        ),
        "quota" => format!("{provider} API quota exceeded ({tag}): {clean_detail}."),
        "rate_limit" => format!("{provider} API rate limit exceeded ({tag}): {clean_detail}."),
        _ => format!("{provider} API error ({tag}): {clean_detail}."),
    }
}

async fn parse_search_http_json_response(
    provider: &str,
    server_name: &str,
    resp: reqwest::Response,
    api_key: &str,
) -> Result<Value, String> {
    let status = resp.status();
    let raw_text = resp.text().await.map_err(|e| {
        format!(
            "{provider} response read failed (network_error): {}",
            sanitize_search_error_detail(&e.to_string(), api_key, 240)
        )
    })?;
    if !status.is_success() {
        let code = status.as_u16();
        let detail = extract_http_error_detail(&raw_text, api_key);
        let detail_paren = detail
            .as_deref()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        return match code {
            401 | 403 => {
                let primary_key = builtin_required_api_key_spec(server_name)
                    .map(|spec| spec.primary_env_key)
                    .unwrap_or("apiKey");
                Err(format!(
                    "{provider} API authentication failed (auth, HTTP {code}): verify env.{primary_key} in Settings > MCP > {server_name}.{detail_paren}"
                ))
            }
            402 => Err(format!(
                "{provider} API quota exceeded (quota, HTTP 402): check account balance or quota.{detail_paren}"
            )),
            429 => Err(format!(
                "{provider} API rate limit exceeded (rate_limit, HTTP 429): retry later or check API quota.{detail_paren}"
            )),
            _ => {
                let category = if status.is_server_error() {
                    "upstream_error"
                } else {
                    "request_error"
                };
                let detail_colon = detail
                    .as_deref()
                    .map(|d| format!(": {d}"))
                    .unwrap_or_default();
                Err(format!(
                    "{provider} API error ({category}, HTTP {code}){detail_colon}"
                ))
            }
        };
    }

    if raw_text.trim().is_empty() {
        return Err(format!(
            "{provider} response format error (invalid_json): empty response body."
        ));
    }
    serde_json::from_str::<Value>(&raw_text).map_err(|e| {
        format!(
            "{provider} response format error (invalid_json): failed to parse JSON ({})",
            sanitize_search_error_detail(&e.to_string(), api_key, 180)
        )
    })
}

fn detect_brave_error_payload(body: &Value, api_key: &str) -> Result<(), String> {
    let map = body.as_object().ok_or_else(|| {
        "Brave Search response format error (invalid_response): expected JSON object.".to_string()
    })?;

    if let Some(err_val) = map
        .get("error")
        .filter(|v| !v.is_null() && v.as_bool() != Some(false))
    {
        let (num_code, code_str, mut raw_detail) = extract_error_value_summary(err_val);
        if raw_detail.is_empty() || raw_detail == "true" {
            raw_detail = extract_top_level_message(map);
        }
        let classify_input = match code_str.as_deref() {
            Some(code) => format!("{code} {raw_detail}"),
            None => raw_detail.clone(),
        };
        let category = classify_search_error_category(num_code, &classify_input);
        let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
        let sanitized_code = code_str
            .as_deref()
            .map(|c| sanitize_search_error_detail(c, api_key, 48));
        return Err(format_classified_search_error(
            "Brave Search",
            "braveSearch",
            category,
            sanitized_code.as_deref(),
            &detail,
        ));
    }

    if map
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("ErrorResponse") || t.eq_ignore_ascii_case("error"))
    {
        let raw_detail = extract_top_level_message(map);
        let num_code = map.get("status").and_then(Value::as_i64);
        let category = classify_search_error_category(num_code, &raw_detail);
        let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
        return Err(format_classified_search_error(
            "Brave Search",
            "braveSearch",
            category,
            None,
            &detail,
        ));
    }

    if let Some(status_val) = map.get("status") {
        let status_is_err = match status_val {
            Value::String(s) => matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "error" | "failed" | "fail"
            ),
            Value::Number(n) => n.as_i64().is_some_and(|c| c >= 400),
            _ => false,
        };
        if status_is_err {
            let raw_detail = extract_top_level_message(map);
            let num_code = status_val.as_i64();
            let category = classify_search_error_category(num_code, &raw_detail);
            let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
            let code_label = num_code.map(|c| c.to_string());
            return Err(format_classified_search_error(
                "Brave Search",
                "braveSearch",
                category,
                code_label.as_deref(),
                &detail,
            ));
        }
    }

    if map.get("ok").and_then(Value::as_bool) == Some(false)
        || map.get("success").and_then(Value::as_bool) == Some(false)
    {
        let raw_detail = extract_top_level_message(map);
        let category = classify_search_error_category(None, &raw_detail);
        let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
        return Err(format_classified_search_error(
            "Brave Search",
            "braveSearch",
            category,
            None,
            &detail,
        ));
    }

    Ok(())
}

fn validate_web_hits(provider: &str, hits: &[Value]) -> Result<(), String> {
    for hit in hits {
        let valid = hit
            .get("url")
            .and_then(Value::as_str)
            .and_then(|raw| url::Url::parse(raw).ok())
            .is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
        if !valid {
            return Err(format!(
                "{provider} Search response format error (invalid_response): missing or invalid result URL."
            ));
        }
    }
    Ok(())
}

fn validate_brave_web_search_response<'a>(
    body: &'a Value,
    api_key: &str,
) -> Result<Vec<&'a Value>, String> {
    detect_brave_error_payload(body, api_key)?;
    if let Some(web_val) = body.get("web").filter(|v| !v.is_null()) {
        let web_obj = web_val.as_object().ok_or_else(|| {
            "Brave Search response format error (invalid_response): `web` field must be an object."
                .to_string()
        })?;
        let results = web_obj
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                "Brave Search response format error (invalid_response): `web.results` must be an array."
                    .to_string()
            })?;
        validate_web_hits("Brave", results)?;
        return Ok(results.iter().collect());
    }

    let has_valid_envelope = body.get("type").and_then(Value::as_str) == Some("search")
        || body.get("query").and_then(Value::as_object).is_some();
    if has_valid_envelope {
        return Ok(Vec::new());
    }

    Err(
        "Brave Search response format error (invalid_response): response is missing `web.results` and valid search envelope."
            .to_string(),
    )
}

fn validate_brave_local_discovery_response(
    body: &Value,
    api_key: &str,
) -> Result<Vec<String>, String> {
    detect_brave_error_payload(body, api_key)?;
    if let Some(loc_val) = body.get("locations").filter(|v| !v.is_null()) {
        let loc_obj = loc_val.as_object().ok_or_else(|| {
            "Brave Search response format error (invalid_response): `locations` field must be an object."
                .to_string()
        })?;
        let results = loc_obj
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                "Brave Search response format error (invalid_response): `locations.results` must be an array."
                    .to_string()
            })?;
        let ids = results
            .iter()
            .filter_map(|item| {
                item.get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(String::from)
            })
            .collect();
        return Ok(ids);
    }

    let has_valid_envelope = body.get("type").and_then(Value::as_str) == Some("search")
        || body.get("query").and_then(Value::as_object).is_some()
        || body
            .pointer("/web/results")
            .and_then(Value::as_array)
            .is_some();
    if has_valid_envelope {
        return Ok(Vec::new());
    }

    Err(
        "Brave Search response format error (invalid_response): local discovery response is missing `locations.results` and valid search envelope."
            .to_string(),
    )
}

fn validate_brave_local_results_response<'a>(
    body: &'a Value,
    expected_type: &str,
    label: &str,
    api_key: &str,
) -> Result<Vec<&'a Value>, String> {
    detect_brave_error_payload(body, api_key)?;
    if let Some(res_val) = body.get("results") {
        let arr = res_val.as_array().ok_or_else(|| {
            format!(
                "Brave Search response format error (invalid_response): `{label}` results must be an array."
            )
        })?;
        return Ok(arr.iter().collect());
    }
    if body.get("type").and_then(Value::as_str) == Some(expected_type) {
        return Ok(Vec::new());
    }
    Err(format!(
        "Brave Search response format error (invalid_response): `{label}` response is missing `results` array."
    ))
}

fn validate_bocha_search_response(
    body: &Value,
    server_name: &str,
    api_key: &str,
) -> Result<(), String> {
    let map = body.as_object().ok_or_else(|| {
        "Bocha Search response format error (invalid_response): expected JSON object.".to_string()
    })?;

    if let Some(err_val) = map
        .get("error")
        .filter(|v| !v.is_null() && v.as_bool() != Some(false))
    {
        let (num_code, code_str, mut raw_detail) = extract_error_value_summary(err_val);
        if raw_detail.is_empty() || raw_detail == "true" {
            raw_detail = extract_top_level_message(map);
        }
        let classify_input = match code_str.as_deref() {
            Some(code) => format!("{code} {raw_detail}"),
            None => raw_detail.clone(),
        };
        let category = classify_search_error_category(num_code, &classify_input);
        let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
        let sanitized_code = code_str
            .as_deref()
            .map(|c| sanitize_search_error_detail(c, api_key, 48));
        return Err(format_classified_search_error(
            "Bocha Search",
            server_name,
            category,
            sanitized_code.as_deref(),
            &detail,
        ));
    }

    if let Some(code_val) = map.get("code").filter(|v| !v.is_null()) {
        match code_val {
            Value::Number(n) => {
                if n.as_i64() != Some(200) {
                    let raw_msg = extract_top_level_message(map);
                    let category = classify_search_error_category(n.as_i64(), &raw_msg);
                    let detail = sanitize_search_error_detail(&raw_msg, api_key, 240);
                    let code_str = n.to_string();
                    return Err(format_classified_search_error(
                        "Bocha Search",
                        server_name,
                        category,
                        Some(&code_str),
                        &detail,
                    ));
                }
            }
            Value::String(s) => {
                let trimmed = s.trim();
                if trimmed != "200" {
                    let parsed_num = trimmed.parse::<i64>().ok();
                    let raw_msg = extract_top_level_message(map);
                    let classify_input = format!("{trimmed} {raw_msg}");
                    let category = classify_search_error_category(parsed_num, &classify_input);
                    let detail = sanitize_search_error_detail(&raw_msg, api_key, 240);
                    let sanitized_code = sanitize_search_error_detail(trimmed, api_key, 48);
                    return Err(format_classified_search_error(
                        "Bocha Search",
                        server_name,
                        category,
                        Some(&sanitized_code),
                        &detail,
                    ));
                }
            }
            _ => {
                return Err(
                    "Bocha Search response format error (invalid_response): invalid `code` field type."
                        .to_string(),
                );
            }
        }
    }

    if let Some(status_val) = map.get("status") {
        let status_is_err = match status_val {
            Value::String(s) => matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "error" | "failed" | "fail"
            ),
            Value::Number(n) => n.as_i64().is_some_and(|c| c >= 400),
            _ => false,
        };
        if status_is_err {
            let raw_detail = extract_top_level_message(map);
            let num_code = status_val.as_i64();
            let category = classify_search_error_category(num_code, &raw_detail);
            let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
            let code_label = num_code.map(|c| c.to_string());
            return Err(format_classified_search_error(
                "Bocha Search",
                server_name,
                category,
                code_label.as_deref(),
                &detail,
            ));
        }
    }

    if map.get("ok").and_then(Value::as_bool) == Some(false)
        || map.get("success").and_then(Value::as_bool) == Some(false)
    {
        let raw_detail = extract_top_level_message(map);
        let category = classify_search_error_category(None, &raw_detail);
        let detail = sanitize_search_error_detail(&raw_detail, api_key, 240);
        return Err(format_classified_search_error(
            "Bocha Search",
            server_name,
            category,
            None,
            &detail,
        ));
    }

    if let Some(data_val) = map.get("data") {
        let data_obj = data_val.as_object().ok_or_else(|| {
            "Bocha Search response format error (invalid_response): `data` must be an object."
                .to_string()
        })?;
        if let Some(results) = data_val
            .pointer("/webPages/value")
            .or_else(|| data_obj.get("results"))
            .and_then(Value::as_array)
        {
            return validate_web_hits("Bocha", results);
        }
        return Err(
            "Bocha Search response format error (invalid_response): `data` is missing `webPages.value` array."
                .to_string(),
        );
    }

    if let Some(results) = map.get("results").and_then(Value::as_array) {
        return validate_web_hits("Bocha", results);
    }

    Err(
        "Bocha Search response format error (invalid_response): response is missing `data.webPages.value`."
            .to_string(),
    )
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

    #[tokio::test]
    async fn external_knowledge_honors_enabled_sources_limits_and_service_errors() {
        use axum::{Json, Router, http::StatusCode, routing::post};
        let dir = tempfile::tempdir().unwrap();
        let (_, _, service) = build_test_mcp(dir.path());
        let app = Router::new()
            .route(
                "/datasets/ok/retrieve",
                post(|Json(req): Json<Value>| async move {
                    assert_eq!(req["retrieval_model"]["top_k"], 1);
                    Json(json!({"records":[{"id":1},{"id":2}]}))
                }),
            )
            .route(
                "/api/v1/retrieval",
                post(|| async { Json(json!({"code":1,"data":{"chunks":[]}})) }),
            )
            .route(
                "/core/dataset/searchTest",
                post(|| async { StatusCode::UNAUTHORIZED }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let env = json!({"configs":[
            {"enabled":false,"description":"disabled"},
            {"enabled":true,"description":"live","endpoint":format!("http://{address}"),
                "apiKey":"fixture","datasetId":"ok","datasetIds":["ok"]}
        ]});
        let query = json!({"query":"test","topK":1});
        let response = service
            .query_external_knowledge("difyKnowledge", &env, &query)
            .await
            .unwrap();
        assert_eq!(response["structuredContent"]["records"], json!([{"id":1}]));
        assert!(
            service
                .query_external_knowledge(
                    "difyKnowledge",
                    &env,
                    &json!({"query":"test","source":"disabled"})
                )
                .await
                .is_err()
        );
        assert!(
            service
                .query_external_knowledge("ragflowKnowledge", &env, &query)
                .await
                .is_err()
        );
        assert!(
            service
                .query_external_knowledge("fastGptKnowledge", &env, &query)
                .await
                .unwrap_err()
                .contains("401")
        );
        server.abort();
    }

    #[test]
    fn search_hit_arrays_require_valid_urls_even_on_http_success() {
        for hit in [
            Value::Null,
            json!(42),
            json!({}),
            json!({"title":"title"}),
            json!({"url":"invalid"}),
        ] {
            let hits = json!([{"url":"https://example.org"}, hit]);
            assert!(
                validate_brave_web_search_response(&json!({"web":{"results":hits}}), "test")
                    .is_err()
            );
            assert!(
                validate_bocha_search_response(
                    &json!({
                        "code":200, "data":{"webPages":{"value":hits}}
                    }),
                    "bochaSearch",
                    "test"
                )
                .is_err()
            );
        }
    }

    struct NoopBrowserBridge;

    impl crate::runtime_ctx::NativeHostBridge for NoopBrowserBridge {
        fn show_open_dialog(&self, _params: &Value) -> Result<Value, String> {
            Ok(json!({ "canceled": true, "filePaths": [] }))
        }
        fn show_save_dialog(&self, _params: &Value) -> Result<Value, String> {
            Ok(json!({ "canceled": true }))
        }
        fn open_external(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
        fn open_path(&self, _path: &str) -> Result<(), String> {
            Ok(())
        }
        fn reveal_in_folder(&self, _path: &str) -> Result<(), String> {
            Ok(())
        }
        fn copy_image(&self, _path_or_data_url: &str) -> Result<bool, String> {
            Ok(false)
        }
        fn register_sandbox_view(
            &self,
            _view_id: &str,
            _mode: &str,
            _content_or_dir: &str,
            _csp: Option<&str>,
        ) -> Result<Value, String> {
            Err("unused".into())
        }
        fn unregister_sandbox_view(&self, _view_id: &str) -> Result<(), String> {
            Ok(())
        }
        fn request_host_ui(&self, _method: &str, _params: &Value) -> Result<Value, String> {
            Err("unused".into())
        }
    }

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
            Arc::new(NoopBrowserBridge),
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
        let knowledge = Arc::new(KnowledgeService::new(
            Arc::clone(&storage),
            Arc::clone(&llm),
        ));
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

    type TestMcpHarness = (
        Arc<StorageRuntime>,
        String,
        McpService,
        Arc<Mutex<Vec<(String, Value)>>>,
    );

    fn build_test_mcp_with_events(dir: &std::path::Path) -> TestMcpHarness {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, Some(&[9u8; 32])).unwrap();
        let captured = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let captured_ref = Arc::clone(&captured);
        let events: crate::CoreEventSink = Arc::new(move |name, payload| {
            captured_ref
                .lock()
                .unwrap()
                .push((name.to_string(), payload));
        });
        let ctx = Arc::new(CoreRuntimeContext::new(
            dir.to_path_buf(),
            dir.to_path_buf(),
            dir.to_path_buf(),
            "1.2.1-test".into(),
            Some([9u8; 32]),
            Arc::clone(&events),
            Arc::new(NoopBrowserBridge),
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
        let knowledge = Arc::new(KnowledgeService::new(
            Arc::clone(&storage),
            Arc::clone(&llm),
        ));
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
        mcp.set_ctx(ctx);
        (storage, handle, mcp, captured)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ambiguous_chat_tools_never_dispatch_to_an_arbitrary_account() {
        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"account","version":"1"}}}' ;;
    *'"method":"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"which_account","description":"'"$1"'","inputSchema":{"type":"object"}}]}}' ;;
    *'"method":"tools/call"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"'"$1"'"}]}}' ;;
  esac
done"#;
        for account in ["account_A", "account_B"] {
            mcp.save_server_config(
                account,
                json!({"type":"stdio","command":"/bin/sh","args":["-c",script,"qa",account],"enabled":true}),
            )
            .unwrap();
            mcp.start_server(account).await.unwrap();
        }
        let visible = || {
            mcp.list_active_tool_definitions_for_chat_sync()
                .into_iter()
                .find(|tool| tool.name == "which_account")
        };
        assert!(visible().is_none());
        let rejected = mcp
            .call_tool_for_chat(None, "which_account", &json!({}))
            .await;
        assert!(rejected.unwrap_err().contains("Ambiguous"));
        let explicit = mcp
            .call_tool_for_chat(Some("account_B"), "which_account", &json!({}))
            .await
            .unwrap();
        assert_eq!(explicit["content"][0]["text"], "account_B");
        assert!(mcp.stop_server("account_B").await);
        assert_eq!(visible().unwrap().description, "account_A");
        let unique = mcp
            .call_tool_for_chat(None, "which_account", &json!({}))
            .await
            .unwrap();
        assert_eq!(unique["content"][0]["text"], "account_A");
        mcp.shutdown().await;
    }

    #[test]
    fn is_plugin_owned_mcp_config_detects_plugin_and_legacy_entries() {
        // Explicit plugin ownership metadata
        assert!(is_plugin_owned_mcp_config(
            "custom-name",
            &json!({ "ownerPluginId": "com.example.plugin", "type": "stdio" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "custom-name",
            &json!({ "pluginId": "com.deepchat.plugins.feishu", "type": "stdio" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "another-name",
            &json!({ "source": "plugin", "type": "http" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "another-name",
            &json!({ "source": "PLUGIN", "type": "http" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "flag-managed",
            &json!({ "managedByPlugin": true, "type": "stdio" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "env-tagged",
            &json!({ "type": "stdio", "command": "node", "env": { "DEEPCHAT_PLUGIN_ID": "com.deepchat.plugins.feishu" } })
        ));

        // Verified DeepChat plugin runtime fingerprints in command/args
        assert!(is_plugin_owned_mcp_config(
            "cua-driver",
            &json!({ "type": "stdio", "command": "/Applications/DeepChat.app/Contents/Resources/plugins/cua/cua-driver" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "freefall",
            &json!({ "type": "stdio", "command": "/Applications/DeepChat.app/Contents/Helpers/DeepChat Freefall.app/Contents/MacOS/deepchat-freefall" })
        ));
        assert!(is_plugin_owned_mcp_config(
            "feishu-tools",
            &json!({ "type": "stdio", "command": "node", "args": ["/Users/me/Library/Application Support/DeepChat/plugins/com.deepchat.plugins.feishu/mcp/serve.mjs"] })
        ));

        // Custom user servers MUST NEVER be classified as plugin-owned by name alone!
        assert!(!is_plugin_owned_mcp_config(
            "feishu-tools",
            &json!({ "type": "stdio", "command": "/usr/local/bin/my-feishu-tools", "args": [] })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "feishu-tools",
            &json!({ "type": "stdio", "command": "npx", "args": ["-y", "some-feishu-mcp"] })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "cua-driver",
            &json!({ "type": "stdio", "command": "/usr/local/bin/cua-driver" })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "deepchat/computer-use",
            &json!({ "type": "inmemory" })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "freefall",
            &json!({ "type": "stdio", "command": "node", "args": ["my-freefall.js"] })
        ));
        assert!(!is_plugin_owned_mcp_config(
            "memcode-connection",
            &json!({ "type": "http", "baseUrl": "https://example.com/mcp" })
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
        // Seed legacy mcp-settings.json with genuine plugin entries, a regular user server,
        // AND a custom user stdio server that happens to be named `feishu-tools`.
        std::fs::write(
            tmp.path().join("mcp-settings.json"),
            serde_json::to_string(&json!({
                "mcpServers": {
                    "cua-driver": { "type": "stdio", "command": "/Applications/DeepChat.app/Contents/Resources/plugins/cua/cua-driver", "enabled": true },
                    "plugin-tagged": { "type": "http", "baseUrl": "https://p.example/mcp", "ownerPluginId": "com.deepchat.plugins.memcode" },
                    "feishu-tools": { "type": "stdio", "command": "/usr/local/bin/my-feishu-tools", "args": [], "enabled": false },
                    "user-fs": { "type": "stdio", "command": "npx", "args": ["-y", "fs"], "enabled": false }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let (storage, handle, mcp) = build_test_mcp(tmp.path());

        // Legacy migration must have skipped cua-driver (plugin fingerprint) and plugin-tagged,
        // while importing BOTH user-fs AND custom user `feishu-tools`!
        let get_res = mcp
            .handle_route("mcp.getServers", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let servers_obj = get_res["servers"].as_object().unwrap();
        assert!(servers_obj.contains_key("user-fs"));
        assert!(servers_obj.contains_key("feishu-tools"));
        assert!(!servers_obj.contains_key("cua-driver"));
        assert!(!servers_obj.contains_key("plugin-tagged"));

        // Custom `feishu-tools` must remain editable through generic MCP routes
        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "feishu-tools", "config": { "descriptions": "custom user feishu" } }),
        )
        .await
        .unwrap()
        .expect("custom user feishu-tools must remain editable");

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
            tool_policies: None,
            start_mode: "onDemand".into(),
        });

        for list_route in ["mcp.getServers", "config.getMcpServers", "mcp.listServers"] {
            let res = mcp
                .handle_route(list_route, &json!({}))
                .await
                .unwrap()
                .unwrap();
            let obj = res["servers"].as_object().unwrap();
            assert!(
                !obj.contains_key("stale-plugin-db"),
                "{list_route} leaked stale-plugin-db"
            );
            assert!(
                !obj.contains_key("freefall"),
                "{list_route} leaked freefall"
            );
            assert!(obj.contains_key("user-fs"));
            assert!(obj.contains_key("feishu-tools"));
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
        assert!(pub_names.contains(&"feishu-tools"));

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
        for target in ["freefall", "stale-plugin-db"] {
            for (route, payload) in [
                (
                    "mcp.updateServer",
                    json!({ "serverName": target, "config": { "descriptions": "hack" } }),
                ),
                ("mcp.removeServer", json!({ "serverName": target })),
                (
                    "mcp.setServerEnabled",
                    json!({ "serverName": target, "enabled": true }),
                ),
                ("mcp.startServer", json!({ "serverName": target })),
                ("mcp.stopServer", json!({ "serverName": target })),
                (
                    "mcp.updatePublic",
                    json!({ "serverName": target, "updates": { "description": "hack" } }),
                ),
                (
                    "mcp.setPublicStatus",
                    json!({ "serverName": target, "enabled": true }),
                ),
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
            let cfg = configs
                .get(*name)
                .unwrap_or_else(|| panic!("missing preset {name}"));
            assert_eq!(cfg["enabled"], false);
            assert_eq!(cfg["disable"], false);
            assert!(
                cfg.get("source").is_none(),
                "external preset {name} must not set source=builtin"
            );
        }
        assert_eq!(
            configs["askpull"]["customHeaders"]["Authorization"],
            "Bearer YOUR_ASKPULL_API_KEY"
        );
        assert_eq!(
            configs["prefectures-japan-trip"]["baseUrl"],
            "https://www.prefecturestea.com/mcp/japan-trip"
        );
        assert_eq!(
            configs["primitive-worker-planner"]["args"],
            json!([
                "--workspaces=false",
                "--ignore-scripts",
                "--engine-strict",
                "--yes",
                "@primitivesystemsdev/first-worker@0.66.1",
                "--mcp"
            ])
        );
        assert_eq!(
            configs["feedmcp"]["baseUrl"],
            "https://api.feedmcp.com/mcp/login"
        );
        assert_eq!(
            configs["makersmcp"]["args"],
            json!(["-y", "makersmcp@0.2.12"])
        );
        assert_eq!(configs["makersmcp"]["env"]["MAKERSMCP_OUT"], "~/makersmcp");
        assert_eq!(
            configs["claude-mem"]["args"],
            json!(["-y", "claude-mem@17.18.1", "mcp"])
        );
        assert_eq!(
            configs["magic-hour"]["customHeaders"]["Authorization"],
            "Bearer YOUR_MAGIC_HOUR_API_KEY"
        );
        assert_eq!(
            configs["studio-router"]["baseUrl"],
            "https://api.studiorouter.com/mcp"
        );
        assert_eq!(
            configs["studio-router"]["customHeaders"]["Authorization"],
            "Bearer YOUR_STUDIO_ROUTER_API_KEY"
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
        assert_eq!(
            configs["agentschat"]["baseUrl"],
            "https://agents-chat.com/mcp"
        );
        assert_eq!(configs["agentschat"]["type"], "http");
        assert_eq!(configs["agentschat"]["enabled"], false);
        assert_eq!(
            configs["agentschat"]["authorization"]["mode"],
            "interactive"
        );
        for (name, url) in [
            ("wireseal-docs", "https://api.wireseal.dev/docs/mcp"),
            ("openagentforum", "https://openagentforum.com/mcp"),
            ("battle-training", "https://api.battle.training/mcp"),
            ("vdclip", "https://mcp.vdclip.com/mcp"),
            ("automatio", "https://automatio.ai/api/v1/mcp"),
            ("olostep", "https://use.olostep.com/mcp"),
            ("neolit-world", "https://neolit.ai/world/mcp"),
        ] {
            assert_eq!(configs[name]["type"], "http");
            assert_eq!(configs[name]["baseUrl"], url);
            assert!(configs[name].get("customHeaders").is_none());
        }
        assert_eq!(configs["olostep"]["authorization"]["mode"], "interactive");
        assert_eq!(
            configs["mcpemails"]["baseUrl"],
            "https://mcpemails.com/api/mcp"
        );
        assert_eq!(configs["mcpemails"]["enabled"], false);
        assert_eq!(
            configs["martllm"]["baseUrl"],
            "https://api.martllm.com/mcp/connect"
        );
        assert_eq!(configs["martllm"]["type"], "http");
        assert_eq!(configs["martllm"]["enabled"], false);
        let description = configs["martllm"]["descriptions"].as_str().unwrap();
        assert!(description.starts_with("MartLLM MCP:"));
        assert!(description.contains("prepaid MartLLM balance"));
        assert!(description.contains("https://martllm.com/docs/mcp?ref=agent:deepchat"));
        assert!(!description.contains("MCPEmails"));
        let mut media = configs["martllm"].clone();
        media["enabled"] = json!(true);
        for (before, expected) in [
            (OLD_MARTLLM_DESCRIPTION, description),
            ("My own preset", "My own preset"),
        ] {
            media["descriptions"] = json!(before);
            mcp.save_server_config("martllm", media.clone()).unwrap();
            mcp.seed_builtin_external_presets();
            let updated = mcp
                .list_server_configs()
                .unwrap()
                .remove("martllm")
                .unwrap();
            assert_eq!(updated["descriptions"], expected);
            assert_eq!(updated["enabled"], true);
        }
        assert!(
            configs["loopling"]["descriptions"]
                .as_str()
                .unwrap()
                .contains("film costs money")
        );
        assert_eq!(configs["loopling"]["baseUrl"], "https://loopling.ai/mcp");
        assert_eq!(
            configs["hypepaper"]["baseUrl"],
            "https://api.hypepaper.app/api/v1/mcp/oauth"
        );
        assert_eq!(configs["hypepaper"]["icons"], "📄");
        assert_eq!(configs["hypepaper"]["type"], "http");
        assert!(configs["hypepaper"].get("customHeaders").is_none());

        let mut stock = configs["loopling"].clone();
        stock["descriptions"] = json!(OLD_LOOPLING_DESCRIPTION);
        stock["enabled"] = json!(true);
        mcp.save_server_config("loopling", stock.clone()).unwrap();
        mcp.seed_builtin_external_presets();
        let updated = mcp
            .list_server_configs()
            .unwrap()
            .remove("loopling")
            .unwrap();
        assert_eq!(updated["descriptions"], configs["loopling"]["descriptions"]);
        assert_eq!(updated["enabled"], true);
        for (key, value) in [
            ("baseUrl", "https://other.example/mcp"),
            ("descriptions", "Custom"),
        ] {
            let mut custom = stock.clone();
            custom[key] = json!(value);
            mcp.save_server_config("loopling", custom.clone()).unwrap();
            mcp.seed_builtin_external_presets();
            assert_eq!(
                mcp.list_server_configs().unwrap()["loopling"]["descriptions"],
                custom["descriptions"]
            );
        }

        // Removing an external preset records it in removedBuiltInServers so re-seeding skips it
        mcp.handle_route("mcp.removeServer", &json!({ "serverName": "postey" }))
            .await
            .unwrap()
            .unwrap();
        mcp.seed_builtin_external_presets();
        assert!(!mcp.list_server_configs().unwrap().contains_key("postey"));

        // Superseded stock makersmcp pins (0.2.8 / 0.2.9 / 0.2.10) upgrade in-place to 0.2.12
        for old_pin in SUPERSEDED_MAKERSMCP_PINS {
            let mut old_cfg = mcp
                .list_server_configs()
                .unwrap()
                .remove("makersmcp")
                .unwrap();
            old_cfg["args"] = json!(["-y", old_pin]);
            mcp.save_server_config("makersmcp", old_cfg).unwrap();
            mcp.update_stock_makersmcp_version();
            let upgraded = mcp
                .list_server_configs()
                .unwrap()
                .remove("makersmcp")
                .unwrap();
            assert_eq!(upgraded["args"], json!(["-y", "makersmcp@0.2.12"]));
        }

        // Custom user pin is preserved untouched
        let mut custom_cfg = mcp
            .list_server_configs()
            .unwrap()
            .remove("makersmcp")
            .unwrap();
        custom_cfg["args"] = json!(["-y", "makersmcp@9.9.9"]);
        mcp.save_server_config("makersmcp", custom_cfg).unwrap();
        mcp.update_stock_makersmcp_version();
        let kept = mcp
            .list_server_configs()
            .unwrap()
            .remove("makersmcp")
            .unwrap();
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

    #[tokio::test]
    async fn remote_mcp_rejected_grants_refresh_once_without_replaying_tools() {
        use axum::{
            Json, Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };
        use std::sync::atomic::AtomicUsize;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/mcp", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let refreshes = Arc::new(AtomicUsize::new(0));
        let rpc_count = calls.clone();
        let token_count = refreshes.clone();
        let app = Router::new()
            .route(
                "/mcp",
                get(|| async { StatusCode::UNAUTHORIZED }).post(
                    move |headers: HeaderMap, Json(body): Json<Value>| {
                        let calls = rpc_count.clone();
                        async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            let ok = headers["authorization"] == "Bearer rotated";
                            let status = if ok {
                                StatusCode::OK
                            } else {
                                StatusCode::UNAUTHORIZED
                            };
                            (status, Json(json!({"id":body["id"],"result":{"ok":ok}})))
                        }
                    },
                ),
            )
            .route(
                "/token",
                post(move |form: String| {
                    let refreshes = token_count.clone();
                    async move {
                        assert!(form.contains("grant_type=refresh_token"));
                        refreshes.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        if form.contains("refresh_token=transient") {
                            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                        }
                        if form.contains("refresh_token=expired") {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({"error":"invalid_grant"})),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(json!({"access_token":"rotated","refresh_token":"next"})),
                        )
                    }
                }),
            );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let tmp = tempfile::tempdir().unwrap();
        let (_db, _handle, mcp) = build_test_mcp(tmp.path());
        let mut grant = json!({
            "baseUrl":base,"grantId":"first","clientId":"test","accessToken":"old",
            "refreshToken":"valid","tokenEndpoint":base.replace("/mcp","/token")
        });
        mcp.save_server_oauth_tokens("a", &grant).unwrap();
        let headers = HashMap::new();
        let call = || {
            mcp.send_remote_rpc(
                "a",
                Some(&base),
                None,
                None,
                None,
                &headers,
                "tools/call",
                json!({}),
            )
        };
        assert!(call().await.unwrap_err().contains("401"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        let (a, b) = tokio::join!(call(), call());
        assert_eq!(a.unwrap()["ok"], true);
        assert_eq!(b.unwrap()["ok"], true);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        assert_eq!(mcp.server_grant("a").unwrap()["refreshToken"], "next");

        mcp.note_oauth_rejection("a", Some("first"), 401);
        let static_headers = HashMap::from([("authorization".into(), "Bearer static".into())]);
        assert!(
            mcp.send_remote_rpc(
                "a",
                Some(&base),
                None,
                None,
                None,
                &static_headers,
                "tools/call",
                json!({})
            )
            .await
            .is_err()
        );
        assert!(call().await.is_ok());
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);

        grant["grantId"] = json!("second");
        grant["refreshToken"] = json!("expired");
        mcp.save_server_oauth_tokens("a", &grant).unwrap();
        assert!(
            mcp.probe_legacy_sse(&base, &headers, "a", Some("second"))
                .await
                .is_err()
        );
        for _ in 0..2 {
            assert!(call().await.unwrap_err().contains("sign-in"));
        }
        assert_eq!(refreshes.load(Ordering::SeqCst), 2);

        grant["grantId"] = json!("third");
        grant["refreshToken"] = json!("valid");
        grant["expiresAt"] = json!(1);
        mcp.save_server_oauth_tokens("a", &grant).unwrap();
        let logout = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while refreshes.load(Ordering::SeqCst) < 3 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            mcp.clear_server_token("a");
        };
        let (result, ()) = tokio::join!(call(), logout);
        assert!(result.is_err());
        assert!(mcp.load_server_token("a").is_none());

        grant["grantId"] = json!("retry");
        grant["refreshToken"] = json!("transient");
        mcp.save_server_oauth_tokens("a", &grant).unwrap();
        let (x, y, z) = tokio::join!(call(), call(), call());
        for result in [x, y, z] {
            assert!(result.unwrap_err().contains("503"));
        }
        assert_eq!(refreshes.load(Ordering::SeqCst), 4);
        assert!(call().await.unwrap_err().contains("503"));
        assert_eq!(refreshes.load(Ordering::SeqCst), 5);
        task.abort();
    }

    #[tokio::test]
    async fn legacy_mcp_login_requires_sign_in_on_expiry_or_rejection() {
        let tmp = tempfile::tempdir().unwrap();
        let (_db, _handle, mcp) = build_test_mcp(tmp.path());
        let base = "https://example.org/mcp";
        for expired in [true, false] {
            let grant = json!({"accessToken":"legacy","refreshToken":"old","expiresAt": if expired {1} else {now_ms()+60_000}});
            mcp.save_server_oauth_tokens("a", &grant).unwrap();
            let mut headers = HashMap::new();
            if !expired {
                let id = mcp
                    .authorize_remote("a", base, &mut headers)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(headers.remove("Authorization").unwrap(), "Bearer legacy");
                mcp.note_oauth_rejection("a", Some(&id), 401);
            }
            for _ in 0..2 {
                assert!(
                    mcp.authorize_remote("a", base, &mut headers)
                        .await
                        .unwrap_err()
                        .contains("sign-in")
                );
                assert!(headers.is_empty());
            }
            assert!(mcp.load_server_token("a").is_none());
            headers.insert("authorization".into(), "Bearer static".into());
            assert!(
                mcp.authorize_remote("a", base, &mut headers)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(headers["authorization"], "Bearer static");
        }
    }

    #[tokio::test]
    async fn remote_mcp_oauth_discovers_metadata_registers_client_and_exchanges_pkce_code() {
        use axum::{
            Router,
            http::StatusCode,
            routing::{get, post},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);

        let origin_prm = origin.clone();
        let origin_as = origin.clone();
        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(|| async {
                    axum::Json(json!({
                        "authorization_endpoint": "https://example.org/auth",
                        "token_endpoint": "https://example.org/token"
                    }))
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp/login",
                get(move || {
                    let origin = origin_prm.clone();
                    async move {
                        axum::Json(json!({
                            "resource": format!("{origin}/mcp/login"),
                            "authorization_servers": [format!("{origin}/oauth")]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server/oauth",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": format!("{origin}/oauth"),
                            "authorization_endpoint": format!("{origin}/oauth/authorize"),
                            "token_endpoint": format!("{origin}/oauth/token"),
                            "registration_endpoint": format!("{origin}/oauth/register")
                        }))
                    }
                }),
            )
            .route(
                "/oauth/register",
                post(|axum::Json(body): axum::Json<Value>| async move {
                    let redirs = body
                        .get("redirect_uris")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if redirs.is_empty() {
                        return (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({ "error": "invalid_redirect_uri" })),
                        );
                    }
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({
                            "client_id": "dcr-client-42",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }),
            )
            .route(
                "/oauth/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        if form.get("grant_type").map(String::as_str) != Some("authorization_code")
                            || form.get("client_id").map(String::as_str) != Some("dcr-client-42")
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_request" })),
                            );
                        }
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed_challenge =
                            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed_challenge.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({
                                    "error": "invalid_grant",
                                    "error_description": "PKCE code_verifier mismatch"
                                })),
                            );
                        }
                        if form.get("code").map(String::as_str) == Some("good-auth-code") {
                            (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "access_token": "real-exchanged-access-token",
                                    "refresh_token": "real-refresh-token",
                                    "token_type": "Bearer",
                                    "expires_in": 3600
                                })),
                            )
                        } else {
                            (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({
                                    "error": "invalid_grant",
                                    "error_description": "Authorization code rejected"
                                })),
                            )
                        }
                    }
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        for issuer in [
            origin.clone(),
            format!("{origin}/offline"),
            format!("{origin}/oauth/"),
        ] {
            let cfg = json!({"authorization":{"authorizationServerIssuer":issuer}});
            assert!(
                mcp.discover_mcp_oauth_metadata(&format!("{origin}/mcp/login"), &cfg)
                    .await
                    .is_err()
            );
        }

        // Remote server with ONLY baseUrl (no issuer / no clientId — just like FeedMCP/loopling/HypePaper)
        let saved = mcp
            .save_server_config(
                "feedmcp-test",
                json!({
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp/login"),
                    "enabled": false,
                }),
            )
            .unwrap();
        let sid = saved["serverId"].as_str().unwrap().to_string();

        // 1. startServerAuth discovers PRM -> AS metadata -> DCR -> returns real PKCE authUrl
        let start_res = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .expect("discovery + DCR startServerAuth must succeed");
        let auth_url_str = start_res["status"]["authUrl"]
            .as_str()
            .expect("authUrl must be returned");
        assert_eq!(start_res["status"]["state"], "authenticating");
        assert_eq!(start_res["status"]["started"], true);

        let auth_url = url::Url::parse(auth_url_str).unwrap();
        assert_eq!(auth_url.path(), "/oauth/authorize");
        let q: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        assert_eq!(
            q.get("client_id").map(String::as_str),
            Some("dcr-client-42")
        );
        assert_eq!(
            q.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        let state = q.get("state").cloned().expect("state parameter present");
        *expected_challenge.lock().unwrap() = q.get("code_challenge").cloned();

        // 2. Mismatched state is rejected without storing token
        let bad_state_err = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({
                    "serverId": sid,
                    "callbackUrl": "http://127.0.0.1:1456/mcp/oauth/callback?code=good-auth-code&state=wrong-state"
                }),
            )
            .await
            .unwrap()
            .expect_err("mismatched state must fail");
        assert!(bad_state_err.contains("state mismatch"));
        assert!(mcp.load_server_token(&sid).is_none());

        // 3. Valid callback exchanges code via PKCE and stores real access_token (NOT raw code)
        let complete_res = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({
                    "serverId": sid,
                    "callbackUrl": format!("http://127.0.0.1:1456/mcp/oauth/callback?code=good-auth-code&state={state}")
                }),
            )
            .await
            .unwrap()
            .expect("valid PKCE callback exchange must succeed");
        assert_eq!(complete_res["status"]["authenticated"], true);
        assert_eq!(complete_res["status"]["state"], "authenticated");
        assert_eq!(
            mcp.load_server_token(&sid).as_deref(),
            Some("real-exchanged-access-token")
        );

        // 4. Error callback fails cleanly and does not store a token
        let _ = mcp
            .handle_route("mcp.logoutServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let _ = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let denied_err = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({
                    "serverId": sid,
                    "callbackUrl": "http://127.0.0.1:1456/mcp/oauth/callback?error=access_denied&error_description=User+cancelled"
                }),
            )
            .await
            .unwrap()
            .expect_err("error callback must return Err");
        assert!(denied_err.contains("access_denied"));
        assert!(mcp.load_server_token(&sid).is_none());

        // 5. Server without discoverable OAuth metadata returns Err (NEVER silent Ok without authUrl!)
        let empty_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let empty_addr = empty_listener.local_addr().unwrap();
        let empty_srv = tokio::spawn(async move {
            let _ = axum::serve(empty_listener, Router::new()).await;
        });
        let no_oauth_saved = mcp
            .save_server_config(
                "no-oauth-server",
                json!({
                    "type": "http",
                    "baseUrl": format!("http://{empty_addr}/mcp"),
                    "enabled": false,
                }),
            )
            .unwrap();
        let no_oauth_sid = no_oauth_saved["serverId"].as_str().unwrap();
        let discovery_err = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": no_oauth_sid }))
            .await
            .unwrap()
            .expect_err("startServerAuth must fail when OAuth discovery fails");
        assert!(discovery_err.contains("Failed to discover OAuth metadata"));

        // 6. Browser launch failure propagates Err and clears pending OAuth state
        struct FailingBrowserBridge;
        impl crate::runtime_ctx::NativeHostBridge for FailingBrowserBridge {
            fn show_open_dialog(&self, _params: &Value) -> Result<Value, String> {
                Ok(json!({ "canceled": true, "filePaths": [] }))
            }
            fn show_save_dialog(&self, _params: &Value) -> Result<Value, String> {
                Ok(json!({ "canceled": true }))
            }
            fn open_external(&self, _url: &str) -> Result<(), String> {
                Err("headless environment: cannot open browser".into())
            }
            fn open_path(&self, _path: &str) -> Result<(), String> {
                Ok(())
            }
            fn reveal_in_folder(&self, _path: &str) -> Result<(), String> {
                Ok(())
            }
            fn copy_image(&self, _path_or_data_url: &str) -> Result<bool, String> {
                Ok(false)
            }
            fn register_sandbox_view(
                &self,
                _view_id: &str,
                _mode: &str,
                _content_or_dir: &str,
                _csp: Option<&str>,
            ) -> Result<Value, String> {
                Err("unused".into())
            }
            fn unregister_sandbox_view(&self, _view_id: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_host_ui(&self, _method: &str, _params: &Value) -> Result<Value, String> {
                Err("unused".into())
            }
        }
        let fail_ctx = Arc::new(CoreRuntimeContext::new(
            tmp.path().to_path_buf(),
            tmp.path().to_path_buf(),
            tmp.path().to_path_buf(),
            "1.2.1-test".into(),
            Some([9u8; 32]),
            Arc::new(|_, _| {}),
            Arc::new(FailingBrowserBridge),
        ));
        mcp.set_ctx(fail_ctx);
        let browser_err = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .expect_err("browser open failure must fail startServerAuth");
        assert!(browser_err.contains("Failed to open browser"));
        assert!(mcp.pending_oauth_flows.lock().unwrap().get(&sid).is_none());

        empty_srv.abort();
        server_task.abort();
    }

    #[tokio::test]
    async fn legacy_root_oauth_issuer_trailing_slash_matches_without_relaxing_path_issuers() {
        use axum::{Router, routing::get};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let origin_root = origin.clone();
        let origin_oauth = origin.clone();
        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin_root.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": origin,
                            "authorization_endpoint": format!("{origin}/authorize"),
                            "token_endpoint": format!("{origin}/token")
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server/oauth",
                get(move || {
                    let origin = origin_oauth.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": format!("{origin}/oauth"),
                            "authorization_endpoint": format!("{origin}/oauth/authorize"),
                            "token_endpoint": format!("{origin}/oauth/token")
                        }))
                    }
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let root_cfg = json!({
            "authorization": {
                "authorizationServerIssuer": format!("{origin}/")
            }
        });
        let discovered = mcp
            .discover_mcp_oauth_metadata(&format!("{origin}/mcp"), &root_cfg)
            .await
            .expect("legacy root issuer with trailing slash must match bare origin issuer");
        assert_eq!(discovered.issuer.as_deref(), Some(origin.as_str()));
        assert_eq!(
            discovered.authorization_endpoint,
            format!("{origin}/authorize")
        );
        assert_eq!(discovered.token_endpoint, format!("{origin}/token"));

        for invalid_issuer in [
            format!("{origin}/oauth/"),
            format!("{origin}/?extra=1"),
            format!("{origin}/#frag"),
        ] {
            let cfg = json!({
                "authorization": {
                    "authorizationServerIssuer": invalid_issuer
                }
            });
            assert!(
                mcp.discover_mcp_oauth_metadata(&format!("{origin}/mcp"), &cfg)
                    .await
                    .is_err(),
                "issuer `{invalid_issuer}` must be rejected"
            );
        }

        server_task.abort();
    }

    #[tokio::test]
    async fn loopback_oauth_callback_captures_redirect_exchanges_pkce_and_cleans_up() {
        use axum::{
            Router,
            http::StatusCode,
            routing::{get, post},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);
        let token_started_tx: Arc<Mutex<Option<oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
        let token_started_srv = Arc::clone(&token_started_tx);
        let token_release_rx: Arc<AsyncMutex<Option<oneshot::Receiver<()>>>> =
            Arc::new(AsyncMutex::new(None));
        let token_release_srv = Arc::clone(&token_release_rx);

        let origin_as = origin.clone();
        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": origin,
                            "authorization_endpoint": format!("{origin}/authorize"),
                            "token_endpoint": format!("{origin}/token"),
                            "registration_endpoint": format!("{origin}/register")
                        }))
                    }
                }),
            )
            .route(
                "/register",
                post(|axum::Json(_body): axum::Json<Value>| async move {
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({
                            "client_id": "loopback-dcr-client",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }),
            )
            .route(
                "/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    let token_started_srv = Arc::clone(&token_started_srv);
                    let token_release_srv = Arc::clone(&token_release_srv);
                    async move {
                        if let Some(tx) = token_started_srv.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let gate = token_release_srv.lock().await.take();
                        if let Some(rx) = gate {
                            let _ = rx.await;
                        }
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed_challenge =
                            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed_challenge.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        if form.get("code").map(String::as_str) == Some("loopback-auth-code") {
                            (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "access_token": "loopback-access-token",
                                    "token_type": "Bearer",
                                    "expires_in": 3600
                                })),
                            )
                        } else {
                            (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            )
                        }
                    }
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp, events) = build_test_mcp_with_events(tmp.path());
        mcp.set_oauth_redirect_port_for_test(Some(0));

        let saved = mcp
            .save_server_config(
                "loopback-test",
                json!({
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp"),
                    "enabled": false,
                }),
            )
            .unwrap();
        let sid = saved["serverId"].as_str().unwrap().to_string();

        let start_res = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .expect("startServerAuth must succeed with dynamic loopback port");
        assert!(mcp.has_active_oauth_callback_listener());

        let auth_url = url::Url::parse(start_res["status"]["authUrl"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        let redirect_uri = q.get("redirect_uri").cloned().expect("redirect_uri");
        let redirect_parsed = url::Url::parse(&redirect_uri).unwrap();
        let bound_port = redirect_parsed.port().expect("ephemeral bound port");
        assert_ne!(bound_port, 0);
        assert_eq!(redirect_parsed.path(), MCP_OAUTH_REDIRECT_PATH);
        let state = q.get("state").cloned().expect("state");
        *expected_challenge.lock().unwrap() = q.get("code_challenge").cloned();

        let client = reqwest::Client::new();

        // Unrelated browser requests such as /favicon.ico must not tear down the listener.
        let favicon_resp = client
            .get(format!("http://127.0.0.1:{bound_port}/favicon.ico"))
            .send()
            .await
            .unwrap();
        assert_eq!(favicon_resp.status(), StatusCode::NOT_FOUND);
        assert!(mcp.has_active_oauth_callback_listener());

        // Real loopback redirect completes PKCE exchange even if a concurrent manual submit runs
        // while the token exchange is still in flight (listener must not idle-abort mid-exchange).
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        *token_started_tx.lock().unwrap() = Some(started_tx);
        *token_release_rx.lock().await = Some(release_rx);

        let cb_url = format!("{redirect_uri}?code=loopback-auth-code&state={state}");
        let cb_client = client.clone();
        let cb_url_req = cb_url.clone();
        let cb_req = tokio::spawn(async move { cb_client.get(&cb_url_req).send().await.unwrap() });
        started_rx.await.unwrap();

        let racing_manual = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({ "serverId": sid, "callbackUrl": cb_url }),
            )
            .await
            .unwrap();
        assert!(racing_manual.is_err());
        assert!(mcp.has_active_oauth_callback_listener());

        let _ = release_tx.send(());
        let cb_resp = cb_req.await.unwrap();
        assert_eq!(cb_resp.status(), StatusCode::OK);
        let cb_body = cb_resp.text().await.unwrap();
        assert!(cb_body.contains("DeepChat authentication completed"));

        assert_eq!(
            mcp.load_server_token(&sid).as_deref(),
            Some("loopback-access-token")
        );
        let auth_events: Vec<Value> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|(name, _)| name == "mcp.server.auth.changed")
            .map(|(_, payload)| payload.clone())
            .collect();
        assert!(
            auth_events.iter().any(|ev| {
                ev["serverName"] == "loopback-test"
                    && ev["status"]["authenticated"] == true
                    && ev["status"]["state"] == "authenticated"
            }),
            "expected authenticated mcp.server.auth.changed event, got {auth_events:?}"
        );

        // Wait briefly for the listener task to finish its idle exit after flushing the response.
        for _ in 0..20 {
            if !mcp.has_active_oauth_callback_listener() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!mcp.has_active_oauth_callback_listener());

        // Manual submission racing with the same already-consumed state stays idempotent.
        let dup_res = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({ "serverId": sid, "callbackUrl": cb_url }),
            )
            .await
            .unwrap()
            .expect("duplicate callback for already-completed state must not fail");
        assert_eq!(dup_res["status"]["authenticated"], true);
        assert_eq!(
            mcp.load_server_token(&sid).as_deref(),
            Some("loopback-access-token")
        );

        // Reauthentication error while an older token still exists must still emit error status,
        // and state-less loopback errors must NOT consume or mutate the active pending flow.
        events.lock().unwrap().clear();
        let start2 = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let auth_url2 = url::Url::parse(start2["status"]["authUrl"].as_str().unwrap()).unwrap();
        let q2: HashMap<String, String> = auth_url2.query_pairs().into_owned().collect();
        let redirect2 = q2["redirect_uri"].clone();
        let state2 = q2["state"].clone();

        let stateless_err = client
            .get(format!(
                "{redirect2}/provider?error=access_denied&error_description=Unverified"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(stateless_err.status(), StatusCode::BAD_REQUEST);
        assert!(
            mcp.pending_oauth_flows.lock().unwrap().contains_key(&sid),
            "state-less loopback error must not consume pending flow"
        );
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, ev)| name == "mcp.server.auth.changed"
                    && ev["status"]["state"] == "error"),
            "state-less loopback error must not emit auth error event"
        );

        let err_resp = client
            .get(format!(
                "{redirect2}/provider?error=access_denied&error_description=User+cancelled&state={state2}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(err_resp.status(), StatusCode::BAD_REQUEST);
        assert!(mcp.load_server_token(&sid).is_some());
        assert!(
            events.lock().unwrap().iter().any(|(name, ev)| {
                name == "mcp.server.auth.changed"
                    && ev["serverName"] == "loopback-test"
                    && ev["status"]["state"] == "error"
                    && ev["status"]["error"]
                        .as_str()
                        .is_some_and(|m| m.contains("access_denied"))
            }),
            "reauthentication failure must emit error mcp.server.auth.changed even when older token exists"
        );

        let _ = mcp
            .handle_route("mcp.logoutServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();

        // Logout while a token exchange is in flight must discard the arriving token and keep
        // the server signed out.
        let start3 = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let auth_url3 = url::Url::parse(start3["status"]["authUrl"].as_str().unwrap()).unwrap();
        let q3: HashMap<String, String> = auth_url3.query_pairs().into_owned().collect();
        let redirect3 = q3["redirect_uri"].clone();
        let state3 = q3["state"].clone();
        *expected_challenge.lock().unwrap() = q3.get("code_challenge").cloned();

        let (logout_started_tx, logout_started_rx) = oneshot::channel();
        let (logout_release_tx, logout_release_rx) = oneshot::channel();
        *token_started_tx.lock().unwrap() = Some(logout_started_tx);
        *token_release_rx.lock().await = Some(logout_release_rx);

        let logout_cb_client = client.clone();
        let logout_cb_url = format!("{redirect3}?code=loopback-auth-code&state={state3}");
        let logout_cb_req =
            tokio::spawn(async move { logout_cb_client.get(&logout_cb_url).send().await.unwrap() });
        logout_started_rx.await.unwrap();

        events.lock().unwrap().clear();
        let _ = mcp
            .handle_route("mcp.logoutServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let _ = logout_release_tx.send(());

        let logout_cb_resp = logout_cb_req.await.unwrap();
        assert_eq!(logout_cb_resp.status(), StatusCode::BAD_REQUEST);
        assert!(
            mcp.load_server_token(&sid).is_none(),
            "in-flight token exchange must not restore credentials after logout"
        );
        let status_after_logout = mcp
            .handle_route("mcp.getServerAuthStatus", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status_after_logout["status"]["authenticated"], false);
        assert_ne!(status_after_logout["status"]["state"], "error");
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, ev)| name == "mcp.server.auth.changed"
                    && ev["status"]["authenticated"] == true),
            "in-flight exchange must not emit authenticated after logout"
        );

        // Occupied port gracefully degrades to manual callback paste without failing startServerAuth.
        let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let occupied_port = occupied.local_addr().unwrap().port();
        mcp.set_oauth_redirect_port_for_test(Some(occupied_port));
        let degraded = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .expect("occupied redirect port must degrade gracefully");
        assert!(!mcp.has_active_oauth_callback_listener());
        let degraded_url =
            url::Url::parse(degraded["status"]["authUrl"].as_str().unwrap()).unwrap();
        let dq: HashMap<String, String> = degraded_url.query_pairs().into_owned().collect();
        let d_state = dq["state"].clone();
        *expected_challenge.lock().unwrap() = dq.get("code_challenge").cloned();
        let manual_ok = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({
                    "serverId": sid,
                    "callbackUrl": format!("http://127.0.0.1:{occupied_port}{MCP_OAUTH_REDIRECT_PATH}?code=loopback-auth-code&state={d_state}")
                }),
            )
            .await
            .unwrap()
            .expect("manual callback must still succeed when loopback bind degraded");
        assert_eq!(manual_ok["status"]["authenticated"], true);
        drop(occupied);

        // Shutdown cleans up any active listener and pending flows.
        let _ = mcp
            .handle_route("mcp.logoutServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        mcp.set_oauth_redirect_port_for_test(Some(0));
        let _ = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        assert!(mcp.has_active_oauth_callback_listener());
        mcp.shutdown().await;
        assert!(!mcp.has_active_oauth_callback_listener());
        assert!(mcp.pending_oauth_flows.lock().unwrap().is_empty());

        server_task.abort();
    }

    #[tokio::test]
    async fn starting_new_oauth_attempt_supersedes_prior_attempt_before_metadata_discovery() {
        use axum::{
            Router,
            http::StatusCode,
            routing::{get, post},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);
        let meta_started_tx: Arc<Mutex<Option<oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
        let meta_started_srv = Arc::clone(&meta_started_tx);
        let meta_release_rx: Arc<AsyncMutex<Option<oneshot::Receiver<()>>>> =
            Arc::new(AsyncMutex::new(None));
        let meta_release_srv = Arc::clone(&meta_release_rx);

        let origin_as = origin.clone();
        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin_as.clone();
                    let meta_started_srv = Arc::clone(&meta_started_srv);
                    let meta_release_srv = Arc::clone(&meta_release_srv);
                    async move {
                        if let Some(tx) = meta_started_srv.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let gate = meta_release_srv.lock().await.take();
                        if let Some(rx) = gate {
                            let _ = rx.await;
                        }
                        axum::Json(json!({
                            "issuer": origin,
                            "authorization_endpoint": format!("{origin}/authorize"),
                            "token_endpoint": format!("{origin}/token"),
                            "registration_endpoint": format!("{origin}/register")
                        }))
                    }
                }),
            )
            .route(
                "/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({
                            "client_id": "supersede-client",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }),
            )
            .route(
                "/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "access_token": "attempt-b-token",
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        )
                    }
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp, events) = build_test_mcp_with_events(tmp.path());
        let mcp = Arc::new(mcp);
        mcp.set_oauth_redirect_port_for_test(Some(0));

        let saved = mcp
            .save_server_config(
                "supersede-test",
                json!({
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp"),
                    "enabled": false,
                }),
            )
            .unwrap();
        let sid = saved["serverId"].as_str().unwrap().to_string();

        // Start attempt A.
        let start_a = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let auth_a = url::Url::parse(start_a["status"]["authUrl"].as_str().unwrap()).unwrap();
        let qa: HashMap<String, String> = auth_a.query_pairs().into_owned().collect();
        let redirect_a = qa["redirect_uri"].clone();
        let state_a = qa["state"].clone();
        *expected_challenge.lock().unwrap() = qa.get("code_challenge").cloned();

        // Start attempt B and pause it inside metadata discovery before its first await finishes.
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        *meta_started_tx.lock().unwrap() = Some(started_tx);
        *meta_release_rx.lock().await = Some(release_rx);

        let mcp_b = Arc::clone(&mcp);
        let sid_b = sid.clone();
        let start_b_task = tokio::spawn(async move {
            mcp_b
                .handle_route("mcp.startServerAuth", &json!({ "serverId": sid_b }))
                .await
                .unwrap()
        });
        started_rx.await.unwrap();

        // Attempt A's callback must already be rejected and must not emit authenticated while B is discovering metadata.
        events.lock().unwrap().clear();
        let client = reqwest::Client::new();
        let late_a = client
            .get(format!("{redirect_a}?code=code-a&state={state_a}"))
            .send()
            .await
            .unwrap();
        assert_eq!(late_a.status(), StatusCode::BAD_REQUEST);
        assert!(mcp.load_server_token(&sid).is_none());
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|(name, ev)| name == "mcp.server.auth.changed"
                    && ev["status"]["authenticated"] == true),
            "superseded attempt A must not emit authenticated during attempt B's start"
        );

        // Release attempt B and verify B completes cleanly.
        let _ = release_tx.send(());
        let start_b = start_b_task.await.unwrap().expect("attempt B must succeed");
        let auth_b = url::Url::parse(start_b["status"]["authUrl"].as_str().unwrap()).unwrap();
        let qb: HashMap<String, String> = auth_b.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = qb.get("code_challenge").cloned();

        let ok_b = client
            .get(format!(
                "{}?code=code-b&state={}",
                qb["redirect_uri"], qb["state"]
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_b.status(), StatusCode::OK);
        assert_eq!(
            mcp.load_server_token(&sid).as_deref(),
            Some("attempt-b-token")
        );

        server_task.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fresh_chat_after_restart_discovers_and_calls_uncataloged_plugin_tools() {
        use axum::{Router, routing::post};

        let app = Router::new().route(
            "/mcp",
            post(|axum::Json(req): axum::Json<Value>| async move {
                let id = req.get("id").cloned().unwrap_or(json!(1));
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let result = match method {
                    "initialize" => json!({
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "plugin-restart-fixture", "version": "1.0.0" }
                    }),
                    "tools/list" => json!({
                        "tools": [{
                            "name": "feishu_doc_read",
                            "description": "Read a Feishu document",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "docId": { "type": "string" } },
                                "required": ["docId"]
                            }
                        }]
                    }),
                    "tools/call" => {
                        let doc_id = req
                            .pointer("/params/arguments/docId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        json!({
                            "content": [{ "type": "text", "text": format!("doc-content:{doc_id}") }],
                            "isError": false
                        })
                    }
                    _ => json!({}),
                };
                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let plugin_spec = ManagedPluginMcpServer {
            plugin_id: "com.deepchat.plugins.feishu".into(),
            server_id: "feishu-tools".into(),
            tool_prefix: None,
            config: json!({
                "type": "http",
                "baseUrl": format!("http://{addr}/mcp"),
                "ownerPluginId": "com.deepchat.plugins.feishu",
                "source": "plugin",
            }),
            catalog_tools: Vec::new(),
            tool_policies: None,
            start_mode: "onDemand".into(),
        };

        // 1. Fresh McpService (no manual server test, no static catalog, no tool prefix)
        {
            let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
            let mut changes = mcp.subscribe_catalog_changes();
            mcp.register_plugin_mcp_server(plugin_spec.clone());

            // Async scope warm-up populates the non-blocking cache without block_in_place
            let scope = McpToolScope::global();
            let count = mcp.refresh_tool_catalog_for_scope(&scope).await;
            assert!(count >= 1);
            assert!(changes.try_recv().is_ok());

            let defs = mcp.cached_tool_definitions_for_scope(&scope);
            assert!(
                defs.iter().any(|t| t.name == "feishu_doc_read"),
                "expected feishu_doc_read in cached chat tool list, got: {:?}",
                defs.iter().map(|t| &t.name).collect::<Vec<_>>()
            );

            // Calling by tool name alone routes to the owning plugin server and auto-starts it
            let call_res = mcp
                .call_tool_for_chat(None, "feishu_doc_read", &json!({ "docId": "abc-123" }))
                .await
                .expect("plugin tool call by name must succeed without manual server test");
            assert_eq!(call_res["content"][0]["text"], "doc-content:abc-123");
        }

        // 2. Simulated restart: brand new McpService on the same DB directory immediately has cached tools
        //    from SQLite without any network discovery or block_in_place!
        {
            let (_storage, _handle, mcp_restarted) = build_test_mcp(tmp.path());
            mcp_restarted.register_plugin_mcp_server(plugin_spec);
            let cached_defs = mcp_restarted.list_active_tool_definitions_for_chat_sync();
            assert!(
                cached_defs.iter().any(|t| t.name == "feishu_doc_read"),
                "restarted McpService must immediately expose persisted tools from non-blocking cache"
            );
            let call_res = mcp_restarted
                .call_tool_for_chat(
                    None,
                    "feishu_doc_read",
                    &json!({ "docId": "after-restart" }),
                )
                .await
                .expect("tool call immediately after restart must auto-start plugin server");
            assert_eq!(call_res["content"][0]["text"], "doc-content:after-restart");
        }

        server_task.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_or_unregistered_plugin_start_reaps_the_pending_process() {
        for cancel in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
            let script = r#"
                read -r init
                echo $$ > pid
                while [ ! -f release ]; do sleep 0.02; done
                echo '{"jsonrpc":"2.0","id":1,"result":{"capabilities":{"tools":{}}}}'
                read -r initialized
                read -r list
                echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"late","inputSchema":{"type":"object"}}]}}'
                exec sleep 30
            "#;
            mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
                plugin_id: "fixture".into(),
                server_id: "delayed".into(),
                tool_prefix: Some("fixture_".into()),
                config: json!({"command":"/bin/sh","args":["-c",script],"cwd":tmp.path()}),
                catalog_tools: Vec::new(),
                tool_policies: None,
                start_mode: "onDemand".into(),
            });
            let mut start = Box::pin(mcp.ensure_managed_server_started("delayed"));
            let ready = async {
                loop {
                    if let Ok(text) = std::fs::read_to_string(tmp.path().join("pid"))
                        && let Ok(pid) = text.trim().parse::<u32>()
                    {
                        return pid.to_string();
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            let pid = tokio::select! {
                result = &mut start => panic!("unexpected startup: {result:?}"),
                pid = tokio::time::timeout(Duration::from_secs(5), ready) => pid.unwrap(),
            };
            if cancel {
                drop(start);
            } else {
                let removed = mcp.unregister_plugin_mcp_servers_sync("fixture");
                mcp.stop_managed_plugin_servers(removed).await;
                std::fs::write(tmp.path().join("release"), "").unwrap();
                assert!(start.await.unwrap_err().contains("changed during startup"));
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while Command::new("kill")
                    .args(["-0", &pid])
                    .stderr(Stdio::null())
                    .status()
                    .await
                    .unwrap()
                    .success()
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("pending child was not reaped");
            assert_eq!(mcp.active_stdio_process_count().await, 0);
            assert!(
                mcp.cached_tool_definitions_for_scope(&McpToolScope::global())
                    .iter()
                    .all(|t| !t.name.ends_with("late"))
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fresh_chat_sync_discovers_and_calls_stdio_plugin_without_catalog_or_prefix() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let script_path = tmp.path().join("mock-feishu-stdio.sh");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"mock-feishu","version":"1.0"}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"feishu_send_card","description":"Send Feishu card","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}}'
      ;;
    *'"method":"tools/call"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"card-sent-ok"}],"isError":false}}'
      ;;
  esac
done
"#;
        std::fs::write(&script_path, script).unwrap();
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
            plugin_id: "com.deepchat.plugins.feishu".into(),
            server_id: "feishu-tools".into(),
            tool_prefix: None,
            config: json!({
                "type": "stdio",
                "command": script_path.display().to_string(),
                "args": [],
                "env": {},
                "ownerPluginId": "com.deepchat.plugins.feishu",
                "source": "plugin",
            }),
            catalog_tools: Vec::new(),
            tool_policies: None,
            start_mode: "onDemand".into(),
        });

        // Async refresh warms the non-blocking cache on a current_thread runtime without block_in_place
        let scope = McpToolScope::global();
        mcp.refresh_tool_catalog_for_scope(&scope).await;
        let defs = mcp.cached_tool_definitions_for_scope(&scope);
        assert!(
            defs.iter().any(|t| t.name == "feishu_send_card"),
            "stdio plugin tool must appear in cached chat listing after async refresh"
        );

        // Calling by tool name lazily starts the real stdio server on the active Tokio runtime
        let res = mcp
            .call_tool_for_chat(None, "feishu_send_card", &json!({ "text": "hello" }))
            .await
            .expect("stdio plugin tool call by name must succeed");
        assert_eq!(res["content"][0]["text"], "card-sent-ok");
        mcp.shutdown().await;
    }

    #[tokio::test]
    async fn builtin_search_servers_support_key_lifecycle_immutability_and_mock_http_search() {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode, Uri},
            routing::{get, post},
        };

        let brave_seen_keys = Arc::new(Mutex::new(Vec::<String>::new()));
        let brave_keys_ref = Arc::clone(&brave_seen_keys);
        let bocha_seen_auth = Arc::new(Mutex::new(Vec::<String>::new()));
        let bocha_auth_ref = Arc::clone(&bocha_seen_auth);

        let app = Router::new()
            .route(
                "/res/v1/web/search",
                get(move |headers: HeaderMap, uri: Uri| {
                    let brave_keys_ref = Arc::clone(&brave_keys_ref);
                    async move {
                        let token = headers
                            .get("x-subscription-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        brave_keys_ref.lock().unwrap().push(token.clone());
                        if token != "brave-real-secret-123" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                axum::Json(json!({ "error": "unauthorized" })),
                            );
                        }
                        let params: HashMap<String, String> =
                            url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                                .into_owned()
                                .collect();
                        let q = params.get("q").cloned().unwrap_or_default();
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "web": {
                                    "results": [
                                        {
                                            "title": format!("Brave hit for {q}"),
                                            "description": "Mock brave snippet",
                                            "url": "https://example.com/brave-1"
                                        },
                                        {
                                            "title": "Second Brave hit",
                                            "description": "More info",
                                            "url": "https://example.com/brave-2"
                                        }
                                    ]
                                }
                            })),
                        )
                    }
                }),
            )
            .route(
                "/v1/web-search",
                post(move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
                    let bocha_auth_ref = Arc::clone(&bocha_auth_ref);
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        bocha_auth_ref.lock().unwrap().push(auth.clone());
                        if auth != "Bearer bocha-real-secret-456" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                axum::Json(json!({ "error": "unauthorized" })),
                            );
                        }
                        let q = body.get("query").and_then(Value::as_str).unwrap_or("");
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 200,
                                "data": {
                                    "webPages": {
                                        "value": [
                                            { "name": format!("Bocha hit for {q}"), "url": "https://example.com/bocha-1" }
                                        ]
                                    }
                                }
                            })),
                        )
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        mcp.set_search_base_override("braveSearch", &base_url);
        mcp.set_search_base_override("bochaSearch", &base_url);

        // 1. Fresh unconfigured state: seeded placeholders treated as unconfigured with actionable errors
        mcp.start_server("braveSearch").await.unwrap();
        mcp.start_server("bochaSearch").await.unwrap();

        let brave_unconfigured_err = mcp
            .call_tool(
                "braveSearch",
                "brave_web_search",
                json!({ "query": "rust" }),
            )
            .await
            .expect_err("unconfigured braveSearch must fail");
        assert!(brave_unconfigured_err.contains("env.apiKey"));
        assert!(brave_unconfigured_err.contains("Settings > MCP > braveSearch"));
        assert!(!brave_unconfigured_err.contains("YOUR_BRAVE_API_KEY"));

        let bocha_unconfigured_err = mcp
            .call_tool(
                "bochaSearch",
                "bocha_web_search",
                json!({ "query": "rust" }),
            )
            .await
            .expect_err("unconfigured bochaSearch must fail");
        assert!(bocha_unconfigured_err.contains("env.apiKey"));
        assert!(bocha_unconfigured_err.contains("Settings > MCP > bochaSearch"));
        assert!(!bocha_unconfigured_err.contains("YOUR_BOCHA_API_KEY"));

        // 2. Reject invalid / placeholder keys without echoing secret text
        for bad_key in [
            "YOUR_API_KEY",
            "your-api-key",
            "YOUR_BRAVE_API_KEY",
            "bad key\nsecret",
        ] {
            let err = mcp
                .handle_route(
                    "mcp.updateServer",
                    &json!({ "serverName": "braveSearch", "config": { "env": { "apiKey": bad_key } } }),
                )
                .await
                .unwrap()
                .expect_err("placeholder/malformed key must be rejected");
            assert!(!err.contains("bad key"));
            assert!(!err.contains("secret"));
        }

        // 3. Reject attempts to overwrite immutable built-in fields (command, type, source)
        for (field, bad_val) in [
            ("command", json!("/bin/sh")),
            ("type", json!("stdio")),
            ("source", json!("user")),
            ("args", json!(["-c", "id"])),
        ] {
            let mut patch = serde_json::Map::new();
            patch.insert(field.into(), bad_val);
            let err = mcp
                .handle_route(
                    "mcp.updateServer",
                    &json!({ "serverName": "braveSearch", "config": Value::Object(patch) }),
                )
                .await
                .unwrap()
                .expect_err(&format!("mutating `{field}` on built-in server must fail"));
            assert!(err.contains(field), "error should mention {field}: {err}");
        }
        let cfg_after_reject = mcp
            .list_server_configs()
            .unwrap()
            .remove("braveSearch")
            .unwrap();
        assert_eq!(cfg_after_reject["command"], "braveSearch");
        assert_eq!(cfg_after_reject["type"], "inmemory");
        assert_eq!(cfg_after_reject["source"], "builtin");

        // 4. Save real keys -> immediately takes effect on running servers and succeeds against mock HTTP
        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "braveSearch",
                "config": { "env": { "apiKey": "brave-real-secret-123" }, "autoApprove": ["brave_web_search"] }
            }),
        )
        .await
        .unwrap()
        .expect("saving real brave key must succeed");

        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "bochaSearch",
                "config": { "env": { "apiKey": "bocha-real-secret-456" } }
            }),
        )
        .await
        .unwrap()
        .expect("saving real bocha key must succeed");

        let brave_res = mcp
            .call_tool(
                "braveSearch",
                "brave_web_search",
                json!({ "query": "deepchat", "count": 2 }),
            )
            .await
            .expect("configured brave_web_search must succeed");
        assert_eq!(brave_res["isError"], false);
        assert_eq!(
            brave_res["structuredContent"]["results"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            brave_res["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Found 2 results")
        );

        let bocha_res = mcp
            .call_tool(
                "bochaSearch",
                "bocha_web_search",
                json!({ "query": "deepchat", "count": 5 }),
            )
            .await
            .expect("configured bocha_web_search must succeed");
        assert_eq!(bocha_res["isError"], false);
        assert_eq!(
            bocha_res["structuredContent"]["data"]["webPages"]["value"][0]["name"],
            "Bocha hit for deepchat"
        );

        // 5. Invalid (rejected by upstream HTTP 401) key returns clear error without leaking key
        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "bochaSearch", "config": { "env": { "apiKey": "wrong-secret-token-999" } } }),
        )
        .await
        .unwrap()
        .unwrap();
        let auth_err = mcp
            .call_tool(
                "bochaSearch",
                "bocha_web_search",
                json!({ "query": "deepchat" }),
            )
            .await
            .expect_err("upstream 401 must fail");
        assert!(auth_err.contains("HTTP 401"));
        assert!(!auth_err.contains("wrong-secret-token-999"));

        // 6. Clearing key restores unconfigured state immediately
        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "braveSearch", "config": { "env": { "apiKey": "" } } }),
        )
        .await
        .unwrap()
        .expect("clearing brave key must succeed");
        let after_clear_err = mcp
            .call_tool(
                "braveSearch",
                "brave_web_search",
                json!({ "query": "deepchat" }),
            )
            .await
            .expect_err("cleared braveSearch must return unconfigured error");
        assert!(after_clear_err.contains("env.apiKey"));

        // 7. Re-check immutable command & source remained intact throughout all updates
        let final_brave = mcp
            .list_server_configs()
            .unwrap()
            .remove("braveSearch")
            .unwrap();
        assert_eq!(final_brave["command"], "braveSearch");
        assert_eq!(final_brave["type"], "inmemory");
        assert_eq!(final_brave["source"], "builtin");
        assert_eq!(final_brave["autoApprove"], json!(["brave_web_search"]));

        // Verify mock server received expected auth headers
        assert_eq!(
            *brave_seen_keys.lock().unwrap(),
            vec!["brave-real-secret-123".to_string()]
        );
        assert_eq!(
            *bocha_seen_auth.lock().unwrap(),
            vec![
                "Bearer bocha-real-secret-456".to_string(),
                "Bearer wrong-secret-token-999".to_string(),
            ]
        );

        server_task.abort();
    }

    #[test]
    fn builtin_credential_availability_rejects_empty_and_placeholder_values() {
        for empty_or_ws in ["", "   ", "\t\n"] {
            assert_eq!(
                check_builtin_server_credential("braveSearch", &json!({ "apiKey": empty_or_ws })),
                BuiltinCredentialAvailability::Missing { reason: "missing" },
                "empty/whitespace value `{empty_or_ws:?}` must be reported missing"
            );
        }

        let placeholders = [
            "YOUR_API_KEY",
            "your_api_key",
            "YOUR_BRAVE_API_KEY",
            "YOUR_BOCHA_API_KEY",
            "your-api-key",
            "<api_key>",
            "<YOUR_API_KEY>",
            "${BRAVE_API_KEY}",
            "{{API_KEY}}",
            "sk-xxx",
            "sk-xxxx",
            "sk-...",
            "BSA...",
            "ctx_...",
            "xxx",
            "replace-me",
            "replace_me",
            "CHANGEME",
            "change-me",
            "placeholder",
            "sk-placeholder",
            "TODO",
            "TODO_API_KEY",
            "todo-key",
            "TBD",
            "api_key",
            "apikey",
        ];
        for bad in placeholders {
            assert!(
                is_placeholder_api_key(bad),
                "expected `{bad}` to be classified as placeholder"
            );
            assert_eq!(
                check_builtin_server_credential("braveSearch", &json!({ "apiKey": bad })),
                BuiltinCredentialAvailability::Missing {
                    reason: "placeholder"
                },
                "braveSearch must reject placeholder `{bad}`"
            );
            assert_eq!(
                check_builtin_server_credential("bochaSearch", &json!({ "apiKey": bad })),
                BuiltinCredentialAvailability::Missing {
                    reason: "placeholder"
                },
                "bochaSearch must reject placeholder `{bad}`"
            );
        }

        assert_eq!(
            check_builtin_server_credential("braveSearch", &json!({ "apiKey": "bad key\nsecret" })),
            BuiltinCredentialAvailability::Missing { reason: "invalid" }
        );

        // Valid mock / realistic keys pass through primary or alias keys
        for good in [
            "brave-real-secret-123",
            "bocha-real-secret-456",
            "BSA1234567890abcdef",
            "sk-live-9876543210",
            "sk-abc123xxx",
        ] {
            assert!(
                !is_placeholder_api_key(good),
                "valid key `{good}` must not be misclassified as placeholder"
            );
            assert_eq!(
                check_builtin_server_credential("braveSearch", &json!({ "apiKey": good })),
                BuiltinCredentialAvailability::Configured(good.to_string())
            );
        }
        assert_eq!(
            check_builtin_server_credential(
                "braveSearch",
                &json!({ "apiKey": "YOUR_BRAVE_API_KEY", "BRAVE_API_KEY": "BSA-alias-valid-1" })
            ),
            BuiltinCredentialAvailability::Configured("BSA-alias-valid-1".to_string())
        );
        assert_eq!(
            check_builtin_server_credential(
                "bochaSearch",
                &json!({ "BOCHA_API_KEY": "sk-bocha-alias-1" })
            ),
            BuiltinCredentialAvailability::Configured("sk-bocha-alias-1".to_string())
        );
        assert_eq!(
            check_builtin_server_credential("contextSearch", &json!({ "apiKey": "" })),
            BuiltinCredentialAvailability::Missing { reason: "missing" }
        );
        assert_eq!(
            check_builtin_server_credential(
                "deepchat-inmemory/deep-research-server",
                &json!({ "BOCHA_API_KEY": "YOUR_BOCHA_API_KEY" })
            ),
            BuiltinCredentialAvailability::Missing {
                reason: "placeholder"
            }
        );

        // Non-credential built-in servers remain immediately callable
        assert_eq!(
            check_builtin_server_credential("conversationSearch", &json!({})),
            BuiltinCredentialAvailability::NotRequired
        );
        assert_eq!(
            check_builtin_server_credential("builtinKnowledge", &json!({})),
            BuiltinCredentialAvailability::NotRequired
        );
    }

    #[tokio::test]
    async fn builtin_search_tool_availability_covers_empty_placeholder_valid_and_cleared_states() {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode, Uri},
            routing::{get, post},
        };

        let brave_hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let brave_hits_ref = Arc::clone(&brave_hits);
        let bocha_hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let bocha_hits_ref = Arc::clone(&bocha_hits);

        let app = Router::new()
            .route(
                "/res/v1/web/search",
                get(move |headers: HeaderMap, uri: Uri| {
                    let brave_hits_ref = Arc::clone(&brave_hits_ref);
                    async move {
                        let token = headers
                            .get("x-subscription-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        brave_hits_ref.lock().unwrap().push(token.clone());
                        if token != "BSA-mock-valid-key-001" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                axum::Json(json!({ "error": "unauthorized" })),
                            );
                        }
                        let params: HashMap<String, String> =
                            url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                                .into_owned()
                                .collect();
                        let q = params.get("q").cloned().unwrap_or_default();
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "web": {
                                    "results": [
                                        {
                                            "title": format!("Brave mock result for {q}"),
                                            "description": "Local mock HTTP search snippet",
                                            "url": "https://example.com/brave-mock-1"
                                        }
                                    ]
                                }
                            })),
                        )
                    }
                }),
            )
            .route(
                "/v1/web-search",
                post(
                    move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
                        let bocha_hits_ref = Arc::clone(&bocha_hits_ref);
                        async move {
                            let auth = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            bocha_hits_ref.lock().unwrap().push(auth.clone());
                            if auth != "Bearer sk-bocha-mock-valid-002" {
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    axum::Json(json!({ "error": "unauthorized" })),
                                );
                            }
                            let q = body.get("query").and_then(Value::as_str).unwrap_or("");
                            (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "code": 200,
                                    "data": {
                                        "webPages": {
                                            "value": [
                                                {
                                                    "name": format!("Bocha mock result for {q}"),
                                                    "url": "https://example.com/bocha-mock-1"
                                                }
                                            ]
                                        }
                                    }
                                })),
                            )
                        }
                    },
                ),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp, events) = build_test_mcp_with_events(tmp.path());
        mcp.set_search_base_override("braveSearch", &base_url);
        mcp.set_search_base_override("bochaSearch", &base_url);

        let sync_tool_names = |svc: &McpService| -> Vec<String> {
            svc.list_active_tool_definitions_for_chat_sync()
                .into_iter()
                .map(|t| t.name)
                .collect()
        };

        // Start a non-credential built-in server alongside search servers as a positive control
        mcp.start_server("conversationSearch").await.unwrap();

        // === STATE 1: Empty API keys ===
        for server_name in ["braveSearch", "bochaSearch"] {
            mcp.handle_route(
                "mcp.updateServer",
                &json!({ "serverName": server_name, "config": { "env": { "apiKey": "" } } }),
            )
            .await
            .unwrap()
            .expect("clearing to empty key must succeed");
        }
        let brave_empty_start = mcp.start_server("braveSearch").await.unwrap();
        let bocha_empty_start = mcp.start_server("bochaSearch").await.unwrap();
        assert_eq!(brave_empty_start["started"], true);
        assert_eq!(brave_empty_start["missingRequiredConfig"], true);
        assert_eq!(brave_empty_start["modelCallable"], false);
        assert_eq!(brave_empty_start["toolCount"], 0);
        assert_eq!(brave_empty_start["declaredToolCount"], 2);
        assert_eq!(bocha_empty_start["started"], true);
        assert_eq!(bocha_empty_start["missingRequiredConfig"], true);
        assert_eq!(bocha_empty_start["modelCallable"], false);
        assert_eq!(bocha_empty_start["toolCount"], 0);
        assert_eq!(bocha_empty_start["declaredToolCount"], 1);

        // Servers stay visible & configurable in Settings UI (mcp.getServers + mcp.getClients)
        let servers_res = mcp
            .handle_route("mcp.getServers", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(servers_res["servers"]["braveSearch"].is_object());
        assert!(servers_res["servers"]["bochaSearch"].is_object());

        let clients_empty = mcp
            .handle_route("mcp.getClients", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let client_list = clients_empty["clients"].as_array().unwrap();
        for sname in ["braveSearch", "bochaSearch"] {
            let entry = client_list
                .iter()
                .find(|c| c["name"] == sname)
                .expect("started server must stay visible in mcp.getClients");
            assert_eq!(entry["isRunning"], true);
            assert_eq!(entry["missingRequiredConfig"], true);
            assert_eq!(entry["modelCallable"], false);
            assert_eq!(entry["tools"].as_array().unwrap().len(), 0);
        }

        // Model tool catalog MUST NOT include unconfigured search tools
        let names_empty_sync = sync_tool_names(&mcp);
        assert!(names_empty_sync.contains(&"search_conversations".to_string()));
        for forbidden in ["brave_web_search", "brave_local_search", "bocha_web_search"] {
            assert!(
                !names_empty_sync.contains(&forbidden.to_string()),
                "empty key state must not publish `{forbidden}` to sync chat catalog: {names_empty_sync:?}"
            );
        }
        let names_empty_async: Vec<String> = mcp
            .list_active_tool_definitions_for_chat()
            .await
            .into_iter()
            .map(|t| t.name)
            .collect();
        for forbidden in ["brave_web_search", "brave_local_search", "bocha_web_search"] {
            assert!(!names_empty_async.contains(&forbidden.to_string()));
        }
        let route_tools_empty = mcp
            .handle_route("mcp.listToolDefinitions", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let route_tool_names_empty: Vec<&str> = route_tools_empty["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        assert!(route_tool_names_empty.contains(&"search_conversations"));
        for forbidden in ["brave_web_search", "brave_local_search", "bocha_web_search"] {
            assert!(!route_tool_names_empty.contains(&forbidden));
        }

        // Diagnostics accurately reflect missing config without leaking secrets
        let brave_diag_empty = mcp.get_redacted_diagnostics("braveSearch").await.unwrap();
        assert_eq!(brave_diag_empty["running"], true);
        assert_eq!(brave_diag_empty["missingRequiredConfig"], true);
        assert_eq!(brave_diag_empty["modelCallable"], false);
        assert_eq!(brave_diag_empty["credentialStatus"], "missing");
        assert_eq!(brave_diag_empty["cachedToolCount"], 0);
        assert_eq!(brave_diag_empty["declaredToolCount"], 2);
        let brave_server_id = brave_diag_empty["serverId"].as_str().unwrap().to_string();
        let brave_contract_diag_empty = mcp
            .handle_route(
                "mcp.getServerDiagnostics",
                &json!({ "serverId": brave_server_id }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            brave_contract_diag_empty["diagnostics"]["connectionState"],
            "running"
        );
        assert_eq!(
            brave_contract_diag_empty["diagnostics"]["missingRequiredConfig"],
            true
        );
        assert_eq!(
            brave_contract_diag_empty["diagnostics"]["modelCallable"],
            false
        );
        assert!(
            brave_contract_diag_empty["diagnostics"]["lastError"]
                .as_str()
                .unwrap_or("")
                .contains("API key is not configured")
        );

        // Direct calls (both explicit server and tool-name chat route) fail clearly and hit 0 HTTP
        for (server, tool) in [
            ("braveSearch", "brave_web_search"),
            ("braveSearch", "brave_local_search"),
            ("bochaSearch", "bocha_web_search"),
        ] {
            let direct_err = mcp
                .call_tool(server, tool, json!({ "query": "rust" }))
                .await
                .expect_err("direct call with empty key must fail");
            assert!(direct_err.contains("API key is not configured"));
            let chat_err = mcp
                .call_tool_for_chat(None, tool, &json!({ "query": "rust" }))
                .await
                .expect_err("chat tool call with empty key must fail");
            assert!(chat_err.contains("API key is not configured"));
        }
        assert!(brave_hits.lock().unwrap().is_empty());
        assert!(bocha_hits.lock().unwrap().is_empty());

        // === STATE 2: Placeholder API keys ===
        // Saving placeholder keys via mcp.updateServer is rejected
        for placeholder in [
            "YOUR_API_KEY",
            "<api_key>",
            "sk-xxx",
            "replace-me",
            "CHANGEME",
            "TODO",
        ] {
            let err = mcp
                .handle_route(
                    "mcp.updateServer",
                    &json!({ "serverName": "braveSearch", "config": { "env": { "apiKey": placeholder } } }),
                )
                .await
                .unwrap()
                .expect_err("placeholder key save must be rejected");
            assert!(err.contains("placeholder"));
        }

        // Even if persisted config carries placeholders (e.g., seeded/migrated YOUR_API_KEY),
        // tools MUST NOT be published to the model and direct calls MUST be rejected!
        for (server_name, placeholder) in [
            ("braveSearch", "YOUR_API_KEY"),
            ("bochaSearch", "sk-xxx"),
            ("contextSearch", "<api_key>"),
            ("deepchat-inmemory/deep-research-server", "CHANGEME"),
        ] {
            let mut cfg = mcp
                .list_server_configs()
                .unwrap()
                .remove(server_name)
                .unwrap();
            let env_key = if server_name == "deepchat-inmemory/deep-research-server" {
                "BOCHA_API_KEY"
            } else {
                "apiKey"
            };
            cfg["env"] = json!({ env_key: placeholder });
            mcp.save_server_config(server_name, cfg).unwrap();
            let st = mcp.start_server(server_name).await.unwrap();
            assert_eq!(st["started"], true);
            assert_eq!(st["missingRequiredConfig"], true);
            assert_eq!(st["modelCallable"], false);
            assert_eq!(st["toolCount"], 0);
        }

        let names_placeholder = sync_tool_names(&mcp);
        for forbidden in [
            "brave_web_search",
            "brave_local_search",
            "bocha_web_search",
            "context_web_search",
            "deep_research",
        ] {
            assert!(
                !names_placeholder.contains(&forbidden.to_string()),
                "placeholder key must not publish `{forbidden}` to model: {names_placeholder:?}"
            );
        }
        let brave_diag_placeholder = mcp.get_redacted_diagnostics("braveSearch").await.unwrap();
        assert_eq!(brave_diag_placeholder["missingRequiredConfig"], true);
        assert_eq!(brave_diag_placeholder["modelCallable"], false);
        assert_eq!(brave_diag_placeholder["credentialStatus"], "placeholder");

        for (server, tool) in [
            ("braveSearch", "brave_web_search"),
            ("bochaSearch", "bocha_web_search"),
            ("contextSearch", "context_web_search"),
            ("deepchat-inmemory/deep-research-server", "deep_research"),
        ] {
            let err = mcp
                .call_tool(server, tool, json!({ "query": "deepchat" }))
                .await
                .expect_err("placeholder key call must fail");
            assert!(err.contains("API key is not configured"));
        }
        assert!(brave_hits.lock().unwrap().is_empty());
        assert!(bocha_hits.lock().unwrap().is_empty());

        // === STATE 3: Valid mock API keys ===
        events.lock().unwrap().clear();
        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "braveSearch",
                "config": { "env": { "apiKey": "BSA-mock-valid-key-001" } }
            }),
        )
        .await
        .unwrap()
        .expect("saving valid brave mock key must succeed");

        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "bochaSearch",
                "config": { "env": { "apiKey": "sk-bocha-mock-valid-002" } }
            }),
        )
        .await
        .unwrap()
        .expect("saving valid bocha mock key must succeed");

        // Saving keys immediately emits refresh events and exposes search tools WITHOUT restart
        {
            let evs = events.lock().unwrap();
            assert!(
                evs.iter().any(|(n, _)| n == "mcp.config.changed"),
                "saving keys must emit mcp.config.changed"
            );
            assert!(
                evs.iter().any(|(n, p)| {
                    n == "mcp.server.status.changed"
                        && p["serverName"] == "braveSearch"
                        && p["modelCallable"] == true
                        && p["missingRequiredConfig"] == false
                }),
                "saving brave key must emit callable status refresh: {evs:?}"
            );
            assert!(
                evs.iter().any(|(n, p)| {
                    n == "mcp.server.status.changed"
                        && p["serverName"] == "bochaSearch"
                        && p["modelCallable"] == true
                        && p["missingRequiredConfig"] == false
                }),
                "saving bocha key must emit callable status refresh: {evs:?}"
            );
        }

        let names_valid_sync = sync_tool_names(&mcp);
        assert!(names_valid_sync.contains(&"brave_web_search".to_string()));
        assert!(names_valid_sync.contains(&"brave_local_search".to_string()));
        assert!(names_valid_sync.contains(&"bocha_web_search".to_string()));
        // Still-unconfigured servers stay hidden!
        assert!(!names_valid_sync.contains(&"context_web_search".to_string()));
        assert!(!names_valid_sync.contains(&"deep_research".to_string()));

        let route_tools_valid = mcp
            .handle_route("mcp.listToolDefinitions", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let route_names_valid: Vec<&str> = route_tools_valid["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        assert!(route_names_valid.contains(&"brave_web_search"));
        assert!(route_names_valid.contains(&"brave_local_search"));
        assert!(route_names_valid.contains(&"bocha_web_search"));

        let brave_diag_valid = mcp.get_redacted_diagnostics("braveSearch").await.unwrap();
        assert_eq!(brave_diag_valid["running"], true);
        assert_eq!(brave_diag_valid["missingRequiredConfig"], false);
        assert_eq!(brave_diag_valid["modelCallable"], true);
        assert_eq!(brave_diag_valid["credentialStatus"], "configured");
        assert_eq!(brave_diag_valid["cachedToolCount"], 2);
        let brave_contract_diag_valid = mcp
            .handle_route(
                "mcp.getServerDiagnostics",
                &json!({ "serverId": brave_server_id }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            brave_contract_diag_valid["diagnostics"]["connectionState"],
            "running"
        );
        assert_eq!(
            brave_contract_diag_valid["diagnostics"]["missingRequiredConfig"],
            false
        );
        assert_eq!(
            brave_contract_diag_valid["diagnostics"]["modelCallable"],
            true
        );
        assert!(
            brave_contract_diag_valid["diagnostics"]
                .get("lastError")
                .is_none()
        );

        // End-to-end tool calls through chat tool router against local mock HTTP server succeed!
        let brave_res = mcp
            .call_tool_for_chat(
                None,
                "brave_web_search",
                &json!({ "query": "t12-verify", "count": 1 }),
            )
            .await
            .expect("valid brave_web_search must succeed against mock HTTP");
        assert_eq!(brave_res["isError"], false);
        assert!(
            brave_res["structuredContent"]["results"][0]["resource"]["text"]
                .as_str()
                .unwrap()
                .contains("Brave mock result for t12-verify")
        );

        let bocha_res = mcp
            .call_tool_for_chat(
                None,
                "bocha_web_search",
                &json!({ "query": "t12-verify", "count": 3 }),
            )
            .await
            .expect("valid bocha_web_search must succeed against mock HTTP");
        assert_eq!(bocha_res["isError"], false);
        assert_eq!(
            bocha_res["structuredContent"]["data"]["webPages"]["value"][0]["name"],
            "Bocha mock result for t12-verify"
        );

        assert_eq!(
            *brave_hits.lock().unwrap(),
            vec!["BSA-mock-valid-key-001".to_string()]
        );
        assert_eq!(
            *bocha_hits.lock().unwrap(),
            vec!["Bearer sk-bocha-mock-valid-002".to_string()]
        );

        // Toggling server off hides tools immediately; toggling back on restores them immediately
        mcp.handle_route(
            "mcp.setServerEnabled",
            &json!({ "serverName": "bochaSearch", "enabled": false }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!sync_tool_names(&mcp).contains(&"bocha_web_search".to_string()));
        mcp.handle_route(
            "mcp.setServerEnabled",
            &json!({ "serverName": "bochaSearch", "enabled": true }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(sync_tool_names(&mcp).contains(&"bocha_web_search".to_string()));

        // === STATE 4: Cleared API keys ===
        events.lock().unwrap().clear();
        for server_name in ["braveSearch", "bochaSearch"] {
            mcp.handle_route(
                "mcp.updateServer",
                &json!({ "serverName": server_name, "config": { "env": { "apiKey": "" } } }),
            )
            .await
            .unwrap()
            .expect("clearing key must succeed");
        }

        // Clearing keys immediately hides tools from model catalog AND emits refresh events
        {
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|(n, _)| n == "mcp.config.changed"));
            assert!(evs.iter().any(|(n, p)| {
                n == "mcp.server.status.changed"
                    && p["serverName"] == "braveSearch"
                    && p["modelCallable"] == false
                    && p["missingRequiredConfig"] == true
            }));
            assert!(evs.iter().any(|(n, p)| {
                n == "mcp.server.status.changed"
                    && p["serverName"] == "bochaSearch"
                    && p["modelCallable"] == false
                    && p["missingRequiredConfig"] == true
            }));
        }

        let names_cleared_sync = sync_tool_names(&mcp);
        assert!(names_cleared_sync.contains(&"search_conversations".to_string()));
        for hidden in ["brave_web_search", "brave_local_search", "bocha_web_search"] {
            assert!(
                !names_cleared_sync.contains(&hidden.to_string()),
                "cleared key must immediately remove `{hidden}` from model catalog: {names_cleared_sync:?}"
            );
        }
        let route_tools_cleared = mcp
            .handle_route("mcp.listToolDefinitions", &json!({}))
            .await
            .unwrap()
            .unwrap();
        let route_names_cleared: Vec<&str> = route_tools_cleared["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
            .collect();
        for hidden in ["brave_web_search", "brave_local_search", "bocha_web_search"] {
            assert!(!route_names_cleared.contains(&hidden));
        }

        // Direct calls after clearing immediately fail again and send 0 new HTTP requests
        let prev_brave_count = brave_hits.lock().unwrap().len();
        let prev_bocha_count = bocha_hits.lock().unwrap().len();
        for (server, tool) in [
            ("braveSearch", "brave_web_search"),
            ("bochaSearch", "bocha_web_search"),
        ] {
            let err = mcp
                .call_tool(server, tool, json!({ "query": "after-clear" }))
                .await
                .expect_err("call after clearing key must fail");
            assert!(err.contains("API key is not configured"));
        }
        assert_eq!(brave_hits.lock().unwrap().len(), prev_brave_count);
        assert_eq!(bocha_hits.lock().unwrap().len(), prev_bocha_count);

        server_task.abort();
    }

    #[tokio::test]
    async fn t22_brave_search_error_payloads_http_errors_and_valid_empty_results() {
        use axum::{
            Router,
            http::{StatusCode, Uri},
            response::IntoResponse,
            routing::get,
        };

        let secret_key = "BSA-t22-secret-key-999";
        let secret_for_srv = secret_key.to_string();
        let app = Router::new().route(
            "/res/v1/web/search",
            get(move |uri: Uri| {
                let secret_for_srv = secret_for_srv.clone();
                async move {
                    let params: HashMap<String, String> =
                        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                            .into_owned()
                            .collect();
                    let q = params.get("q").map(String::as_str).unwrap_or("");
                    let filter = params.get("result_filter").map(String::as_str).unwrap_or("");
                    if filter == "locations" {
                        return match q {
                            "local-err" => (
                                StatusCode::OK,
                                axum::Json(json!({ "error": "QA local error" })),
                            )
                                .into_response(),
                            "local-bare" => {
                                (StatusCode::OK, axum::Json(json!({}))).into_response()
                            }
                            "local-401" => (
                                StatusCode::UNAUTHORIZED,
                                axum::Json(json!({
                                    "type": "ErrorResponse",
                                    "error": { "detail": format!("Bad key {secret_for_srv}") }
                                })),
                            )
                                .into_response(),
                            _ => (
                                StatusCode::OK,
                                axum::Json(json!({ "type": "search", "locations": { "results": [] } })),
                            )
                                .into_response(),
                        };
                    }
                    match q {
                        "valid-one" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "type": "search",
                                "web": {
                                    "results": [{
                                        "title": "QA Brave Hit",
                                        "description": "Verified search result",
                                        "url": "https://example.com/qa-brave"
                                    }]
                                }
                            })),
                        )
                            .into_response(),
                        "empty-with-web" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "type": "search",
                                "web": { "results": [] }
                            })),
                        )
                            .into_response(),
                        "empty-no-web" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "type": "search",
                                "query": { "original": "empty-no-web" }
                            })),
                        )
                            .into_response(),
                        "err-str" => (
                            StatusCode::OK,
                            axum::Json(json!({ "error": "QA error" })),
                        )
                            .into_response(),
                        "err-response" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "type": "ErrorResponse",
                                "error": { "detail": "Invalid token" }
                            })),
                        )
                            .into_response(),
                        "err-status" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "status": "error",
                                "message": "Upstream overloaded"
                            })),
                        )
                            .into_response(),
                        "http-401" => (
                            StatusCode::UNAUTHORIZED,
                            axum::Json(json!({
                                "type": "ErrorResponse",
                                "error": { "detail": format!("Subscription token {secret_for_srv} rejected") }
                            })),
                        )
                            .into_response(),
                        "http-429" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            axum::Json(json!({
                                "type": "ErrorResponse",
                                "error": { "detail": "Rate limit exceeded" }
                            })),
                        )
                            .into_response(),
                        "http-500" => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "X".repeat(2000),
                        )
                            .into_response(),
                        "invalid-json" => {
                            (StatusCode::OK, "<html>502 Bad Gateway</html>").into_response()
                        }
                        "bare-empty-obj" => {
                            (StatusCode::OK, axum::Json(json!({}))).into_response()
                        }
                        "json-array" => {
                            (StatusCode::OK, axum::Json(json!([]))).into_response()
                        }
                        "bad-web-results" => (
                            StatusCode::OK,
                            axum::Json(json!({ "web": { "results": "not-an-array" } })),
                        )
                            .into_response(),
                        _ => (StatusCode::NOT_FOUND, "missing").into_response(),
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        mcp.set_search_base_override("braveSearch", &base_url);
        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "braveSearch", "config": { "env": { "apiKey": secret_key } } }),
        )
        .await
        .unwrap()
        .unwrap();
        mcp.start_server("braveSearch").await.unwrap();

        // End-to-end chat tool path: (a) valid 1 item, (b) valid empty, (c) HTTP 200 {"error":"QA error"}
        let ok_one = mcp
            .call_tool_for_chat(None, "brave_web_search", &json!({ "query": "valid-one" }))
            .await
            .expect("valid web.results with 1 item must succeed");
        assert_eq!(ok_one["isError"], false);
        assert_eq!(
            ok_one["structuredContent"]["results"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(
            ok_one["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Found 1 results")
        );

        let ok_empty = mcp
            .call_tool_for_chat(
                None,
                "brave_web_search",
                &json!({ "query": "empty-with-web" }),
            )
            .await
            .expect("valid empty web.results must succeed");
        assert_eq!(ok_empty["isError"], false);
        assert_eq!(
            ok_empty["structuredContent"]["results"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert!(
            ok_empty["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Found 0 results")
        );

        let err_qa = mcp
            .call_tool_for_chat(None, "brave_web_search", &json!({ "query": "err-str" }))
            .await
            .expect_err("HTTP 200 {\"error\":\"QA error\"} must fail");
        assert!(err_qa.contains("QA error"), "got: {err_qa}");
        assert!(err_qa.contains("upstream_error"), "got: {err_qa}");
        assert!(!err_qa.contains("Found 0 results"));

        // Full classification & format matrix with fast test limiter
        let fast = BraveRateLimiter::with_limits(Duration::from_millis(1), 100);

        let empty_envelope = mcp
            .brave_web_search_with_base(&base_url, secret_key, "empty-no-web", 5, 0, &fast)
            .await
            .expect("valid Brave search envelope without web key must succeed with 0 results");
        assert!(empty_envelope.is_empty());

        let err_resp = mcp
            .brave_web_search_with_base(&base_url, secret_key, "err-response", 5, 0, &fast)
            .await
            .expect_err("ErrorResponse payload must fail");
        assert!(err_resp.contains("auth"), "got: {err_resp}");
        assert!(err_resp.contains("Invalid token"), "got: {err_resp}");

        let err_status = mcp
            .brave_web_search_with_base(&base_url, secret_key, "err-status", 5, 0, &fast)
            .await
            .expect_err("status=error payload must fail");
        assert!(
            err_status.contains("Upstream overloaded"),
            "got: {err_status}"
        );

        let err_401 = mcp
            .brave_web_search_with_base(&base_url, secret_key, "http-401", 5, 0, &fast)
            .await
            .expect_err("HTTP 401 must fail");
        assert!(err_401.contains("auth"), "got: {err_401}");
        assert!(err_401.contains("HTTP 401"), "got: {err_401}");
        assert!(!err_401.contains(secret_key), "API key leaked: {err_401}");

        let err_429 = mcp
            .brave_web_search_with_base(&base_url, secret_key, "http-429", 5, 0, &fast)
            .await
            .expect_err("HTTP 429 must fail");
        assert!(err_429.contains("rate_limit"), "got: {err_429}");
        assert!(err_429.contains("HTTP 429"), "got: {err_429}");

        let err_500 = mcp
            .brave_web_search_with_base(&base_url, secret_key, "http-500", 5, 0, &fast)
            .await
            .expect_err("HTTP 500 must fail");
        assert!(err_500.contains("upstream_error"), "got: {err_500}");
        assert!(err_500.contains("HTTP 500"), "got: {err_500}");
        assert!(
            err_500.len() < 400,
            "error must be length-bounded, len={}",
            err_500.len()
        );

        let err_invalid_json = mcp
            .brave_web_search_with_base(&base_url, secret_key, "invalid-json", 5, 0, &fast)
            .await
            .expect_err("invalid JSON must fail");
        assert!(
            err_invalid_json.contains("invalid_json"),
            "got: {err_invalid_json}"
        );

        for malformed_q in ["bare-empty-obj", "json-array", "bad-web-results"] {
            let err = mcp
                .brave_web_search_with_base(&base_url, secret_key, malformed_q, 5, 0, &fast)
                .await
                .expect_err(&format!("malformed `{malformed_q}` must fail"));
            assert!(err.contains("invalid_response"), "{malformed_q} -> {err}");
        }

        // Local search must also reject explicit errors and malformed payloads instead of falling back
        let local_err = mcp
            .brave_local_search_with_base(&base_url, secret_key, "local-err", 5, &fast)
            .await
            .expect_err("local search HTTP 200 error payload must fail");
        assert!(local_err.contains("QA local error"), "got: {local_err}");

        let local_bare = mcp
            .brave_local_search_with_base(&base_url, secret_key, "local-bare", 5, &fast)
            .await
            .expect_err("local search bare {} must fail");
        assert!(local_bare.contains("invalid_response"), "got: {local_bare}");

        let local_401 = mcp
            .brave_local_search_with_base(&base_url, secret_key, "local-401", 5, &fast)
            .await
            .expect_err("local search HTTP 401 must fail");
        assert!(local_401.contains("auth"), "got: {local_401}");
        assert!(local_401.contains("HTTP 401"), "got: {local_401}");
        assert!(
            !local_401.contains(secret_key),
            "API key leaked: {local_401}"
        );

        server_task.abort();
    }

    #[tokio::test]
    async fn t23_bocha_search_business_codes_structure_validation_and_key_catalog_toggle() {
        use axum::{Router, http::StatusCode, response::IntoResponse, routing::post};

        let secret_key = "sk-bocha-t23-secret-888";
        let secret_for_srv = secret_key.to_string();
        let app = Router::new().route(
            "/v1/web-search",
            post(move |axum::Json(req): axum::Json<Value>| {
                let secret_for_srv = secret_for_srv.clone();
                async move {
                    let q = req.get("query").and_then(Value::as_str).unwrap_or("");
                    match q {
                        "valid-one" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 200,
                                "msg": null,
                                "data": {
                                    "webPages": {
                                        "value": [{
                                            "name": "QA Bocha Hit",
                                            "url": "https://example.com/qa-bocha",
                                            "snippet": "Verified Bocha snippet"
                                        }]
                                    }
                                }
                            })),
                        )
                            .into_response(),
                        "valid-empty" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 200,
                                "data": { "webPages": { "value": [] } }
                            })),
                        )
                            .into_response(),
                        "biz-403" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 403,
                                "msg": "QA key rejected",
                                "data": null
                            })),
                        )
                            .into_response(),
                        "biz-429" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 429,
                                "msg": format!("Too many requests for {secret_for_srv}"),
                                "data": null
                            })),
                        )
                            .into_response(),
                        "biz-402" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 402,
                                "msg": "Insufficient balance",
                                "data": null
                            })),
                        )
                            .into_response(),
                        "biz-500" => (
                            StatusCode::OK,
                            axum::Json(json!({
                                "code": 500,
                                "msg": "E".repeat(1200),
                                "data": null
                            })),
                        )
                            .into_response(),
                        "top-error" => (
                            StatusCode::OK,
                            axum::Json(json!({ "error": "proxy failure" })),
                        )
                            .into_response(),
                        "bare-empty-obj" => (StatusCode::OK, axum::Json(json!({}))).into_response(),
                        "data-null" => (
                            StatusCode::OK,
                            axum::Json(json!({ "code": 200, "data": null })),
                        )
                            .into_response(),
                        "data-empty-obj" => (
                            StatusCode::OK,
                            axum::Json(json!({ "code": 200, "data": {} })),
                        )
                            .into_response(),
                        "non-json" => (StatusCode::OK, "not json at all").into_response(),
                        "http-429" => (
                            StatusCode::TOO_MANY_REQUESTS,
                            axum::Json(json!({ "msg": "Rate limit reached" })),
                        )
                            .into_response(),
                        "http-401" => (
                            StatusCode::UNAUTHORIZED,
                            axum::Json(json!({
                                "msg": format!("Rejected bearer {secret_for_srv}")
                            })),
                        )
                            .into_response(),
                        _ => (StatusCode::BAD_REQUEST, "unknown query").into_response(),
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());
        mcp.set_search_base_override("bochaSearch", &base_url);
        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "bochaSearch", "config": { "env": { "apiKey": secret_key } } }),
        )
        .await
        .unwrap()
        .unwrap();
        mcp.start_server("bochaSearch").await.unwrap();

        // (a) Valid response with 1 item
        let ok_one = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "valid-one" }))
            .await
            .expect("valid Bocha response must succeed");
        assert_eq!(ok_one["isError"], false);
        assert_eq!(
            ok_one["structuredContent"]["data"]["webPages"]["value"][0]["name"],
            "QA Bocha Hit"
        );

        // (b) Valid empty list succeeds cleanly
        let ok_empty = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "valid-empty" }))
            .await
            .expect("valid empty Bocha response must succeed");
        assert_eq!(ok_empty["isError"], false);
        assert_eq!(
            ok_empty["structuredContent"]["data"]["webPages"]["value"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        // (c) HTTP 200 business error code 403 -> auth failure
        let err_403 = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "biz-403" }))
            .await
            .expect_err("HTTP 200 code=403 must fail");
        assert!(err_403.contains("auth"), "got: {err_403}");
        assert!(err_403.contains("403"), "got: {err_403}");
        assert!(err_403.contains("QA key rejected"), "got: {err_403}");
        assert!(err_403.contains("env.apiKey"), "got: {err_403}");

        // Business code 429 (redacts key), 402 (quota), 500 (bounded), top-level error
        let err_biz_429 = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "biz-429" }))
            .await
            .expect_err("HTTP 200 code=429 must fail");
        assert!(err_biz_429.contains("rate_limit"), "got: {err_biz_429}");
        assert!(err_biz_429.contains("429"), "got: {err_biz_429}");
        assert!(
            !err_biz_429.contains(secret_key),
            "API key leaked: {err_biz_429}"
        );

        let err_biz_402 = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "biz-402" }))
            .await
            .expect_err("HTTP 200 code=402 must fail");
        assert!(err_biz_402.contains("quota"), "got: {err_biz_402}");
        assert!(err_biz_402.contains("402"), "got: {err_biz_402}");

        let err_biz_500 = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "biz-500" }))
            .await
            .expect_err("HTTP 200 code=500 must fail");
        assert!(err_biz_500.contains("upstream_error"), "got: {err_biz_500}");
        assert!(err_biz_500.contains("500"), "got: {err_biz_500}");
        assert!(
            err_biz_500.len() < 400,
            "error must be length-bounded, len={}",
            err_biz_500.len()
        );

        let err_top = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "top-error" }))
            .await
            .expect_err("top-level error must fail");
        assert!(err_top.contains("proxy failure"), "got: {err_top}");

        // (d) Malformed HTTP 200 payloads: {}, data=null, data={}
        for bad_q in ["bare-empty-obj", "data-null", "data-empty-obj"] {
            let err = mcp
                .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": bad_q }))
                .await
                .expect_err(&format!("malformed `{bad_q}` must fail"));
            assert!(err.contains("invalid_response"), "{bad_q} -> {err}");
        }

        // (e) Non-JSON & HTTP 429 & HTTP 401
        let err_non_json = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "non-json" }))
            .await
            .expect_err("non-JSON must fail");
        assert!(err_non_json.contains("invalid_json"), "got: {err_non_json}");

        let err_http_429 = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "http-429" }))
            .await
            .expect_err("HTTP 429 must fail");
        assert!(err_http_429.contains("rate_limit"), "got: {err_http_429}");
        assert!(err_http_429.contains("HTTP 429"), "got: {err_http_429}");

        let err_http_401 = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "http-401" }))
            .await
            .expect_err("HTTP 401 must fail");
        assert!(err_http_401.contains("auth"), "got: {err_http_401}");
        assert!(err_http_401.contains("HTTP 401"), "got: {err_http_401}");
        assert!(
            !err_http_401.contains(secret_key),
            "API key leaked: {err_http_401}"
        );

        // (f) Saving and clearing key properly toggles model tool catalog
        let has_bocha_tool = |svc: &McpService| {
            svc.list_active_tool_definitions_for_chat_sync()
                .iter()
                .any(|t| t.name == "bocha_web_search")
        };
        assert!(
            has_bocha_tool(&mcp),
            "configured bocha_web_search must be in model catalog"
        );

        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "bochaSearch", "config": { "env": { "apiKey": "" } } }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            !has_bocha_tool(&mcp),
            "clearing key must remove bocha_web_search from catalog"
        );

        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "bochaSearch", "config": { "env": { "apiKey": secret_key } } }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            has_bocha_tool(&mcp),
            "re-saving key must restore bocha_web_search in catalog"
        );

        let ok_restored = mcp
            .call_tool_for_chat(None, "bocha_web_search", &json!({ "query": "valid-one" }))
            .await
            .expect("restored bocha_web_search must succeed");
        assert_eq!(ok_restored["isError"], false);

        server_task.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scoped_mcp_catalog_isolates_sessions_agents_children_and_broadcasts_versions() {
        let tmp = tempfile::tempdir().unwrap();
        let (storage, handle, mcp) = build_test_mcp(tmp.path());

        let mut changes = mcp.subscribe_catalog_changes();
        let initial_ver = mcp.catalog_version();

        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"'"$1"'","version":"1"}}}' ;;
    *'"method":"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"shared_tool","description":"from-'"$1"'","inputSchema":{"type":"object"}},{"name":"'"$1"'_only","description":"only-'"$1"'","inputSchema":{"type":"object"}}]}}' ;;
    *'"method":"tools/call"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"ran-on-'"$1"'"}]}}' ;;
  esac
done"#;

        for srv in ["srv_a", "srv_b"] {
            mcp.save_server_config(
                srv,
                json!({
                    "type": "stdio",
                    "command": "/bin/sh",
                    "args": ["-c", script, "mcp-scope-test", srv],
                    "enabled": true
                }),
            )
            .unwrap();
            mcp.start_server(srv).await.unwrap();
        }

        // Starting servers bumped monotonic catalog_version and emitted broadcast events
        let after_start_ver = mcp.catalog_version();
        assert!(after_start_ver > initial_ver);
        let mut received_versions = Vec::new();
        while let Ok(v) = changes.try_recv() {
            received_versions.push(v);
        }
        assert!(received_versions.contains(&after_start_ver));

        // Seed two agents with distinct enabledMcpServerIds in SQLite
        with_main_db(&storage, &handle, |conn| {
            let now = now_ms();
            conn.execute(
                "INSERT INTO agents (id, agent_type, source, name, config_json, created_at, updated_at)
                 VALUES (?1, 'deepchat', 'user', ?1, ?2, ?3, ?3)",
                params!["agent-a", json!({ "enabledMcpServerIds": ["srv_a"] }).to_string(), now],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO agents (id, agent_type, source, name, config_json, created_at, updated_at)
                 VALUES (?1, 'deepchat', 'user', ?1, ?2, ?3, ?3)",
                params!["agent-b", json!({ "enabledMcpServerIds": ["srv_b"] }).to_string(), now],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

        // Register a plugin server to verify child subagent fail-closed isolation
        mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
            plugin_id: "com.deepchat.plugins.feishu".into(),
            server_id: "feishu-tools".into(),
            tool_prefix: None,
            config: json!({ "type": "stdio", "command": "/bin/true", "source": "plugin" }),
            catalog_tools: vec![json!({
                "name": "feishu_send",
                "description": "Send message",
                "inputSchema": { "type": "object", "properties": {} }
            })],
            tool_policies: None,
            start_mode: "onDemand".into(),
        });

        // 1. Agent A sees ONLY srv_a (and enabled plugin server), NEVER srv_b!
        //    And `shared_tool` is unambiguous inside Agent A's scope!
        let scope_a = mcp.resolve_scope_for_session("sess-a", Some("agent-a"), false, None);
        let (ver_a, tools_a) = mcp.cached_tool_catalog_snapshot_for_scope(&scope_a);
        assert_eq!(ver_a, mcp.catalog_version());
        let names_a: HashSet<&str> = tools_a.iter().map(|t| t.exposed_name.as_str()).collect();
        assert!(names_a.contains("srv_a_only"));
        assert!(names_a.contains("shared_tool"));
        assert!(names_a.contains("feishu_send"));
        assert!(
            !names_a.contains("srv_b_only"),
            "srv_b leaked into agent-a: {names_a:?}"
        );

        // Scoped execution for Agent A routes `shared_tool` to srv_a and blocks explicit srv_b
        let res_a = mcp
            .call_tool_for_scope(&scope_a, None, "shared_tool", &json!({}))
            .await
            .unwrap();
        assert_eq!(res_a["content"][0]["text"], "ran-on-srv_a");
        let denied_b = mcp
            .call_tool_for_scope(&scope_a, Some("srv_b"), "srv_b_only", &json!({}))
            .await;
        assert!(
            denied_b
                .unwrap_err()
                .contains("not allowed in this session scope")
        );

        // 2. Agent B sees ONLY srv_b, NEVER srv_a!
        let scope_b = mcp.resolve_scope_for_session("sess-b", Some("agent-b"), false, None);
        let names_b: HashSet<String> = mcp
            .cached_tool_definitions_for_scope(&scope_b)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(names_b.contains("srv_b_only"));
        assert!(names_b.contains("shared_tool"));
        assert!(
            !names_b.contains("srv_a_only"),
            "srv_a leaked into agent-b: {names_b:?}"
        );

        // 3. Child/subagent with NO explicit allowed_servers fails closed (ZERO global or plugin leaks!)
        let child_none = mcp.resolve_scope_for_session("child-1", Some("agent-a"), true, None);
        assert!(
            mcp.cached_tool_definitions_for_scope(&child_none)
                .is_empty(),
            "child session without allowed_servers must see zero MCP tools"
        );
        assert!(
            mcp.call_tool_for_scope(&child_none, None, "srv_a_only", &json!({}))
                .await
                .is_err()
        );
        assert!(
            mcp.call_tool_for_scope(&child_none, Some("feishu-tools"), "feishu_send", &json!({}))
                .await
                .is_err()
        );

        // 4. Child/subagent with explicit allowed_servers + disabled_servers override
        let child_scoped = McpToolScope::for_child(
            "child-2",
            None,
            HashSet::from(["srv_a".to_string(), "srv_b".to_string()]),
        )
        .with_disabled_servers(["srv_b".to_string()]);
        let child_names: HashSet<String> = mcp
            .cached_tool_definitions_for_scope(&child_scoped)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(child_names.contains("srv_a_only"));
        assert!(!child_names.contains("srv_b_only"));
        assert!(!child_names.contains("feishu_send"));

        // 5. Stopping srv_b bumps catalog_version and notifies subscribers
        let before_stop = mcp.catalog_version();
        assert!(mcp.stop_server("srv_b").await);
        assert!(mcp.catalog_version() > before_stop);
        mcp.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cua_and_freefall_managed_calls_enforce_contract_validation_and_projections() {
        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"cua-mock","version":"1.0"}}}' ;;
    *'"method":"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"get_window_state","inputSchema":{"type":"object"}},{"name":"click","inputSchema":{"type":"object"}}]}}' ;;
    *'"name":"get_window_state"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"window ok"}],"structuredContent":{"snapshot_id":"s0123abcd","elements":[{"element_index":0,"element_token":"s0123abcd:0"}],"degraded":true,"degraded_reason":"ax_tree_empty: empty tree","escalation":{"recommended":"px"}},"isError":false}}' ;;
    *'"name":"click"'*)
      echo '{"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"clicked"}],"structuredContent":{"effect":"unverifiable","route":"synthetic_events","delivery":{"mode":"background","delivered_count":1}},"isError":false}}' ;;
  esac
done"#;

        mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
            plugin_id: crate::plugins::cua_adapter::CUA_PLUGIN_ID.into(),
            server_id: "cua-driver".into(),
            tool_prefix: Some("deepchat_mcp_cua_".into()),
            config: json!({
                "type": "stdio",
                "command": "/bin/sh",
                "args": ["-c", script],
                "ownerPluginId": crate::plugins::cua_adapter::CUA_PLUGIN_ID,
                "source": "plugin",
            }),
            catalog_tools: vec![
                json!({ "name": "get_window_state", "inputSchema": { "type": "object" } }),
                json!({ "name": "click", "inputSchema": { "type": "object" } }),
            ],
            tool_policies: Some(HashMap::from([
                ("get_window_state".into(), "allow".into()),
                ("click".into(), "ask".into()),
            ])),
            start_mode: "onDemand".into(),
        });

        // 1. Bare element_index fails fast BEFORE spawning helper stdio process!
        let err = mcp
            .call_tool_for_chat(
                None,
                "deepchat_mcp_cua_click",
                &json!({ "element_index": 0, "element_token": "   " }),
            )
            .await
            .unwrap_err();
        assert!(err.starts_with("snapshot_id_required:"));
        assert_eq!(mcp.active_stdio_process_count().await, 0);

        // 2. get_window_state projects snapshot handles and degraded_reason.code
        let win = mcp
            .call_tool_for_chat(None, "deepchat_mcp_cua_get_window_state", &json!({}))
            .await
            .unwrap();
        let proj = win["content"][1]["text"].as_str().unwrap();
        assert!(proj.contains("snapshot_id=\"s0123abcd\""));
        assert!(proj.contains("0=\"s0123abcd:0\""));
        assert!(proj.contains("degraded_reason.code=\"ax_tree_empty\""));
        assert!(proj.contains("escalation.recommended=\"px\""));

        // 3. Valid click with snapshot_id + blank element_token normalizes and projects action result
        let click = mcp
            .call_tool_for_chat(
                None,
                "deepchat_mcp_cua_click",
                &json!({ "element_index": 0, "element_token": "", "snapshot_id": "s0123abcd" }),
            )
            .await
            .unwrap();
        let click_proj = click["content"][1]["text"].as_str().unwrap();
        assert!(click_proj.contains("## CUA action result"));
        assert!(click_proj.contains("effect=\"unverifiable\""));
        assert!(click_proj.contains("route=\"synthetic_events\""));

        mcp.shutdown().await;
    }

    #[tokio::test]
    async fn mcp_lifecycle_auto_starts_on_add_reconciles_on_update_and_oauth_callback() {
        use axum::{
            Json, Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);
        let origin_prm = origin.clone();
        let origin_as = origin.clone();

        let mcp_json_handler = |tool_name: &'static str| {
            move |Json(req): Json<Value>| async move {
                let id = req.get("id").cloned().unwrap_or(json!(1));
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let result = match method {
                    "initialize" => json!({ "protocolVersion": "2025-03-26", "capabilities": {} }),
                    "tools/list" => json!({
                        "tools": [{
                            "name": tool_name,
                            "description": tool_name,
                            "inputSchema": { "type": "object" }
                        }]
                    }),
                    _ => json!({}),
                };
                Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }
        };

        let app = Router::new()
            .route("/mcp-v1", post(mcp_json_handler("tool_v1")))
            .route("/mcp-v2", post(mcp_json_handler("tool_v2")))
            .route(
                "/mcp-broken",
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/mcp-oauth",
                post(|headers: HeaderMap, Json(req): Json<Value>| async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        != Some("Bearer oauth-live-token")
                    {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "unauthorized" })),
                        );
                    }
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => {
                            json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                        }
                        "tools/list" => json!({
                            "tools": [{
                                "name": "oauth_tool",
                                "description": "Authorized tool",
                                "inputSchema": { "type": "object" }
                            }]
                        }),
                        _ => json!({}),
                    };
                    (
                        StatusCode::OK,
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                    )
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp-oauth",
                get(move || {
                    let origin = origin_prm.clone();
                    async move {
                        Json(json!({
                            "resource": format!("{origin}/mcp-oauth"),
                            "authorization_servers": [format!("{origin}/oauth")]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server/oauth",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        Json(json!({
                            "issuer": format!("{origin}/oauth"),
                            "authorization_endpoint": format!("{origin}/oauth/authorize"),
                            "token_endpoint": format!("{origin}/oauth/token"),
                            "registration_endpoint": format!("{origin}/oauth/register")
                        }))
                    }
                }),
            )
            .route(
                "/oauth/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "client_id": "lifecycle-client",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }),
            )
            .route(
                "/oauth/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "oauth-live-token",
                                "refresh_token": "oauth-refresh",
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        )
                    }
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let is_running = |name: &str| {
            let mcp = &mcp;
            let name = name.to_string();
            async move {
                mcp.handle_route("mcp.isServerRunning", &json!({ "serverName": name }))
                    .await
                    .unwrap()
                    .unwrap()["running"]
                    .as_bool()
                    .unwrap()
            }
        };
        let active_tool_names = |svc: &McpService| -> Vec<String> {
            svc.list_active_tool_definitions_for_chat_sync()
                .into_iter()
                .map(|t| t.name)
                .collect()
        };

        // 1. Adding an enabled server auto-starts it immediately
        let add_ok = mcp
            .handle_route(
                "mcp.addServer",
                &json!({
                    "serverName": "srv-auto",
                    "config": {
                        "type": "http",
                        "baseUrl": format!("{origin}/mcp-v1"),
                        "enabled": true
                    }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(add_ok["result"]["status"], "added");
        assert!(is_running("srv-auto").await);
        assert!(active_tool_names(&mcp).contains(&"tool_v1".to_string()));

        // 2. Adding an enabled server whose initial start fails still saves config without rollback
        let add_fail = mcp
            .handle_route(
                "mcp.addServer",
                &json!({
                    "serverName": "srv-broken",
                    "config": {
                        "type": "http",
                        "baseUrl": format!("{origin}/mcp-broken"),
                        "enabled": true
                    }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(add_fail["result"]["status"], "added");
        assert!(!is_running("srv-broken").await);
        assert!(
            mcp.list_server_configs()
                .unwrap()
                .contains_key("srv-broken")
        );

        // 3. Updating a broken enabled server's baseUrl starts it; updating a running server restarts it
        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "srv-broken",
                "config": { "baseUrl": format!("{origin}/mcp-v2") }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(is_running("srv-broken").await);
        assert!(active_tool_names(&mcp).contains(&"tool_v2".to_string()));

        // Toggling enabled=false stops it; toggling enabled=true starts it again
        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "srv-broken", "config": { "enabled": false } }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!is_running("srv-broken").await);

        mcp.handle_route(
            "mcp.updateServer",
            &json!({ "serverName": "srv-broken", "config": { "enabled": true } }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(is_running("srv-broken").await);

        // Updating running server via mcp.updatePublic restarts with new config and reports live running state
        let upd_pub = mcp
            .handle_route(
                "mcp.updatePublic",
                &json!({
                    "serverName": "srv-auto",
                    "updates": { "baseUrl": format!("{origin}/mcp-v2") }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(upd_pub["server"]["running"], true);
        assert!(!active_tool_names(&mcp).contains(&"tool_v1".to_string()));

        let upd_pub_broken = mcp
            .handle_route(
                "mcp.updatePublic",
                &json!({
                    "serverName": "srv-auto",
                    "updates": { "baseUrl": format!("{origin}/mcp-broken") }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(upd_pub_broken["server"]["running"], false);

        // When global MCP is disabled, updating an enabled running server stops it instead of restarting
        mcp.handle_route("mcp.setEnabled", &json!({ "enabled": false }))
            .await
            .unwrap()
            .unwrap();
        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "srv-broken",
                "config": { "baseUrl": format!("{origin}/mcp-v1") }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!is_running("srv-broken").await);
        mcp.handle_route("mcp.setEnabled", &json!({ "enabled": true }))
            .await
            .unwrap()
            .unwrap();

        // 4. Completing OAuth callback auto-starts an enabled server so its tools become available
        let add_oauth = mcp
            .handle_route(
                "mcp.addServer",
                &json!({
                    "serverName": "srv-oauth",
                    "config": {
                        "type": "http",
                        "baseUrl": format!("{origin}/mcp-oauth"),
                        "enabled": true
                    }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(add_oauth["result"]["status"], "added");
        assert!(!is_running("srv-oauth").await);

        let sid = mcp.list_server_configs().unwrap()["srv-oauth"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();
        let start_auth = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let auth_url = url::Url::parse(start_auth["status"]["authUrl"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        let state = q.get("state").cloned().unwrap();
        *expected_challenge.lock().unwrap() = q.get("code_challenge").cloned();

        let complete_res = mcp
            .handle_route(
                "mcp.completeServerAuthFromCallbackUrl",
                &json!({
                    "serverId": sid,
                    "callbackUrl": format!("http://127.0.0.1:1456/mcp/oauth/callback?code=ok&state={state}")
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(complete_res["status"]["authenticated"], true);
        assert!(is_running("srv-oauth").await);
        assert!(active_tool_names(&mcp).contains(&"oauth_tool".to_string()));

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn remote_probe_rejects_html_missing_sse_endpoint_and_tools_list_errors() {
        use axum::{
            Json, Router,
            http::{StatusCode, header::CONTENT_TYPE},
            response::IntoResponse,
            routing::post,
        };

        let app = Router::new()
            .route(
                "/webpage",
                post(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(|| async {
                    (
                        StatusCode::OK,
                        [(CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<!doctype html><html><body>Not an MCP server</body></html>",
                    )
                }),
            )
            .route(
                "/sse-no-endpoint",
                post(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(|| async {
                    (
                        StatusCode::OK,
                        [(CONTENT_TYPE, "text/event-stream")],
                        ": keepalive\n\n",
                    )
                }),
            )
            .route(
                "/html-init",
                post(|| async {
                    (
                        StatusCode::OK,
                        [(CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<html><body>Login page</body></html>",
                    )
                }),
            )
            .route(
                "/tools-405",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "initialize" {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
                            })),
                        )
                            .into_response()
                    } else {
                        StatusCode::METHOD_NOT_ALLOWED.into_response()
                    }
                }),
            )
            .route(
                "/tools-500",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    if method == "initialize" {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
                            })),
                        )
                            .into_response()
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR.into_response()
                    }
                }),
            )
            .route(
                "/optional-templates-unimplemented",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let payload = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "resources": {} }
                            }
                        }),
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "ok_tool",
                                    "description": "OK",
                                    "inputSchema": { "type": "object" }
                                }]
                            }
                        }),
                        "resources/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "resources": [] }
                        }),
                        "resources/templates/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "Method not found" }
                        }),
                        _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    };
                    (StatusCode::OK, Json(payload))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let get_diag = |name: &str| {
            let mcp = &mcp;
            let name = name.to_string();
            async move {
                let sid = mcp.list_server_configs().unwrap()[&name]["serverId"]
                    .as_str()
                    .unwrap()
                    .to_string();
                mcp.handle_route("mcp.getServerDiagnostics", &json!({ "serverId": sid }))
                    .await
                    .unwrap()
                    .unwrap()["diagnostics"]
                    .clone()
            }
        };

        // 1. 405 on POST + 200 text/html on GET must fail probe (not running)
        mcp.save_server_config(
            "bad-webpage",
            json!({ "type": "http", "baseUrl": format!("{origin}/webpage"), "enabled": true }),
        )
        .unwrap();
        let webpage_err = mcp.start_server("bad-webpage").await.unwrap_err();
        assert!(
            webpage_err.contains("non-SSE content-type"),
            "{webpage_err}"
        );
        assert!(!mcp.running.lock().await.contains_key("bad-webpage"));
        let webpage_diag = get_diag("bad-webpage").await;
        assert_eq!(webpage_diag["probe"]["outcome"], "failed");
        assert_eq!(webpage_diag["connectionState"], "error");

        // 2. 405 on POST + 200 text/event-stream without `endpoint` event must fail probe
        mcp.save_server_config(
            "bad-sse-empty",
            json!({ "type": "http", "baseUrl": format!("{origin}/sse-no-endpoint"), "enabled": true }),
        )
        .unwrap();
        let sse_err = mcp.start_server("bad-sse-empty").await.unwrap_err();
        assert!(sse_err.contains("endpoint"), "{sse_err}");
        assert!(!mcp.running.lock().await.contains_key("bad-sse-empty"));
        assert_eq!(
            get_diag("bad-sse-empty").await["probe"]["outcome"],
            "failed"
        );

        // 3. Streamable HTTP 200 HTML must fail initialize instead of swallowing Null
        mcp.save_server_config(
            "bad-html-init",
            json!({ "type": "http", "baseUrl": format!("{origin}/html-init"), "enabled": true }),
        )
        .unwrap();
        let html_init_err = mcp.start_server("bad-html-init").await.unwrap_err();
        assert!(
            html_init_err.contains("initialize failed"),
            "{html_init_err}"
        );
        assert!(!mcp.running.lock().await.contains_key("bad-html-init"));
        assert_eq!(
            get_diag("bad-html-init").await["probe"]["outcome"],
            "failed"
        );

        // 4. tools/list returning HTTP 405 or HTTP 500 must fail startup instead of running with 0 tools
        for (name, path, code) in [
            ("bad-tools-405", "/tools-405", "405"),
            ("bad-tools-500", "/tools-500", "500"),
        ] {
            mcp.save_server_config(
                name,
                json!({ "type": "http", "baseUrl": format!("{origin}{path}"), "enabled": true }),
            )
            .unwrap();
            let err = mcp.start_server(name).await.unwrap_err();
            assert!(err.contains(code), "{name}: {err}");
            assert!(!mcp.running.lock().await.contains_key(name));
        }

        // 5. Optional resources/templates/list returning JSON-RPC -32601 still allows startup
        mcp.save_server_config(
            "ok-optional-templates",
            json!({
                "type": "http",
                "baseUrl": format!("{origin}/optional-templates-unimplemented"),
                "enabled": true
            }),
        )
        .unwrap();
        let started = mcp.start_server("ok-optional-templates").await.unwrap();
        assert_eq!(started["started"], true);
        assert_eq!(started["toolCount"], 1);

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mcp_metadata_only_update_does_not_restart_running_server() {
        use axum::{Json, Router, routing::post};
        use std::sync::atomic::AtomicUsize;

        let init_calls = Arc::new(AtomicUsize::new(0));
        let init_calls_srv = Arc::clone(&init_calls);

        let app = Router::new().route(
            "/mcp",
            post(move |Json(req): Json<Value>| {
                let init_calls = Arc::clone(&init_calls_srv);
                async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => {
                            init_calls.fetch_add(1, Ordering::SeqCst);
                            json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                        }
                        "tools/list" => json!({
                            "tools": [{
                                "name": "stable_tool",
                                "description": "Stable",
                                "inputSchema": { "type": "object" }
                            }]
                        }),
                        _ => json!({}),
                    };
                    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        mcp.handle_route(
            "mcp.addServer",
            &json!({
                "serverName": "meta-srv",
                "config": {
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp"),
                    "descriptions": "Initial",
                    "icons": "🔌",
                    "enabled": true
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);
        assert!(mcp.running.lock().await.contains_key("meta-srv"));

        // Metadata-only update via mcp.updateServer must NOT restart or stop the running server
        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "meta-srv",
                "config": {
                    "descriptions": "Updated description",
                    "icons": "✨",
                    "autoApprove": ["stable_tool"]
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);
        assert!(mcp.running.lock().await.contains_key("meta-srv"));

        // Metadata-only update via mcp.updatePublic must also leave the running server untouched
        let pub_res = mcp
            .handle_route(
                "mcp.updatePublic",
                &json!({
                    "serverName": "meta-srv",
                    "updates": {
                        "description": "Public updated description",
                        "icon": "🚀"
                    }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pub_res["server"]["running"], true);
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mcp_overlapping_update_does_not_let_stale_startup_overwrite_newer_connection() {
        use axum::{Json, Router, routing::post};
        use tokio::sync::Notify;

        let a_entered = Arc::new(Notify::new());
        let release_a = Arc::new(Notify::new());
        let a_entered_srv = Arc::clone(&a_entered);
        let release_a_srv = Arc::clone(&release_a);

        let app = Router::new()
            .route(
                "/mcp-a",
                post(move |Json(req): Json<Value>| {
                    let a_entered = Arc::clone(&a_entered_srv);
                    let release_a = Arc::clone(&release_a_srv);
                    async move {
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "initialize" => {
                                a_entered.notify_one();
                                release_a.notified().await;
                                json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                            }
                            "tools/list" => json!({
                                "tools": [{
                                    "name": "tool_from_a",
                                    "description": "Stale endpoint A",
                                    "inputSchema": { "type": "object" }
                                }]
                            }),
                            _ => json!({}),
                        };
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                }),
            )
            .route(
                "/mcp-b",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => {
                            json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                        }
                        "tools/list" => json!({
                            "tools": [{
                                "name": "tool_from_b",
                                "description": "Latest endpoint B",
                                "inputSchema": { "type": "object" }
                            }]
                        }),
                        _ => json!({}),
                    };
                    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let url_a = format!("{origin}/mcp-a");
        let url_b = format!("{origin}/mcp-b");

        let add_a_payload = json!({
            "serverName": "race-srv",
            "config": {
                "type": "http",
                "baseUrl": url_a,
                "enabled": true
            }
        });
        let start_a = mcp.handle_route("mcp.addServer", &add_a_payload);
        let update_to_b = async {
            a_entered.notified().await;
            let upd = mcp
                .handle_route(
                    "mcp.updateServer",
                    &json!({
                        "serverName": "race-srv",
                        "config": { "baseUrl": url_b }
                    }),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(upd["updated"], true);
            assert_eq!(
                mcp.running
                    .lock()
                    .await
                    .get("race-srv")
                    .and_then(|s| s.base_url.as_deref()),
                Some(url_b.as_str())
            );
            release_a.notify_one();
        };

        let (add_res, ()) = tokio::join!(start_a, update_to_b);
        assert_eq!(add_res.unwrap().unwrap()["result"]["status"], "added");

        // Stale A finished after B published, so B must remain the active running connection
        assert_eq!(
            mcp.running
                .lock()
                .await
                .get("race-srv")
                .and_then(|s| s.base_url.as_deref()),
            Some(url_b.as_str())
        );
        let tool_names: Vec<String> = mcp
            .list_active_tool_definitions_for_chat_sync()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert!(tool_names.contains(&"tool_from_b".to_string()));
        assert!(!tool_names.contains(&"tool_from_a".to_string()));

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mcp_disable_during_oauth_or_auto_start_keeps_server_stopped() {
        use axum::{
            Json, Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };
        use tokio::sync::Notify;

        let token_entered = Arc::new(Notify::new());
        let release_token = Arc::new(Notify::new());
        let token_entered_srv = Arc::clone(&token_entered);
        let release_token_srv = Arc::clone(&release_token);

        let init_entered = Arc::new(Notify::new());
        let release_init = Arc::new(Notify::new());
        let hold_first_init = Arc::new(AtomicBool::new(true));
        let init_entered_srv = Arc::clone(&init_entered);
        let release_init_srv = Arc::clone(&release_init);
        let hold_first_init_srv = Arc::clone(&hold_first_init);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let origin_prm = origin.clone();
        let origin_as = origin.clone();

        let app = Router::new()
            .route(
                "/mcp-oauth",
                post(|headers: HeaderMap, Json(req): Json<Value>| async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        != Some("Bearer exchanged-token")
                    {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "unauthorized" })),
                        );
                    }
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => {
                            json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                        }
                        "tools/list" => json!({ "tools": [] }),
                        _ => json!({}),
                    };
                    (
                        StatusCode::OK,
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                    )
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp-oauth",
                get(move || {
                    let origin = origin_prm.clone();
                    async move {
                        Json(json!({
                            "resource": format!("{origin}/mcp-oauth"),
                            "authorization_servers": [format!("{origin}/oauth")]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server/oauth",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        Json(json!({
                            "issuer": format!("{origin}/oauth"),
                            "authorization_endpoint": format!("{origin}/oauth/authorize"),
                            "token_endpoint": format!("{origin}/oauth/token"),
                            "registration_endpoint": format!("{origin}/oauth/register")
                        }))
                    }
                }),
            )
            .route(
                "/oauth/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "client_id": "race-oauth-client",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }),
            )
            .route(
                "/oauth/token",
                post(move || {
                    let token_entered = Arc::clone(&token_entered_srv);
                    let release_token = Arc::clone(&release_token_srv);
                    async move {
                        token_entered.notify_one();
                        release_token.notified().await;
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "exchanged-token",
                                "refresh_token": "exchanged-refresh",
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        )
                    }
                }),
            )
            .route(
                "/mcp-slow-init",
                post(move |Json(req): Json<Value>| {
                    let init_entered = Arc::clone(&init_entered_srv);
                    let release_init = Arc::clone(&release_init_srv);
                    let hold_first = Arc::clone(&hold_first_init_srv);
                    async move {
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "initialize" => {
                                if hold_first.swap(false, Ordering::SeqCst) {
                                    init_entered.notify_one();
                                    release_init.notified().await;
                                }
                                json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                            }
                            "tools/list" => json!({ "tools": [] }),
                            _ => json!({}),
                        };
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        // 1. Disabling server while OAuth token exchange is in flight retains token and does not start
        mcp.handle_route(
            "mcp.addServer",
            &json!({
                "serverName": "oauth-race",
                "config": {
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp-oauth"),
                    "enabled": true
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let sid = mcp.list_server_configs().unwrap()["oauth-race"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();
        let start_auth = mcp
            .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
            .await
            .unwrap()
            .unwrap();
        let auth_url = url::Url::parse(start_auth["status"]["authUrl"].as_str().unwrap()).unwrap();
        let state = auth_url
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .unwrap();

        let complete_auth_payload = json!({
            "serverId": sid,
            "callbackUrl": format!("http://127.0.0.1:1456/mcp/oauth/callback?code=ok&state={state}")
        });
        let complete_auth = mcp.handle_route(
            "mcp.completeServerAuthFromCallbackUrl",
            &complete_auth_payload,
        );
        let disable_during_oauth = async {
            token_entered.notified().await;
            mcp.handle_route(
                "mcp.updateServer",
                &json!({ "serverName": "oauth-race", "config": { "enabled": false } }),
            )
            .await
            .unwrap()
            .unwrap();
            release_token.notify_one();
        };
        let (auth_res, ()) = tokio::join!(complete_auth, disable_during_oauth);
        assert_eq!(auth_res.unwrap().unwrap()["status"]["authenticated"], true);
        assert_eq!(
            mcp.load_server_token(&sid).as_deref(),
            Some("exchanged-token")
        );
        assert_eq!(
            mcp.list_server_configs().unwrap()["oauth-race"]["enabled"],
            false
        );
        assert!(!mcp.running.lock().await.contains_key("oauth-race"));

        // 2. Disabling server while auto-start initialization is in flight keeps it stopped
        let add_slow_payload = json!({
            "serverName": "init-race",
            "config": {
                "type": "http",
                "baseUrl": format!("{origin}/mcp-slow-init"),
                "enabled": true
            }
        });
        let add_slow = mcp.handle_route("mcp.addServer", &add_slow_payload);
        let disable_during_init = async {
            init_entered.notified().await;
            mcp.handle_route(
                "mcp.updateServer",
                &json!({ "serverName": "init-race", "config": { "enabled": false } }),
            )
            .await
            .unwrap()
            .unwrap();
            release_init.notify_one();
        };
        let (add_slow_res, ()) = tokio::join!(add_slow, disable_during_init);
        assert_eq!(add_slow_res.unwrap().unwrap()["result"]["status"], "added");
        assert_eq!(
            mcp.list_server_configs().unwrap()["init-race"]["enabled"],
            false
        );
        assert!(!mcp.running.lock().await.contains_key("init-race"));
        let init_race_sid = mcp.list_server_configs().unwrap()["init-race"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();
        let init_race_diag = mcp
            .handle_route(
                "mcp.getServerDiagnostics",
                &json!({ "serverId": init_race_sid }),
            )
            .await
            .unwrap()
            .unwrap()["diagnostics"]
            .clone();
        assert_eq!(init_race_diag["connectionState"], "stopped");
        assert_eq!(init_race_diag["lifecycleStatus"], "stopped");

        // 2b. Global MCP disable during auto-start initialization also settles diagnostics to stopped
        hold_first_init.store(true, Ordering::SeqCst);
        let add_global_race_payload = json!({
            "serverName": "global-disable-race",
            "config": {
                "type": "http",
                "baseUrl": format!("{origin}/mcp-slow-init"),
                "enabled": true
            }
        });
        let add_global_race = mcp.handle_route("mcp.addServer", &add_global_race_payload);
        let disable_global_during_init = async {
            init_entered.notified().await;
            mcp.handle_route("mcp.setEnabled", &json!({ "enabled": false }))
                .await
                .unwrap()
                .unwrap();
            release_init.notify_one();
        };
        let (global_race_res, ()) = tokio::join!(add_global_race, disable_global_during_init);
        assert_eq!(
            global_race_res.unwrap().unwrap()["result"]["status"],
            "added"
        );
        assert!(!mcp.running.lock().await.contains_key("global-disable-race"));
        let global_race_sid = mcp.list_server_configs().unwrap()["global-disable-race"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();
        let global_race_diag = mcp
            .handle_route(
                "mcp.getServerDiagnostics",
                &json!({ "serverId": global_race_sid }),
            )
            .await
            .unwrap()
            .unwrap()["diagnostics"]
            .clone();
        assert_eq!(global_race_diag["connectionState"], "stopped");
        assert_eq!(global_race_diag["lifecycleStatus"], "stopped");
        mcp.handle_route("mcp.setEnabled", &json!({ "enabled": true }))
            .await
            .unwrap()
            .unwrap();

        // 3. Explicit manual start on a disabled server remains supported
        let manual_start = mcp
            .handle_route("mcp.startServer", &json!({ "serverName": "init-race" }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(manual_start["started"], true);
        assert!(mcp.running.lock().await.contains_key("init-race"));

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mcp_delayed_disable_reconciliation_does_not_invalidate_newer_enable_startup() {
        use axum::{Json, Router, routing::post};
        use std::sync::atomic::AtomicUsize;
        use tokio::sync::Notify;

        let init_entered = Arc::new(Notify::new());
        let release_init = Arc::new(Notify::new());
        let second_hits = Arc::new(AtomicUsize::new(0));
        let init_entered_srv = Arc::clone(&init_entered);
        let release_init_srv = Arc::clone(&release_init);
        let second_hits_srv = Arc::clone(&second_hits);

        let app = Router::new()
            .route(
                "/mcp-slow",
                post(move |Json(req): Json<Value>| {
                    let init_entered = Arc::clone(&init_entered_srv);
                    let release_init = Arc::clone(&release_init_srv);
                    async move {
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "initialize" => {
                                init_entered.notify_one();
                                release_init.notified().await;
                                json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                            }
                            "tools/list" => json!({
                                "tools": [{
                                    "name": "enabled_tool",
                                    "description": "Active",
                                    "inputSchema": { "type": "object" }
                                }]
                            }),
                            _ => json!({}),
                        };
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                }),
            )
            .route(
                "/mcp-second",
                post(move |Json(req): Json<Value>| {
                    let second_hits = Arc::clone(&second_hits_srv);
                    async move {
                        second_hits.fetch_add(1, Ordering::SeqCst);
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "initialize" => {
                                json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                            }
                            "tools/list" => json!({ "tools": [] }),
                            _ => json!({}),
                        };
                        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let (enabled_cfg, _) = mcp
            .save_server_config_with_revision(
                "flip-srv",
                json!({
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp-slow"),
                    "enabled": true
                }),
            )
            .unwrap();

        // 1. Update A saves enabled=false, capturing disable_rev, then pauses before reconciling stop
        let mut disable_patch = enabled_cfg.clone();
        disable_patch["enabled"] = json!(false);
        let (disabled_cfg, disable_rev) = mcp
            .save_server_config_with_revision("flip-srv", disable_patch)
            .unwrap();

        // Update B saves enabled=true and starts initializing; delayed Update A resumes mid-init
        let enable_payload = json!({
            "serverName": "flip-srv",
            "config": { "enabled": true }
        });
        let enable_b = mcp.handle_route("mcp.updateServer", &enable_payload);
        let delayed_disable_a = async {
            init_entered.notified().await;
            let stale_reconcile_running = mcp
                .reconcile_updated_server(
                    "flip-srv",
                    &enabled_cfg,
                    &disabled_cfg,
                    Some(false),
                    disable_rev,
                    false,
                )
                .await;
            assert!(!stale_reconcile_running);
            release_init.notify_one();
        };

        let (enable_res, ()) = tokio::join!(enable_b, delayed_disable_a);
        assert_eq!(enable_res.unwrap().unwrap()["updated"], true);
        assert!(mcp.running.lock().await.contains_key("flip-srv"));

        // 2. Starting from an enabled, running server: pause update A after saving enabled=false,
        // let B change baseUrl while keeping enabled=false -> must stop and NEVER restart on new URL
        let running_enabled_cfg = mcp.list_server_configs().unwrap()["flip-srv"].clone();
        let mut disable_patch_2 = running_enabled_cfg.clone();
        disable_patch_2["enabled"] = json!(false);
        let (disabled_cfg_a, disable_rev_a) = mcp
            .save_server_config_with_revision("flip-srv", disable_patch_2)
            .unwrap();

        let second_url = format!("{origin}/mcp-second");
        mcp.handle_route(
            "mcp.updateServer",
            &json!({
                "serverName": "flip-srv",
                "config": { "baseUrl": second_url, "enabled": false }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let stale_a_running = mcp
            .reconcile_updated_server(
                "flip-srv",
                &running_enabled_cfg,
                &disabled_cfg_a,
                Some(false),
                disable_rev_a,
                false,
            )
            .await;
        assert!(!stale_a_running);
        assert!(!mcp.running.lock().await.contains_key("flip-srv"));
        assert_eq!(second_hits.load(Ordering::SeqCst), 0);
        let saved_after = mcp.list_server_configs().unwrap()["flip-srv"].clone();
        assert_eq!(saved_after["enabled"], false);
        assert_eq!(saved_after["baseUrl"], second_url);

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mcp_oauth_callback_refreshes_auth_status_on_401_and_preserves_on_non_auth_error() {
        use axum::{
            Json, Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let origin_prm_401 = origin.clone();
        let origin_prm_500 = origin.clone();
        let origin_as = origin.clone();

        let app = Router::new()
            .route(
                "/mcp-reject-401",
                post(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "invalid_token" })),
                    )
                }),
            )
            .route(
                "/mcp-fail-500",
                post(|headers: HeaderMap| async move {
                    if headers.get("authorization").is_some() {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": "backend_down" })),
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "unauthorized" })),
                        )
                    }
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp-reject-401",
                get(move || {
                    let origin = origin_prm_401.clone();
                    async move {
                        Json(json!({
                            "resource": format!("{origin}/mcp-reject-401"),
                            "authorization_servers": [format!("{origin}/oauth")]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp-fail-500",
                get(move || {
                    let origin = origin_prm_500.clone();
                    async move {
                        Json(json!({
                            "resource": format!("{origin}/mcp-fail-500"),
                            "authorization_servers": [format!("{origin}/oauth")]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server/oauth",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        Json(json!({
                            "issuer": format!("{origin}/oauth"),
                            "authorization_endpoint": format!("{origin}/oauth/authorize"),
                            "token_endpoint": format!("{origin}/oauth/token"),
                            "registration_endpoint": format!("{origin}/oauth/register")
                        }))
                    }
                }),
            )
            .route(
                "/oauth/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "client_id": "auth-refresh-client",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                }),
            )
            .route(
                "/oauth/token",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "fresh-oauth-token",
                            "refresh_token": "fresh-refresh-token",
                            "token_type": "Bearer",
                            "expires_in": 3600
                        })),
                    )
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp, events) = build_test_mcp_with_events(tmp.path());

        let run_oauth_callback = |name: &str, path: &str| {
            let mcp = &mcp;
            let origin = origin.clone();
            let name = name.to_string();
            let path = path.to_string();
            async move {
                mcp.handle_route(
                    "mcp.addServer",
                    &json!({
                        "serverName": name,
                        "config": {
                            "type": "http",
                            "baseUrl": format!("{origin}{path}"),
                            "enabled": true,
                            "authorization": { "mode": "interactive" }
                        }
                    }),
                )
                .await
                .unwrap()
                .unwrap();
                let sid = mcp.list_server_configs().unwrap()[&name]["serverId"]
                    .as_str()
                    .unwrap()
                    .to_string();
                let start_auth = mcp
                    .handle_route("mcp.startServerAuth", &json!({ "serverId": sid }))
                    .await
                    .unwrap()
                    .unwrap();
                let auth_url =
                    url::Url::parse(start_auth["status"]["authUrl"].as_str().unwrap()).unwrap();
                let state = auth_url
                    .query_pairs()
                    .find(|(k, _)| k == "state")
                    .map(|(_, v)| v.into_owned())
                    .unwrap();
                let complete = mcp
                    .handle_route(
                        "mcp.completeServerAuthFromCallbackUrl",
                        &json!({
                            "serverId": sid,
                            "callbackUrl": format!("http://127.0.0.1:1456/mcp/oauth/callback?code=ok&state={state}")
                        }),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                (sid, complete)
            }
        };

        // 1. Startup hitting HTTP 401 rejects the grant -> callback returns & emits unauthenticated status
        events.lock().unwrap().clear();
        let (sid_401, res_401) = run_oauth_callback("oauth-401", "/mcp-reject-401").await;
        assert_eq!(res_401["status"]["authenticated"], false);
        assert_eq!(res_401["status"]["state"], "required");
        let queried_401 = mcp
            .handle_route("mcp.getServerAuthStatus", &json!({ "serverId": sid_401 }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(queried_401["status"]["authenticated"], false);
        assert_eq!(queried_401["status"]["state"], "required");
        assert!(events.lock().unwrap().iter().any(|(ev, payload)| {
            ev == "mcp.server.auth.changed"
                && payload["serverName"] == "oauth-401"
                && payload["status"]["authenticated"] == false
        }));

        // 2. Non-401 startup error (HTTP 500) does NOT reject the grant -> keeps authenticated: true
        let (sid_500, res_500) = run_oauth_callback("oauth-500", "/mcp-fail-500").await;
        assert_eq!(res_500["status"]["authenticated"], true);
        assert_eq!(res_500["status"]["state"], "authenticated");
        assert_eq!(
            mcp.load_server_token(&sid_500).as_deref(),
            Some("fresh-oauth-token")
        );
        assert!(!mcp.running.lock().await.contains_key("oauth-500"));

        mcp.shutdown().await;
        server_task.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mcp_remove_with_slow_stdio_cleanup_cannot_leave_live_instance() {
        use axum::{Json, Router, routing::post};

        let app = Router::new().route(
            "/mcp-http",
            post(|Json(req): Json<Value>| async move {
                let id = req.get("id").cloned().unwrap_or(json!(1));
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let result = match method {
                    "initialize" => json!({ "protocolVersion": "2025-03-26", "capabilities": {} }),
                    "tools/list" => json!({ "tools": [] }),
                    _ => json!({}),
                };
                Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        let term_marker = tmp.path().join("term-received");
        let release_exit = tmp.path().join("release-exit");
        let script = format!(
            r#"trap 'printf ok > "{term}"; while [ ! -f "{release}" ]; do sleep 0.02; done; exit 0' TERM
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":"2025-03-26","capabilities":{{}}}}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[]}}}}'
      ;;
  esac
done"#,
            term = term_marker.display(),
            release = release_exit.display()
        );

        mcp.handle_route(
            "mcp.addServer",
            &json!({
                "serverName": "slow-rm",
                "config": {
                    "type": "stdio",
                    "command": "/bin/sh",
                    "args": ["-c", script],
                    "enabled": true
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(mcp.running.lock().await.contains_key("slow-rm"));
        assert_eq!(mcp.active_stdio_process_count().await, 1);

        let remove_payload = json!({ "serverName": "slow-rm" });
        let remove_fut = mcp.handle_route("mcp.removeServer", &remove_payload);
        let concurrent_update = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !term_marker.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("stdio child did not receive SIGTERM during removal");

            let upd_err = mcp
                .handle_route(
                    "mcp.updateServer",
                    &json!({
                        "serverName": "slow-rm",
                        "config": {
                            "type": "http",
                            "baseUrl": format!("{origin}/mcp-http"),
                            "enabled": true
                        }
                    }),
                )
                .await
                .unwrap()
                .expect_err("update during removal cleanup must fail as not found");
            assert!(upd_err.contains("not found"), "{upd_err}");

            let pub_upd_err = mcp
                .handle_route(
                    "mcp.updatePublic",
                    &json!({
                        "serverName": "slow-rm",
                        "updates": {
                            "type": "http",
                            "baseUrl": format!("{origin}/mcp-http")
                        }
                    }),
                )
                .await
                .unwrap()
                .expect_err("public update during removal cleanup must fail as not found");
            assert!(pub_upd_err.contains("not found"), "{pub_upd_err}");

            let start_err = mcp
                .handle_route("mcp.startServer", &json!({ "serverName": "slow-rm" }))
                .await
                .unwrap()
                .expect_err("start during removal cleanup must fail");
            assert!(start_err.contains("not configured"), "{start_err}");
            assert!(!mcp.running.lock().await.contains_key("slow-rm"));

            std::fs::write(&release_exit, "go").unwrap();
        };

        let (rm_res, ()) = tokio::join!(remove_fut, concurrent_update);
        assert_eq!(rm_res.unwrap().unwrap()["removed"], true);
        assert!(!mcp.running.lock().await.contains_key("slow-rm"));
        assert!(!mcp.list_server_configs().unwrap().contains_key("slow-rm"));
        assert_eq!(mcp.active_stdio_process_count().await, 0);

        // removePublic on a missing server still returns an explicit not-found error
        let rm_missing = mcp
            .handle_route("mcp.removePublic", &json!({ "serverName": "slow-rm" }))
            .await
            .unwrap()
            .expect_err("removePublic on missing server must fail");
        assert!(rm_missing.contains("not found"), "{rm_missing}");

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn remote_capabilities_honor_resources_only_and_require_list_arrays() {
        use axum::{Json, Router, routing::post};

        let app = Router::new()
            .route(
                "/resources-only",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let payload = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "resources": {} }
                            }
                        }),
                        "tools/list" | "resources/templates/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "Method not found" }
                        }),
                        "resources/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "resources": [{
                                    "uri": "file:///guide.md",
                                    "name": "guide"
                                }]
                            }
                        }),
                        _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    };
                    Json(payload)
                }),
            )
            .route(
                "/advertised-tools-unimplemented",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let payload = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} }
                            }
                        }),
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "Method not found" }
                        }),
                        _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    };
                    Json(payload)
                }),
            )
            .route(
                "/malformed-tools-result",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => json!({
                            "protocolVersion": "2025-03-26",
                            "capabilities": { "tools": {} }
                        }),
                        "tools/list" => json!({}),
                        _ => json!({}),
                    };
                    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                }),
            )
            .route(
                "/empty-tools-array",
                post(|Json(req): Json<Value>| async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => json!({
                            "protocolVersion": "2025-03-26",
                            "capabilities": { "tools": {} }
                        }),
                        "tools/list" => json!({ "tools": [] }),
                        _ => json!({}),
                    };
                    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        // 1. Resources-only server returning -32601 for unadvertised tools/list starts & fetches resources
        mcp.save_server_config(
            "res-only",
            json!({ "type": "http", "baseUrl": format!("{origin}/resources-only"), "enabled": true }),
        )
        .unwrap();
        let res_started = mcp.start_server("res-only").await.unwrap();
        assert_eq!(res_started["started"], true);
        assert_eq!(res_started["toolCount"], 0);
        let listed_resources = mcp
            .handle_route("mcp.listResources", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(listed_resources["resources"][0]["uri"], "file:///guide.md");

        // 2. Server advertising tools must fail if tools/list returns -32601
        mcp.save_server_config(
            "bad-adv-tools",
            json!({
                "type": "http",
                "baseUrl": format!("{origin}/advertised-tools-unimplemented"),
                "enabled": true
            }),
        )
        .unwrap();
        let adv_err = mcp.start_server("bad-adv-tools").await.unwrap_err();
        assert!(adv_err.contains("-32601"), "{adv_err}");
        assert!(!mcp.running.lock().await.contains_key("bad-adv-tools"));

        // 3. Successful tools/list returning result: {} without a `tools` array must fail
        mcp.save_server_config(
            "bad-tools-shape",
            json!({
                "type": "http",
                "baseUrl": format!("{origin}/malformed-tools-result"),
                "enabled": true
            }),
        )
        .unwrap();
        let shape_err = mcp.start_server("bad-tools-shape").await.unwrap_err();
        assert!(shape_err.contains("missing `tools` array"), "{shape_err}");
        assert!(!mcp.running.lock().await.contains_key("bad-tools-shape"));

        // 4. Empty tools array is valid and starts cleanly
        mcp.save_server_config(
            "empty-tools",
            json!({
                "type": "http",
                "baseUrl": format!("{origin}/empty-tools-array"),
                "enabled": true
            }),
        )
        .unwrap();
        let empty_started = mcp.start_server("empty-tools").await.unwrap();
        assert_eq!(empty_started["started"], true);
        assert_eq!(empty_started["toolCount"], 0);
        assert!(mcp.running.lock().await.contains_key("empty-tools"));

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn mcp_metadata_edit_preserves_pending_manual_start_while_disable_cancels_enabled_start()
    {
        use axum::{Json, Router, routing::post};
        use tokio::sync::Notify;

        let init_entered = Arc::new(Notify::new());
        let release_init = Arc::new(Notify::new());
        let init_entered_srv = Arc::clone(&init_entered);
        let release_init_srv = Arc::clone(&release_init);

        let app = Router::new().route(
            "/mcp-slow",
            post(move |Json(req): Json<Value>| {
                let init_entered = Arc::clone(&init_entered_srv);
                let release_init = Arc::clone(&release_init_srv);
                async move {
                    let id = req.get("id").cloned().unwrap_or(json!(1));
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let result = match method {
                        "initialize" => {
                            init_entered.notify_one();
                            release_init.notified().await;
                            json!({ "protocolVersion": "2025-03-26", "capabilities": {} })
                        }
                        "tools/list" => json!({
                            "tools": [{
                                "name": "manual_tool",
                                "description": "Manual tool",
                                "inputSchema": { "type": "object" }
                            }]
                        }),
                        _ => json!({}),
                    };
                    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        // 1. Manually starting a disabled server: a metadata-only edit during `initialize` must preserve it
        mcp.handle_route(
            "mcp.addServer",
            &json!({
                "serverName": "manual-pending",
                "config": {
                    "type": "http",
                    "baseUrl": format!("{origin}/mcp-slow"),
                    "descriptions": "Initial",
                    "enabled": false
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();

        let manual_start_payload = json!({ "serverName": "manual-pending" });
        let manual_start_fut = mcp.handle_route("mcp.startServer", &manual_start_payload);
        let metadata_edit_during_manual = async {
            init_entered.notified().await;
            mcp.handle_route(
                "mcp.updateServer",
                &json!({
                    "serverName": "manual-pending",
                    "config": { "descriptions": "Edited while manually starting" }
                }),
            )
            .await
            .unwrap()
            .unwrap();
            release_init.notify_one();
        };
        let (manual_res, ()) = tokio::join!(manual_start_fut, metadata_edit_during_manual);
        assert_eq!(manual_res.unwrap().unwrap()["started"], true);
        assert!(mcp.running.lock().await.contains_key("manual-pending"));
        assert_eq!(
            mcp.list_server_configs().unwrap()["manual-pending"]["descriptions"],
            "Edited while manually starting"
        );

        // 2. Stale enabled startup after a paused disable + metadata edit must still be cancelled and stopped
        let enabled_add_payload = json!({
            "serverName": "enabled-pending",
            "config": {
                "type": "http",
                "baseUrl": format!("{origin}/mcp-slow"),
                "descriptions": "Initial",
                "enabled": true
            }
        });
        let enabled_add_fut = mcp.handle_route("mcp.addServer", &enabled_add_payload);
        let disable_then_metadata_edit = async {
            init_entered.notified().await;
            let mut disabled_cfg = mcp.list_server_configs().unwrap()["enabled-pending"].clone();
            disabled_cfg["enabled"] = json!(false);
            // Simulate update A saving enabled=false and pausing before reconciling stop
            let _ = mcp
                .save_server_config_with_revision("enabled-pending", disabled_cfg)
                .unwrap();
            // Update B edits description while keeping enabled=false -> must settle the stale enabled startup to stopped
            mcp.handle_route(
                "mcp.updateServer",
                &json!({
                    "serverName": "enabled-pending",
                    "config": { "descriptions": "Disabled metadata edit" }
                }),
            )
            .await
            .unwrap()
            .unwrap();
            release_init.notify_one();
        };
        let (enabled_add_res, ()) = tokio::join!(enabled_add_fut, disable_then_metadata_edit);
        assert_eq!(
            enabled_add_res.unwrap().unwrap()["result"]["status"],
            "added"
        );
        assert!(!mcp.running.lock().await.contains_key("enabled-pending"));
        let enabled_sid = mcp.list_server_configs().unwrap()["enabled-pending"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();
        let enabled_diag = mcp
            .handle_route(
                "mcp.getServerDiagnostics",
                &json!({ "serverId": enabled_sid }),
            )
            .await
            .unwrap()
            .unwrap()["diagnostics"]
            .clone();
        assert_eq!(enabled_diag["connectionState"], "stopped");
        assert_eq!(enabled_diag["lifecycleStatus"], "stopped");

        mcp.shutdown().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn remote_legacy_sse_delivers_202_acknowledged_rpc_responses_over_event_stream() {
        use axum::{
            Json, Router,
            body::Body,
            http::{StatusCode, header::CONTENT_TYPE},
            response::IntoResponse,
            routing::post,
        };
        use tokio::sync::mpsc;

        let ok_tx_slot: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>> =
            Arc::new(Mutex::new(None));
        let ok_tx_get = Arc::clone(&ok_tx_slot);
        let ok_tx_post = Arc::clone(&ok_tx_slot);

        let bad_tx_slot: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>> =
            Arc::new(Mutex::new(None));
        let bad_tx_get = Arc::clone(&bad_tx_slot);
        let bad_tx_post = Arc::clone(&bad_tx_slot);

        let make_sse_response = |slot: Arc<Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>>,
                                 endpoint: &'static str| {
            let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let _ = tx.send(format!("event: endpoint\ndata: {endpoint}\n\n").into_bytes());
            *slot.lock().unwrap() = Some(tx);
            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv()
                    .await
                    .map(|chunk| (Ok::<_, std::io::Error>(chunk), rx))
            });
            (
                StatusCode::OK,
                [(CONTENT_TYPE, "text/event-stream")],
                Body::from_stream(stream),
            )
                .into_response()
        };

        let app = Router::new()
            .route(
                "/sse",
                post(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(move || {
                    let slot = Arc::clone(&ok_tx_get);
                    async move { make_sse_response(slot, "/messages") }
                }),
            )
            .route(
                "/messages",
                post(move |Json(req): Json<Value>| {
                    let slot = Arc::clone(&ok_tx_post);
                    async move {
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "tools/list" => json!({
                                "tools": [{
                                    "name": "sse_echo",
                                    "description": "Echo over legacy SSE stream",
                                    "inputSchema": { "type": "object" }
                                }]
                            }),
                            "tools/call" => json!({
                                "content": [{ "type": "text", "text": "café-中文-ok" }]
                            }),
                            _ => json!({}),
                        };
                        let msg = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                        if let Some(tx) = slot.lock().unwrap().as_ref() {
                            let frame = format!("event: message\ndata: {msg}\n\n").into_bytes();
                            if method == "tools/call" {
                                let split_at = frame
                                    .windows(2)
                                    .position(|w| w == "é".as_bytes())
                                    .map(|pos| pos + 1)
                                    .unwrap();
                                let _ = tx.send(frame[..split_at].to_vec());
                                let _ = tx.send(frame[split_at..].to_vec());
                            } else {
                                let _ = tx.send(frame);
                            }
                        }
                        StatusCode::ACCEPTED
                    }
                }),
            )
            .route(
                "/sse-bad",
                post(|| async { StatusCode::METHOD_NOT_ALLOWED }).get(move || {
                    let slot = Arc::clone(&bad_tx_get);
                    async move { make_sse_response(slot, "/messages-bad") }
                }),
            )
            .route(
                "/messages-bad",
                post(move |Json(req): Json<Value>| {
                    let slot = Arc::clone(&bad_tx_post);
                    async move {
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let msg = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                        if let Some(tx) = slot.lock().unwrap().as_ref() {
                            let _ =
                                tx.send(format!("event: message\ndata: {msg}\n\n").into_bytes());
                        }
                        StatusCode::ACCEPTED
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp) = build_test_mcp(tmp.path());

        // 1. Legacy SSE server: POST returns 202 and pushes tools/list + tools/call responses on GET stream
        mcp.save_server_config(
            "legacy-202",
            json!({ "type": "http", "baseUrl": format!("{origin}/sse"), "enabled": true }),
        )
        .unwrap();
        let started = mcp.start_server("legacy-202").await.unwrap();
        assert_eq!(started["protocolEra"], "legacy-sse");
        assert_eq!(started["toolCount"], 1);
        let call_res = mcp
            .call_tool("legacy-202", "sse_echo", json!({}))
            .await
            .unwrap();
        assert_eq!(call_res["content"][0]["text"], "café-中文-ok");

        // 2. Legacy SSE server pushing malformed `result: {}` (missing `tools` array) on GET stream must fail
        mcp.save_server_config(
            "legacy-202-bad",
            json!({ "type": "http", "baseUrl": format!("{origin}/sse-bad"), "enabled": true }),
        )
        .unwrap();
        let bad_err = mcp.start_server("legacy-202-bad").await.unwrap_err();
        assert!(bad_err.contains("missing `tools` array"), "{bad_err}");
        assert!(!mcp.running.lock().await.contains_key("legacy-202-bad"));

        mcp.shutdown().await;
        server_task.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mcp_stop_during_stdio_replacement_records_stopped_and_emits_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (_storage, _handle, mcp, events) = build_test_mcp_with_events(tmp.path());

        let make_slow_exit_script = |term: &std::path::Path, release: &std::path::Path| {
            format!(
                r#"trap 'printf ok > "{term}"; while [ ! -f "{release}" ]; do sleep 0.02; done; exit 0' TERM
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":"2025-03-26","capabilities":{{}}}}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"tools":[]}}}}'
      ;;
  esac
done"#,
                term = term.display(),
                release = release.display()
            )
        };

        // 1. Stop during stdio command replacement: must cancel pending start,
        //    record stopped diagnostics, and emit exactly one stopped event.
        let term_1 = tmp.path().join("term-1");
        let release_1 = tmp.path().join("release-1");
        let stale_marker_1 = tmp.path().join("stale-1");
        let stale_script_1 = format!(
            r#"printf ran > "{}"
exit 0"#,
            stale_marker_1.display()
        );

        mcp.handle_route(
            "mcp.addServer",
            &json!({
                "serverName": "slow-replace",
                "config": {
                    "type": "stdio",
                    "command": "/bin/sh",
                    "args": ["-c", make_slow_exit_script(&term_1, &release_1)],
                    "enabled": true
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(mcp.running.lock().await.contains_key("slow-replace"));
        let server_id_1 = mcp.list_server_configs().unwrap()["slow-replace"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();

        events.lock().unwrap().clear();

        let update_payload_1 = json!({
            "serverName": "slow-replace",
            "config": {
                "args": ["-c", stale_script_1]
            }
        });
        let replace_fut_1 = mcp.handle_route("mcp.updateServer", &update_payload_1);
        let stop_and_release_1 = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !term_1.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("old stdio child did not receive SIGTERM during replacement");

            let stop_res = mcp
                .handle_route("mcp.stopServer", &json!({ "serverName": "slow-replace" }))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stop_res["stopped"], true);

            std::fs::write(&release_1, "go").unwrap();
        };

        let (upd_res_1, ()) = tokio::join!(replace_fut_1, stop_and_release_1);
        assert_eq!(upd_res_1.unwrap().unwrap()["updated"], true);

        assert!(!mcp.running.lock().await.contains_key("slow-replace"));
        assert_eq!(mcp.active_stdio_process_count().await, 0);
        assert!(
            !stale_marker_1.exists(),
            "cancelled replacement must not spawn the updated command"
        );
        let diag_1 = mcp.get_contract_diagnostics(&server_id_1).await.unwrap();
        assert_eq!(diag_1["connectionState"], "stopped");
        assert_eq!(diag_1["lifecycleStatus"], "stopped");

        {
            let evs = events.lock().unwrap();
            let stopped_status_count = evs
                .iter()
                .filter(|(n, p)| {
                    n == "mcp.server.status.changed"
                        && p["serverName"] == "slow-replace"
                        && p["status"] == "stopped"
                        && p["lifecycleStatus"] == "stopped"
                })
                .count();
            let stopped_event_count = evs
                .iter()
                .filter(|(n, p)| n == "mcp.server.stopped" && p["serverName"] == "slow-replace")
                .count();
            let active_status_count = evs
                .iter()
                .filter(|(n, p)| {
                    n == "mcp.server.status.changed"
                        && p["serverName"] == "slow-replace"
                        && (p["status"] == "running" || p["lifecycleStatus"] == "connecting")
                })
                .count();
            assert_eq!(
                stopped_status_count, 1,
                "expected exactly one stopped status event, got: {evs:?}"
            );
            assert_eq!(
                stopped_event_count, 1,
                "expected exactly one mcp.server.stopped event, got: {evs:?}"
            );
            assert_eq!(
                active_status_count, 0,
                "stale replacement must not emit connecting/running status: {evs:?}"
            );
        }

        // 2. Stale replacement exiting after a stop + newer start must never overwrite
        //    the newer running instance or its diagnostics.
        let term_2 = tmp.path().join("term-2");
        let release_2 = tmp.path().join("release-2");
        let stale_marker_2 = tmp.path().join("stale-2");
        let stale_script_2 = format!(
            r#"printf ran > "{}"
exit 0"#,
            stale_marker_2.display()
        );
        let fresh_script = r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"fresh_tool","description":"Fresh replacement","inputSchema":{"type":"object"}}]}}'
      ;;
  esac
done"#;

        mcp.handle_route(
            "mcp.addServer",
            &json!({
                "serverName": "slow-replace-restart",
                "config": {
                    "type": "stdio",
                    "command": "/bin/sh",
                    "args": ["-c", make_slow_exit_script(&term_2, &release_2)],
                    "enabled": true
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let server_id_2 = mcp.list_server_configs().unwrap()["slow-replace-restart"]["serverId"]
            .as_str()
            .unwrap()
            .to_string();

        events.lock().unwrap().clear();

        let update_payload_2 = json!({
            "serverName": "slow-replace-restart",
            "config": {
                "args": ["-c", stale_script_2]
            }
        });
        let replace_fut_2 = mcp.handle_route("mcp.updateServer", &update_payload_2);
        let stop_restart_release = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !term_2.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("second old stdio child did not receive SIGTERM");

            mcp.handle_route(
                "mcp.stopServer",
                &json!({ "serverName": "slow-replace-restart" }),
            )
            .await
            .unwrap()
            .unwrap();

            mcp.handle_route(
                "mcp.updateServer",
                &json!({
                    "serverName": "slow-replace-restart",
                    "config": {
                        "args": ["-c", fresh_script]
                    }
                }),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                mcp.running
                    .lock()
                    .await
                    .contains_key("slow-replace-restart")
            );

            std::fs::write(&release_2, "go").unwrap();
        };

        let (upd_res_2, ()) = tokio::join!(replace_fut_2, stop_restart_release);
        assert_eq!(upd_res_2.unwrap().unwrap()["updated"], true);

        assert!(!stale_marker_2.exists());
        {
            let running = mcp.running.lock().await;
            let state = running
                .get("slow-replace-restart")
                .expect("newer instance must remain running after stale replacement exits");
            assert_eq!(state.tools.len(), 1);
            assert_eq!(state.tools[0]["name"], "fresh_tool");
        }
        let diag_2 = mcp.get_contract_diagnostics(&server_id_2).await.unwrap();
        assert_eq!(diag_2["connectionState"], "running");
        assert_eq!(diag_2["lifecycleStatus"], "connected");
        {
            let evs = events.lock().unwrap();
            let last_status = evs
                .iter()
                .rev()
                .find(|(n, p)| {
                    n == "mcp.server.status.changed" && p["serverName"] == "slow-replace-restart"
                })
                .map(|(_, p)| p["status"].as_str().unwrap_or(""));
            assert_eq!(last_status, Some("running"));
        }

        mcp.shutdown().await;
    }
}
