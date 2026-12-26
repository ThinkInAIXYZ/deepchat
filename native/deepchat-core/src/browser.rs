use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::now_ms;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use futures_util::{SinkExt, StreamExt};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

const DEFAULT_NAV_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_CDP_CMD_TIMEOUT_MS: u64 = 15_000;
const PREVIEW_INTERVAL_MS: u64 = 500;
const MAX_PREVIEW_FRAME_BYTES: usize = 512 * 1024;
const IMPORT_STAGE_TTL_MS: i64 = 5 * 60 * 1000;
const CHROME_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;

#[derive(Debug, Clone)]
struct BrowserRuntime {
    debug_port: u16,
    owned_child: bool,
}

#[derive(Debug, Clone)]
struct CdpConnection {
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    next_id: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
}

impl CdpConnection {
    async fn send_command(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err("CDP WebSocket connection is closed".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| "CDP pending map poisoned".to_string())?;
            map.insert(id, resp_tx);
        }
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();

        if self.tx.send(payload).is_err() {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&id);
            }
            return Err("CDP WebSocket send channel closed".into());
        }

        match tokio::time::timeout(Duration::from_millis(timeout_ms), resp_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("CDP command cancelled (connection closed)".into()),
            Err(_) => {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&id);
                }
                Err(format!("CDP command `{method}` timed out after {timeout_ms}ms"))
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SessionSnapshot {
    page_id: String,
    target_id: String,
    url: String,
    title: Option<String>,
    favicon: Option<String>,
    page_status: String, // "idle" | "loading" | "ready" | "error" | "closed"
    initialized: bool,
    visible: bool,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    owner: Option<String>,
    agent_run_id: Option<String>,
    viewport_width: u32,
    viewport_height: u32,
    created_at: i64,
    updated_at: i64,
}

impl SessionSnapshot {
    fn uninitialized() -> Self {
        let now = now_ms();
        Self {
            page_id: String::new(),
            target_id: String::new(),
            url: String::new(),
            title: None,
            favicon: None,
            page_status: "idle".into(),
            initialized: false,
            visible: false,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            owner: None,
            agent_run_id: None,
            viewport_width: 1280,
            viewport_height: 800,
            created_at: now,
            updated_at: now,
        }
    }

    fn to_status_json(&self) -> Value {
        let page = if self.initialized && !self.page_id.is_empty() {
            let mut obj = serde_json::Map::new();
            obj.insert("id".into(), json!(self.page_id));
            obj.insert("url".into(), json!(self.url));
            if let Some(ref title) = self.title {
                if !title.is_empty() {
                    obj.insert("title".into(), json!(title));
                }
            }
            if let Some(ref fav) = self.favicon {
                if !fav.is_empty() {
                    obj.insert("favicon".into(), json!(fav));
                }
            }
            obj.insert("status".into(), json!(self.page_status));
            obj.insert("createdAt".into(), json!(self.created_at));
            obj.insert("updatedAt".into(), json!(self.updated_at));
            Value::Object(obj)
        } else {
            Value::Null
        };

        let mut status = serde_json::Map::new();
        status.insert("initialized".into(), json!(self.initialized));
        status.insert("page".into(), page);
        status.insert("canGoBack".into(), json!(self.can_go_back));
        status.insert("canGoForward".into(), json!(self.can_go_forward));
        status.insert("visible".into(), json!(self.visible));
        status.insert("loading".into(), json!(self.loading));
        if let Some(ref owner) = self.owner {
            if owner == "agent" || owner == "user" {
                status.insert("owner".into(), json!(owner));
            }
        }
        if let Some(ref run_id) = self.agent_run_id {
            if !run_id.is_empty() {
                status.insert("agentRunId".into(), json!(run_id));
            }
        }
        Value::Object(status)
    }
}

struct BrowserSession {
    state: Arc<Mutex<SessionSnapshot>>,
    cdp: Option<CdpConnection>,
    preview_stop: Option<oneshot::Sender<()>>,
    preview_run_id: Option<String>,
    preview_sequence: Arc<AtomicU64>,
}

#[derive(Debug, Clone)]
struct DiscoveredProfile {
    id: String,
    browser: &'static str, // "chrome" | "arc"
    browser_name: &'static str,
    profile_name: String,
    cookie_path: PathBuf,
}

impl DiscoveredProfile {
    fn to_public_json(&self) -> Value {
        json!({
            "id": self.id,
            "browser": self.browser,
            "browserName": self.browser_name,
            "profileName": self.profile_name,
            "supported": true,
        })
    }
}

#[derive(Debug, Clone)]
struct StagedImport {
    created_at: i64,
    profile: DiscoveredProfile,
    cookie_count: usize,
    skipped_expired: usize,
    skipped_partitioned: usize,
    cookies: Vec<Value>,
}

/// Pure-Rust External Chromium CDP Browser Service (zero bundled Chromium / zero Node daemon).
/// Discovers system Chrome/Edge/Chromium/Brave, launches with an isolated profile directory,
/// speaks CDP directly over `tokio-tungstenite`, streams JPEG preview frames, and implements
/// all 16 `browser.*` routes plus agent browser tool actions.
pub struct BrowserService {
    ctx: Arc<CoreRuntimeContext>,
    profile_dir: PathBuf,
    launch_lock: AsyncMutex<()>,
    runtime: Mutex<Option<BrowserRuntime>>,
    child: Mutex<Option<Child>>,
    sessions: Arc<AsyncMutex<HashMap<String, BrowserSession>>>,
    staged_imports: Mutex<HashMap<String, StagedImport>>,
}

impl Drop for BrowserService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl BrowserService {
    pub fn new(ctx: Arc<CoreRuntimeContext>) -> Self {
        let profile_dir = ctx.user_data_dir.join("external-cdp-profile");
        Self {
            ctx,
            profile_dir,
            launch_lock: AsyncMutex::new(()),
            runtime: Mutex::new(None),
            child: Mutex::new(None),
            sessions: Arc::new(AsyncMutex::new(HashMap::new())),
            staged_imports: Mutex::new(HashMap::new()),
        }
    }

    /// Cleanly terminates any spawned external browser process and preview capture loops.
    pub fn shutdown(&self) {
        if let Ok(mut sessions) = self.sessions.try_lock() {
            for (_, sess) in sessions.iter_mut() {
                if let Some(tx) = sess.preview_stop.take() {
                    let _ = tx.send(());
                }
                if let Some(ref cdp) = sess.cdp {
                    cdp.alive.store(false, Ordering::SeqCst);
                }
            }
            sessions.clear();
        }
        self.kill_child_process();
    }

    fn kill_child_process(&self) {
        let should_kill = self
            .runtime
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|x| x.owned_child))
            .unwrap_or(true);
        if should_kill {
            if let Ok(mut guard) = self.child.lock() {
                if let Some(mut child) = guard.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        if let Ok(mut rt) = self.runtime.lock() {
            *rt = None;
        }
    }

    pub fn detect_chromium_binary() -> Option<PathBuf> {
        if let Ok(env_bin) = std::env::var("DEEPCHAT_EXTERNAL_BROWSER_BIN") {
            let trimmed = env_bin.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.exists() {
                    return Some(p);
                }
            }
        }

        #[cfg(target_os = "macos")]
        let candidates: &[&str] = &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ];

        #[cfg(target_os = "windows")]
        let candidates: &[&str] = &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        ];

        #[cfg(all(unix, not(target_os = "macos")))]
        let candidates: &[&str] = &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
            "/usr/bin/brave-browser",
        ];

        for candidate in candidates {
            let p = PathBuf::from(candidate);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    async fn ensure_browser_running(&self) -> Result<u16, String> {
        let _guard = self.launch_lock.lock().await;

        // Check existing runtime health
        let existing_port = self.runtime.lock().ok().and_then(|g| g.as_ref().map(|r| r.debug_port));
        if let Some(port) = existing_port {
            if self.probe_cdp_port(port).await {
                return Ok(port);
            }
            self.kill_child_process();
        }

        // Optional external CDP endpoint override (e.g. http://127.0.0.1:9222)
        if let Ok(endpoint) = std::env::var("DEEPCHAT_EXTERNAL_CDP_ENDPOINT") {
            let trimmed = endpoint.trim();
            if !trimmed.is_empty() {
                if let Ok(parsed) = url::Url::parse(trimmed) {
                    if let Some(port) = parsed.port() {
                        if self.probe_cdp_port(port).await {
                            if let Ok(mut rt) = self.runtime.lock() {
                                *rt = Some(BrowserRuntime {
                                    debug_port: port,
                                    owned_child: false,
                                });
                            }
                            return Ok(port);
                        }
                    }
                }
            }
        }

        let binary = Self::detect_chromium_binary().ok_or_else(|| {
            "External Chromium browser not found. Install Google Chrome, Chromium, Edge, or Brave, or set DEEPCHAT_EXTERNAL_BROWSER_BIN.".to_string()
        })?;

        std::fs::create_dir_all(&self.profile_dir)
            .map_err(|e| format!("failed creating external CDP profile dir: {e}"))?;
        let port_file = self.profile_dir.join("DevToolsActivePort");
        let _ = std::fs::remove_file(&port_file);

        let headless = std::env::var("DEEPCHAT_EXTERNAL_BROWSER_HEADLESS")
            .map(|v| v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);

        let mut cmd = Command::new(&binary);
        cmd.arg(format!("--user-data-dir={}", self.profile_dir.display()))
            .arg("--remote-debugging-port=0")
            .arg("--remote-allow-origins=*")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--disable-sync")
            .arg("--disable-translate")
            .arg("--disable-default-apps")
            .arg("--window-size=1280,800")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if headless {
            cmd.arg("--headless=new");
        }
        cmd.arg("about:blank");

        let child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning external browser {}: {e}", binary.display()))?;
        if let Ok(mut guard) = self.child.lock() {
            *guard = Some(child);
        }

        // Wait up to 10s for DevToolsActivePort to appear and /json/version to respond
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut discovered_port: Option<u16> = None;
        while std::time::Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(&port_file) {
                if let Some(first_line) = raw.lines().next() {
                    if let Ok(port) = first_line.trim().parse::<u16>() {
                        if port > 0 && self.probe_cdp_port(port).await {
                            discovered_port = Some(port);
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let Some(port) = discovered_port else {
            self.kill_child_process();
            return Err("External Chromium browser started but DevTools CDP port did not become ready within 10s".into());
        };

        if let Ok(mut rt) = self.runtime.lock() {
            *rt = Some(BrowserRuntime {
                debug_port: port,
                owned_child: true,
            });
        }
        Ok(port)
    }

    async fn probe_cdp_port(&self, port: u16) -> bool {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_default();
        let url = format!("http://127.0.0.1:{port}/json/version");
        matches!(client.get(&url).send().await, Ok(resp) if resp.status().is_success())
    }

    async fn create_cdp_target(&self, port: u16) -> Result<(String, String), String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();

        // Modern Chromium requires PUT /json/new?about:blank; older versions accept GET.
        let new_url = format!("http://127.0.0.1:{port}/json/new?about:blank");
        let resp = match client.put(&new_url).send().await {
            Ok(r) if r.status().is_success() => Some(r),
            _ => match client.get(&new_url).send().await {
                Ok(r) if r.status().is_success() => Some(r),
                _ => None,
            },
        };

        if let Some(r) = resp {
            if let Ok(v) = r.json::<Value>().await {
                let target_id = v.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let ws_url = v
                    .get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !target_id.is_empty() && !ws_url.is_empty() {
                    return Ok((target_id, ws_url));
                }
            }
        }

        // Fallback: inspect /json/list for an available page target
        let list_url = format!("http://127.0.0.1:{port}/json/list");
        let list: Vec<Value> = client
            .get(&list_url)
            .send()
            .await
            .map_err(|e| format!("failed querying CDP targets: {e}"))?
            .json()
            .await
            .map_err(|e| format!("invalid CDP target list: {e}"))?;
        for item in list {
            if item.get("type").and_then(Value::as_str) == Some("page") {
                let target_id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let ws_url = item
                    .get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !target_id.is_empty() && !ws_url.is_empty() {
                    return Ok((target_id, ws_url));
                }
            }
        }

        Err("No usable CDP page target available".into())
    }

    async fn connect_cdp_ws(
        &self,
        session_id: String,
        ws_url: &str,
        state: Arc<Mutex<SessionSnapshot>>,
    ) -> Result<CdpConnection, String> {
        let (ws_stream, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| format!("failed connecting CDP WebSocket {ws_url}: {e}"))?;
        let (mut write, mut read) = ws_stream.split();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let alive_writer = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            alive_writer.store(false, Ordering::SeqCst);
        });

        let pending_reader = Arc::clone(&pending);
        let alive_reader = Arc::clone(&alive);
        let ctx_reader = Arc::clone(&self.ctx);
        tokio::spawn(async move {
            while let Some(frame) = read.next().await {
                let text = match frame {
                    Ok(Message::Text(t)) => t.to_string(),
                    Ok(Message::Binary(b)) => match String::from_utf8(b.to_vec()) {
                        Ok(s) => s,
                        Err(_) => continue,
                    },
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => continue,
                };

                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };

                if let Some(id) = val.get("id").and_then(Value::as_u64) {
                    let tx_opt = pending_reader.lock().ok().and_then(|mut g| g.remove(&id));
                    if let Some(resp_tx) = tx_opt {
                        if let Some(err) = val.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("CDP protocol error")
                                .to_string();
                            let _ = resp_tx.send(Err(msg));
                        } else {
                            let _ = resp_tx.send(Ok(val.get("result").cloned().unwrap_or(json!({}))));
                        }
                    }
                    continue;
                }

                // Handle asynchronous CDP page events
                let Some(method) = val.get("method").and_then(Value::as_str) else {
                    continue;
                };
                let params = val.get("params").unwrap_or(&Value::Null);
                let mut should_emit = false;
                let mut status_snapshot: Option<Value> = None;

                if let Ok(mut snap) = state.lock() {
                    match method {
                        "Page.frameStartedLoading" => {
                            snap.loading = true;
                            snap.page_status = "loading".into();
                            snap.updated_at = now_ms();
                            should_emit = true;
                            status_snapshot = Some(snap.to_status_json());
                        }
                        "Page.frameStoppedLoading" | "Page.loadEventFired" => {
                            snap.loading = false;
                            if snap.page_status != "error" {
                                snap.page_status = "ready".into();
                            }
                            snap.updated_at = now_ms();
                            should_emit = true;
                            status_snapshot = Some(snap.to_status_json());
                        }
                        "Page.frameNavigated" => {
                            if let Some(frame) = params.get("frame") {
                                if frame.get("parentId").is_none() {
                                    if let Some(u) = frame.get("url").and_then(Value::as_str) {
                                        snap.url = u.to_string();
                                        snap.updated_at = now_ms();
                                        should_emit = true;
                                        status_snapshot = Some(snap.to_status_json());
                                    }
                                }
                            }
                        }
                        "Page.navigatedWithinDocument" => {
                            if let Some(u) = params.get("url").and_then(Value::as_str) {
                                snap.url = u.to_string();
                                snap.updated_at = now_ms();
                                should_emit = true;
                                status_snapshot = Some(snap.to_status_json());
                            }
                        }
                        _ => {}
                    }
                }

                if should_emit {
                    if let Some(st) = status_snapshot {
                        ctx_reader.emit(
                            "browser.status.changed",
                            json!({
                                "sessionId": session_id,
                                "reason": "updated",
                                "windowId": 1,
                                "status": st,
                                "version": now_ms(),
                            }),
                        );
                    }
                }
            }

            alive_reader.store(false, Ordering::SeqCst);
            if let Ok(mut map) = pending_reader.lock() {
                for (_, resp_tx) in map.drain() {
                    let _ = resp_tx.send(Err("CDP connection closed".into()));
                }
            }
        });

        let conn = CdpConnection {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            alive,
        };

        let _ = conn.send_command("Page.enable", json!({}), 5_000).await;
        let _ = conn.send_command("Runtime.enable", json!({}), 5_000).await;
        let _ = conn.send_command("Network.enable", json!({}), 5_000).await;

        Ok(conn)
    }

    async fn ensure_session_cdp(
        &self,
        session_id: &str,
        owner: Option<&str>,
    ) -> Result<(CdpConnection, Arc<Mutex<SessionSnapshot>>), String> {
        {
            let sessions = self.sessions.lock().await;
            if let Some(sess) = sessions.get(session_id) {
                if let Some(ref cdp) = sess.cdp {
                    if cdp.alive.load(Ordering::SeqCst) {
                        return Ok((cdp.clone(), Arc::clone(&sess.state)));
                    }
                }
            }
        }

        let port = self.ensure_browser_running().await?;
        let (target_id, ws_url) = self.create_cdp_target(port).await?;

        let state = {
            let mut sessions = self.sessions.lock().await;
            let entry = sessions.entry(session_id.to_string()).or_insert_with(|| {
                let mut snap = SessionSnapshot::uninitialized();
                snap.page_id = format!("page-{}", uuid::Uuid::new_v4());
                BrowserSession {
                    state: Arc::new(Mutex::new(snap)),
                    cdp: None,
                    preview_stop: None,
                    preview_run_id: None,
                    preview_sequence: Arc::new(AtomicU64::new(0)),
                }
            });
            if let Ok(mut snap) = entry.state.lock() {
                if snap.page_id.is_empty() {
                    snap.page_id = format!("page-{}", uuid::Uuid::new_v4());
                }
                snap.target_id = target_id.clone();
                snap.initialized = true;
                snap.page_status = "ready".into();
                if let Some(o) = owner {
                    snap.owner = Some(o.to_string());
                }
                snap.updated_at = now_ms();
            }
            Arc::clone(&entry.state)
        };

        let cdp = self
            .connect_cdp_ws(session_id.to_string(), &ws_url, Arc::clone(&state))
            .await?;

        {
            let mut sessions = self.sessions.lock().await;
            if let Some(entry) = sessions.get_mut(session_id) {
                entry.cdp = Some(cdp.clone());
            }
        }

        let status = state
            .lock()
            .map(|s| s.to_status_json())
            .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
        self.emit_status_changed(session_id, "created", Some(status));

        Ok((cdp, state))
    }

    async fn refresh_navigation_metadata(
        &self,
        cdp: &CdpConnection,
        state: &Arc<Mutex<SessionSnapshot>>,
    ) {
        if let Ok(hist) = cdp
            .send_command("Page.getNavigationHistory", json!({}), 5_000)
            .await
        {
            let current_idx = hist.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
            let entries = hist
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let current = entries.get(current_idx.max(0) as usize);
            if let Ok(mut snap) = state.lock() {
                snap.can_go_back = current_idx > 0;
                snap.can_go_forward = current_idx >= 0 && ((current_idx as usize) + 1) < entries.len();
                if let Some(cur) = current {
                    if let Some(u) = cur.get("url").and_then(Value::as_str) {
                        if !u.is_empty() {
                            snap.url = u.to_string();
                        }
                    }
                    if let Some(t) = cur.get("title").and_then(Value::as_str) {
                        if !t.is_empty() {
                            snap.title = Some(t.to_string());
                        }
                    }
                }
                snap.updated_at = now_ms();
            }
        }

        // Fallback title check via Runtime.evaluate if title is still empty
        let needs_title = state
            .lock()
            .map(|s| s.title.as_deref().unwrap_or("").is_empty())
            .unwrap_or(false);
        if needs_title {
            if let Ok(eval) = cdp
                .send_command(
                    "Runtime.evaluate",
                    json!({ "expression": "document.title || ''", "returnByValue": true }),
                    3_000,
                )
                .await
            {
                if let Some(t) = eval
                    .pointer("/result/value")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if let Ok(mut snap) = state.lock() {
                        snap.title = Some(t.to_string());
                        snap.updated_at = now_ms();
                    }
                }
            }
        }
    }

    fn emit_status_changed(&self, session_id: &str, reason: &str, status: Option<Value>) {
        let visible = status
            .as_ref()
            .and_then(|s| s.get("visible"))
            .and_then(Value::as_bool);
        let mut payload = json!({
            "sessionId": session_id,
            "reason": reason,
            "windowId": 1,
            "status": status.unwrap_or(Value::Null),
            "version": now_ms(),
        });
        if let Some(vis) = visible {
            payload["visible"] = json!(vis);
        }
        self.ctx.emit("browser.status.changed", payload);
    }

    fn emit_activity(
        &self,
        session_id: &str,
        page_id: Option<&str>,
        kind: &str,
        action: &str,
        phase: &str,
        extra: Option<Value>,
    ) {
        let mut payload = json!({
            "id": format!("bact-{}", uuid::Uuid::new_v4()),
            "sessionId": session_id,
            "windowId": 1,
            "kind": kind,
            "action": action,
            "phase": phase,
            "timestamp": now_ms(),
        });
        if let Some(pid) = page_id.filter(|s| !s.is_empty()) {
            payload["pageId"] = json!(pid);
        }
        if let Some(Value::Object(map)) = extra {
            if let Some(obj) = payload.as_object_mut() {
                for (k, v) in map {
                    obj.insert(k, v);
                }
            }
        }
        self.ctx.emit("browser.activity.changed", payload);
    }

    fn emit_open_requested(&self, session_id: &str, url: &str, source: &str) {
        self.ctx.emit(
            "browser.open.requested",
            json!({
                "sessionId": session_id,
                "windowId": 1,
                "url": url,
                "source": source,
                "version": now_ms(),
            }),
        );
    }

    fn emit_preview_surface(&self, session_id: &str, run_id: &str, surface: &str) {
        self.ctx.emit(
            "browser.preview.surface.changed",
            json!({
                "windowId": 1,
                "sessionId": session_id,
                "runId": run_id,
                "surface": surface,
                "version": now_ms(),
            }),
        );
    }

    async fn get_status(&self, session_id: &str) -> Value {
        let sessions = self.sessions.lock().await;
        if let Some(sess) = sessions.get(session_id) {
            if let Ok(snap) = sess.state.lock() {
                return snap.to_status_json();
            }
        }
        SessionSnapshot::uninitialized().to_status_json()
    }

    async fn load_url(
        &self,
        session_id: &str,
        raw_url: &str,
        timeout_ms: u64,
        owner: Option<&str>,
    ) -> Result<Value, String> {
        let url = normalize_nav_url(raw_url)?;
        self.emit_activity(session_id, None, "navigation", "navigate", "started", None);
        if owner == Some("agent") {
            self.emit_open_requested(session_id, &url, "agent");
        }

        let (cdp, state) = match self.ensure_session_cdp(session_id, owner).await {
            Ok(pair) => pair,
            Err(err) => {
                self.emit_activity(session_id, None, "navigation", "navigate", "failed", None);
                return Err(err);
            }
        };

        let page_id = state.lock().ok().map(|s| s.page_id.clone());
        if let Ok(mut snap) = state.lock() {
            snap.url = url.clone();
            snap.loading = true;
            snap.page_status = "loading".into();
            if let Some(o) = owner {
                snap.owner = Some(o.to_string());
            }
            snap.updated_at = now_ms();
        }

        let nav_res = cdp
            .send_command("Page.navigate", json!({ "url": url }), timeout_ms)
            .await;

        match nav_res {
            Ok(res) => {
                if let Some(err_text) = res.get("errorText").and_then(Value::as_str) {
                    if let Ok(mut snap) = state.lock() {
                        snap.loading = false;
                        snap.page_status = "error".into();
                        snap.updated_at = now_ms();
                    }
                    self.emit_activity(
                        session_id,
                        page_id.as_deref(),
                        "navigation",
                        "navigate",
                        "failed",
                        None,
                    );
                    let status = state
                        .lock()
                        .map(|s| s.to_status_json())
                        .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
                    self.emit_status_changed(session_id, "updated", Some(status.clone()));
                    return Err(format!("Navigation failed: {err_text}"));
                }

                // Wait for DOM readyState (interactive/complete) with bounded timeout + short paint settle
                let wait_deadline = std::time::Instant::now()
                    + Duration::from_millis(timeout_ms.clamp(500, 6_000));
                loop {
                    if let Ok(eval) = cdp
                        .send_command(
                            "Runtime.evaluate",
                            json!({
                                "expression": "JSON.stringify({ readyState: document.readyState, href: location.href, w: window.innerWidth || 0, h: window.innerHeight || 0 })",
                                "returnByValue": true,
                            }),
                            2_000,
                        )
                        .await
                    {
                        if let Some(raw) = eval.pointer("/result/value").and_then(Value::as_str) {
                            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                                let rs = parsed
                                    .get("readyState")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                let href = parsed.get("href").and_then(Value::as_str).unwrap_or("");
                                let vw = parsed.get("w").and_then(Value::as_u64).unwrap_or(0) as u32;
                                let vh = parsed.get("h").and_then(Value::as_u64).unwrap_or(0) as u32;
                                if vw > 0 && vh > 0 {
                                    if let Ok(mut snap) = state.lock() {
                                        snap.viewport_width = vw.clamp(1, 1920);
                                        snap.viewport_height = vh.clamp(1, 1200);
                                    }
                                }
                                if href.starts_with("chrome-error://") {
                                    break;
                                }
                                if (rs == "complete" || rs == "interactive")
                                    && (href != "about:blank" || url == "about:blank")
                                {
                                    break;
                                }
                            }
                        }
                    }
                    if std::time::Instant::now() >= wait_deadline {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
                if let Ok(mut snap) = state.lock() {
                    snap.loading = false;
                    snap.page_status = "ready".into();
                    snap.updated_at = now_ms();
                }
                self.refresh_navigation_metadata(&cdp, &state).await;

                let status = state
                    .lock()
                    .map(|s| s.to_status_json())
                    .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "navigation",
                    "navigate",
                    "completed",
                    None,
                );
                self.emit_status_changed(session_id, "updated", Some(status.clone()));
                Ok(status)
            }
            Err(err) => {
                if let Ok(mut snap) = state.lock() {
                    snap.loading = false;
                    snap.page_status = "error".into();
                    snap.updated_at = now_ms();
                }
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "navigation",
                    "navigate",
                    "failed",
                    None,
                );
                Err(err)
            }
        }
    }

    async fn navigate_history(&self, session_id: &str, delta: isize) -> Result<Value, String> {
        let (cdp, state) = {
            let sessions = self.sessions.lock().await;
            let Some(sess) = sessions.get(session_id) else {
                return Ok(SessionSnapshot::uninitialized().to_status_json());
            };
            let Some(cdp) = sess.cdp.clone() else {
                return Ok(sess
                    .state
                    .lock()
                    .map(|s| s.to_status_json())
                    .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json()));
            };
            (cdp, Arc::clone(&sess.state))
        };

        let hist = cdp
            .send_command("Page.getNavigationHistory", json!({}), 5_000)
            .await?;
        let current_idx = hist.get("currentIndex").and_then(Value::as_i64).unwrap_or(0) as isize;
        let entries = hist
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let target_idx = current_idx + delta;
        if target_idx >= 0 && (target_idx as usize) < entries.len() {
            if let Some(entry_id) = entries[target_idx as usize].get("id").and_then(Value::as_i64) {
                let _ = cdp
                    .send_command(
                        "Page.navigateToHistoryEntry",
                        json!({ "entryId": entry_id }),
                        DEFAULT_NAV_TIMEOUT_MS,
                    )
                    .await?;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        self.refresh_navigation_metadata(&cdp, &state).await;
        let status = state
            .lock()
            .map(|s| s.to_status_json())
            .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
        self.emit_status_changed(session_id, "updated", Some(status.clone()));
        Ok(status)
    }

    async fn reload_session(&self, session_id: &str) -> Result<Value, String> {
        let (cdp, state) = {
            let sessions = self.sessions.lock().await;
            let Some(sess) = sessions.get(session_id) else {
                return Ok(SessionSnapshot::uninitialized().to_status_json());
            };
            let Some(cdp) = sess.cdp.clone() else {
                return Ok(sess
                    .state
                    .lock()
                    .map(|s| s.to_status_json())
                    .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json()));
            };
            (cdp, Arc::clone(&sess.state))
        };
        let page_id = state.lock().ok().map(|s| s.page_id.clone());
        self.emit_activity(
            session_id,
            page_id.as_deref(),
            "navigation",
            "reload",
            "started",
            None,
        );
        let res = cdp
            .send_command("Page.reload", json!({}), DEFAULT_NAV_TIMEOUT_MS)
            .await;
        if let Err(err) = res {
            self.emit_activity(
                session_id,
                page_id.as_deref(),
                "navigation",
                "reload",
                "failed",
                None,
            );
            return Err(err);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.refresh_navigation_metadata(&cdp, &state).await;
        let status = state
            .lock()
            .map(|s| s.to_status_json())
            .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
        self.emit_activity(
            session_id,
            page_id.as_deref(),
            "navigation",
            "reload",
            "completed",
            None,
        );
        self.emit_status_changed(session_id, "updated", Some(status.clone()));
        Ok(status)
    }

    async fn stop_loading(&self, session_id: &str) -> Result<Value, String> {
        let (cdp_opt, state_opt) = {
            let sessions = self.sessions.lock().await;
            match sessions.get(session_id) {
                Some(s) => (s.cdp.clone(), Some(Arc::clone(&s.state))),
                None => (None, None),
            }
        };
        if let Some(cdp) = cdp_opt {
            let _ = cdp.send_command("Page.stopLoading", json!({}), 5_000).await;
        }
        if let Some(state) = state_opt {
            if let Ok(mut snap) = state.lock() {
                snap.loading = false;
                if snap.page_status == "loading" {
                    snap.page_status = "ready".into();
                }
                snap.updated_at = now_ms();
            }
            let status = state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
            self.emit_status_changed(session_id, "updated", Some(status.clone()));
            return Ok(status);
        }
        Ok(SessionSnapshot::uninitialized().to_status_json())
    }

    async fn capture_screenshot(
        &self,
        session_id: &str,
        full_page: bool,
        format: &str,
        quality: Option<u8>,
    ) -> Result<Value, String> {
        let (cdp, state) = self.ensure_session_cdp(session_id, None).await?;
        let page_id = state.lock().ok().map(|s| s.page_id.clone());
        self.emit_activity(
            session_id,
            page_id.as_deref(),
            "vision",
            "screenshot",
            "started",
            None,
        );

        let mut params = json!({
            "format": if format == "jpeg" { "jpeg" } else { "png" },
            "captureBeyondViewport": full_page,
        });
        if format == "jpeg" {
            params["quality"] = json!(quality.unwrap_or(72).clamp(10, 100));
        }

        let res = cdp
            .send_command("Page.captureScreenshot", params, DEFAULT_CDP_CMD_TIMEOUT_MS)
            .await;
        match res {
            Ok(v) => {
                let data = v
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "CDP captureScreenshot returned no data".to_string())?
                    .to_string();
                let mime = if format == "jpeg" { "image/jpeg" } else { "image/png" };
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "vision",
                    "screenshot",
                    "completed",
                    None,
                );
                Ok(json!({
                    "imageBase64": data,
                    "mimeType": mime,
                    "dataUrl": format!("data:{mime};base64,{data}"),
                }))
            }
            Err(err) => {
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "vision",
                    "screenshot",
                    "failed",
                    None,
                );
                Err(err)
            }
        }
    }

    async fn set_preview_mode(
        &self,
        session_id: &str,
        mode: &str,
        run_id_opt: Option<&str>,
    ) -> Result<Value, String> {
        let run_id = run_id_opt
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("preview-{session_id}"));

        if mode == "stopped" {
            let mut sessions = self.sessions.lock().await;
            if let Some(sess) = sessions.get_mut(session_id) {
                if let Some(tx) = sess.preview_stop.take() {
                    let _ = tx.send(());
                }
                let emit_run = sess.preview_run_id.take().unwrap_or(run_id);
                drop(sessions);
                self.emit_preview_surface(session_id, &emit_run, "none");
            } else {
                drop(sessions);
                self.emit_preview_surface(session_id, &run_id, "none");
            }
            return Ok(json!({ "updated": true, "surface": "none" }));
        }

        // "capturing" or "rendering"
        let (cdp_opt, state_opt, seq_counter) = {
            let mut sessions = self.sessions.lock().await;
            let Some(sess) = sessions.get_mut(session_id) else {
                return Ok(json!({ "updated": false, "surface": "none" }));
            };
            if let Some(tx) = sess.preview_stop.take() {
                let _ = tx.send(());
            }
            sess.preview_run_id = Some(run_id.clone());
            (
                sess.cdp.clone(),
                Some(Arc::clone(&sess.state)),
                Arc::clone(&sess.preview_sequence),
            )
        };

        let (Some(cdp), Some(state)) = (cdp_opt, state_opt) else {
            return Ok(json!({ "updated": false, "surface": "none" }));
        };

        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        {
            let mut sessions = self.sessions.lock().await;
            if let Some(sess) = sessions.get_mut(session_id) {
                sess.preview_stop = Some(stop_tx);
            }
        }

        let ctx_clone = Arc::clone(&self.ctx);
        let sid_owned = session_id.to_string();
        let run_id_owned = run_id.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(PREVIEW_INTERVAL_MS));
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = interval.tick() => {
                        if !cdp.alive.load(Ordering::SeqCst) {
                            break;
                        }
                        let cap = cdp
                            .send_command(
                                "Page.captureScreenshot",
                                json!({ "format": "jpeg", "quality": 65 }),
                                4_000,
                            )
                            .await;
                        let Ok(val) = cap else { continue };
                        let Some(b64) = val.get("data").and_then(Value::as_str) else { continue };
                        let Ok(raw_bytes) = BASE64.decode(b64) else { continue };

                        let (default_w, default_h) = state
                            .lock()
                            .map(|s| (s.viewport_width.clamp(1, 1920), s.viewport_height.clamp(1, 1200)))
                            .unwrap_or((1280, 800));

                        let (final_b64, w, h) = if raw_bytes.len() > MAX_PREVIEW_FRAME_BYTES
                            || default_w > 1920
                            || default_h > 1200
                        {
                            match deepchat_infra::imaging::resize_jpeg(&raw_bytes, 1280, 800, 60) {
                                Ok((jpeg, rw, rh)) if jpeg.len() <= MAX_PREVIEW_FRAME_BYTES => {
                                    (BASE64.encode(&jpeg), rw.clamp(1, 1920), rh.clamp(1, 1200))
                                }
                                _ => continue,
                            }
                        } else {
                            let (mw, mh) = deepchat_infra::imaging::read_metadata(&raw_bytes)
                                .map(|m| (m.width.clamp(1, 1920), m.height.clamp(1, 1200)))
                                .unwrap_or((default_w, default_h));
                            (b64.to_string(), mw, mh)
                        };

                        let seq = seq_counter.fetch_add(1, Ordering::SeqCst);
                        ctx_clone.emit(
                            "browser.preview.frame",
                            json!({
                                "sessionId": sid_owned,
                                "runId": run_id_owned,
                                "sequence": seq,
                                "width": w,
                                "height": h,
                                "mimeType": "image/jpeg",
                                "data": final_b64,
                                "timestamp": now_ms(),
                            }),
                        );
                    }
                }
            }
        });

        self.emit_preview_surface(session_id, &run_id, "renderer-canvas");
        Ok(json!({ "updated": true, "surface": "renderer-canvas" }))
    }

    async fn destroy_session(&self, session_id: &str) -> bool {
        let removed = {
            let mut sessions = self.sessions.lock().await;
            sessions.remove(session_id)
        };
        let Some(mut sess) = removed else {
            self.emit_status_changed(session_id, "closed", None);
            return true;
        };

        if let Some(tx) = sess.preview_stop.take() {
            let _ = tx.send(());
        }
        let target_id = sess.state.lock().ok().map(|s| s.target_id.clone()).unwrap_or_default();
        if let Some(cdp) = sess.cdp.take() {
            if !target_id.is_empty() && cdp.alive.load(Ordering::SeqCst) {
                let _ = cdp
                    .send_command("Target.closeTarget", json!({ "targetId": target_id }), 2_000)
                    .await;
            }
            cdp.alive.store(false, Ordering::SeqCst);
        }

        self.emit_status_changed(session_id, "closed", None);

        // If no sessions remain, cleanly stop owned Chrome process to save memory
        let empty = self.sessions.lock().await.is_empty();
        if empty {
            self.kill_child_process();
        }
        true
    }

    async fn require_active_session_cdp(
        &self,
        session_id: &str,
        tool_name: &str,
    ) -> Result<(CdpConnection, Arc<Mutex<SessionSnapshot>>), String> {
        let sessions = self.sessions.lock().await;
        if let Some(sess) = sessions.get(session_id) {
            if let Some(ref cdp) = sess.cdp {
                if cdp.alive.load(Ordering::SeqCst) {
                    let initialized = sess
                        .state
                        .lock()
                        .map(|s| s.initialized && !s.url.is_empty() && s.url != "about:blank")
                        .unwrap_or(false);
                    if initialized {
                        return Ok((cdp.clone(), Arc::clone(&sess.state)));
                    }
                }
            }
        }
        Err(format!(
            "No active webpage is open for this session. Call yo_browser_navigate first before calling {tool_name}."
        ))
    }

    /// Helper invoked by Agent browser tools (`yo_browser_*`) to interact with external CDP pages.
    pub async fn evaluate_or_action(&self, action: &str, args: &Value) -> Result<Value, String> {
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("default-agent-browser");

        match action {
            "navigate" | "loadUrl" | "yo_browser_navigate" => {
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "browser navigate requires `url`".to_string())?;
                let timeout = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                let status = self.load_url(session_id, url, timeout, Some("agent")).await?;
                let title = status
                    .pointer("/page/title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let has_title = !title.is_empty();
                let (vw, vh) = {
                    let sessions = self.sessions.lock().await;
                    sessions
                        .get(session_id)
                        .and_then(|s| s.state.lock().ok().map(|st| (st.viewport_width, st.viewport_height)))
                        .unwrap_or((1280, 800))
                };
                let mut out = json!({
                    "status": status,
                    "snapshotAt": now_ms(),
                    "viewport": { "width": vw, "height": vh },
                    "titleState": if has_title { "populated" } else { "empty_at_load_snapshot" },
                });
                if !has_title {
                    out["note"] = json!(
                        "document.title was empty at the initial load snapshot. Client-side scripts may set it asynchronously; re-check with yo_browser_get_content or yo_browser_evaluate(\"document.title\") before concluding the page is untitled."
                    );
                }
                Ok(out)
            }
            "screenshot" | "yo_browser_screenshot" => {
                let (cdp, state) = self
                    .require_active_session_cdp(session_id, action)
                    .await?;
                let full_page = args.get("fullPage").and_then(Value::as_bool).unwrap_or(false);
                let format = args.get("format").and_then(Value::as_str).unwrap_or("png");
                let quality = args.get("quality").and_then(Value::as_u64).map(|q| q as u8);
                let page_id = state.lock().ok().map(|s| s.page_id.clone());
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "vision",
                    "screenshot",
                    "started",
                    None,
                );
                let mut params = json!({
                    "format": if format == "jpeg" { "jpeg" } else { "png" },
                    "captureBeyondViewport": full_page,
                });
                if format == "jpeg" {
                    params["quality"] = json!(quality.unwrap_or(72).clamp(10, 100));
                }
                let res = cdp
                    .send_command("Page.captureScreenshot", params, DEFAULT_CDP_CMD_TIMEOUT_MS)
                    .await;
                match res {
                    Ok(v) => {
                        let data = v
                            .get("data")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "CDP captureScreenshot returned no data".to_string())?
                            .to_string();
                        let mime = if format == "jpeg" { "image/jpeg" } else { "image/png" };
                        let (w, h) = BASE64
                            .decode(&data)
                            .ok()
                            .and_then(|bytes| deepchat_infra::imaging::read_metadata(&bytes).ok())
                            .map(|m| (m.width, m.height))
                            .unwrap_or_else(|| {
                                state
                                    .lock()
                                    .map(|s| (s.viewport_width, s.viewport_height))
                                    .unwrap_or((1280, 800))
                            });
                        self.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "vision",
                            "screenshot",
                            "completed",
                            None,
                        );
                        Ok(json!({
                            "mimeType": mime,
                            "width": w,
                            "height": h,
                            "fullPage": full_page,
                            "dataBase64": data,
                        }))
                    }
                    Err(err) => {
                        self.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "vision",
                            "screenshot",
                            "failed",
                            None,
                        );
                        Err(err)
                    }
                }
            }
            "evaluate" | "yo_browser_evaluate" => {
                let expr = args
                    .get("expression")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "browser evaluate requires `expression`".to_string())?;
                let (cdp, state) = self
                    .require_active_session_cdp(session_id, action)
                    .await?;
                let page_id = state.lock().ok().map(|s| s.page_id.clone());
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "navigation",
                    "runtime",
                    "started",
                    None,
                );
                let res = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": expr,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        DEFAULT_CDP_CMD_TIMEOUT_MS,
                    )
                    .await;
                match res {
                    Ok(v) => {
                        if let Some(exc) = v.get("exceptionDetails") {
                            let msg = exc
                                .pointer("/exception/description")
                                .or_else(|| exc.get("text"))
                                .and_then(Value::as_str)
                                .unwrap_or("JavaScript evaluation failed")
                                .to_string();
                            self.emit_activity(
                                session_id,
                                page_id.as_deref(),
                                "navigation",
                                "runtime",
                                "failed",
                                None,
                            );
                            return Err(msg);
                        }
                        self.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "runtime",
                            "completed",
                            None,
                        );
                        Ok(json!({
                            "value": v.pointer("/result/value").cloned().unwrap_or(Value::Null),
                            "type": v.pointer("/result/type").and_then(Value::as_str).unwrap_or("undefined"),
                        }))
                    }
                    Err(e) => {
                        self.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "runtime",
                            "failed",
                            None,
                        );
                        Err(e)
                    }
                }
            }
            "click" | "yo_browser_click" => {
                let x = args
                    .get("x")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "browser click requires numeric `x`".to_string())?;
                let y = args
                    .get("y")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "browser click requires numeric `y`".to_string())?;
                let (cdp, state) = self
                    .require_active_session_cdp(session_id, action)
                    .await?;
                let page_id = state.lock().ok().map(|s| s.page_id.clone());

                // Verify coordinates lie within current viewport bounds
                if let Ok(vp_eval) = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": "JSON.stringify({ w: window.innerWidth || 0, h: window.innerHeight || 0 })",
                            "returnByValue": true,
                        }),
                        3_000,
                    )
                    .await
                {
                    if let Some(raw) = vp_eval.pointer("/result/value").and_then(Value::as_str) {
                        if let Ok(vp) = serde_json::from_str::<Value>(raw) {
                            let vw = vp.get("w").and_then(Value::as_f64).unwrap_or(1280.0);
                            let vh = vp.get("h").and_then(Value::as_f64).unwrap_or(800.0);
                            if vw > 0.0 && vh > 0.0 && (x < 0.0 || y < 0.0 || x >= vw || y >= vh) {
                                return Err(format!(
                                    "Click coordinates ({x}, {y}) are outside current viewport ({vw}x{vh}). Scroll the target into view first (with yo_browser_scroll or yo_browser_evaluate) and re-measure viewport coordinates."
                                ));
                            }
                        }
                    }
                }

                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "pointer",
                    "mouse_click",
                    "started",
                    Some(json!({ "point": { "x": x, "y": y } })),
                );
                let _ = cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": x, "y": y }),
                        5_000,
                    )
                    .await;
                cdp.send_command(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                    5_000,
                )
                .await?;
                cdp.send_command(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                    5_000,
                )
                .await?;
                tokio::time::sleep(Duration::from_millis(150)).await;
                self.refresh_navigation_metadata(&cdp, &state).await;
                let status = state
                    .lock()
                    .map(|s| s.to_status_json())
                    .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
                self.emit_status_changed(session_id, "updated", Some(status.clone()));
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "pointer",
                    "mouse_click",
                    "completed",
                    Some(json!({ "point": { "x": x, "y": y } })),
                );
                Ok(json!({
                    "clicked": true,
                    "x": x,
                    "y": y,
                    "url": status.pointer("/page/url").cloned().unwrap_or(Value::Null),
                    "title": status.pointer("/page/title").cloned().unwrap_or(Value::Null),
                }))
            }
            "type" | "yo_browser_type" => {
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "browser type requires `text`".to_string())?;
                let (cdp, state) = self
                    .require_active_session_cdp(session_id, action)
                    .await?;
                let page_id = state.lock().ok().map(|s| s.page_id.clone());

                if let Ok(focus_eval) = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": "(() => { const el = document.activeElement; if (!el) return JSON.stringify({ editable: false, tag: 'NONE' }); const tag = (el.tagName || '').toUpperCase(); const editable = tag === 'INPUT' || tag === 'TEXTAREA' || Boolean(el.isContentEditable); return JSON.stringify({ editable, tag }); })()",
                            "returnByValue": true,
                        }),
                        3_000,
                    )
                    .await
                {
                    if let Some(raw) = focus_eval.pointer("/result/value").and_then(Value::as_str) {
                        if let Ok(info) = serde_json::from_str::<Value>(raw) {
                            if info.get("editable").and_then(Value::as_bool) == Some(false) {
                                let tag = info.get("tag").and_then(Value::as_str).unwrap_or("NONE");
                                return Err(format!(
                                    "No editable element is focused (activeElement: {tag}). Focus an input, textarea, or editable region with yo_browser_click before calling yo_browser_type."
                                ));
                            }
                        }
                    }
                }

                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "keyboard",
                    "key",
                    "started",
                    None,
                );
                cdp.send_command("Input.insertText", json!({ "text": text }), 5_000)
                    .await?;
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "keyboard",
                    "key",
                    "completed",
                    None,
                );
                Ok(json!({ "typed": text.chars().count(), "status": "written" }))
            }
            "scroll" | "yo_browser_scroll" => {
                let dx = args.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                let dy = args.get("deltaY").and_then(Value::as_f64).unwrap_or(400.0);
                let (cdp, state) = self
                    .require_active_session_cdp(session_id, action)
                    .await?;
                let page_id = state.lock().ok().map(|s| s.page_id.clone());
                let dir = if dy > 0.0 {
                    "down"
                } else if dy < 0.0 {
                    "up"
                } else if dx > 0.0 {
                    "right"
                } else {
                    "left"
                };
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "scroll",
                    "mouse_wheel",
                    "started",
                    Some(json!({ "direction": dir })),
                );
                cdp.send_command(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": 400, "y": 300, "deltaX": dx, "deltaY": dy }),
                    5_000,
                )
                .await?;
                tokio::time::sleep(Duration::from_millis(120)).await;
                let scroll_pos = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": "JSON.stringify({ scrollX: Math.round(window.scrollX), scrollY: Math.round(window.scrollY), scrollHeight: document.documentElement?.scrollHeight || 0, innerHeight: window.innerHeight || 0 })",
                            "returnByValue": true,
                        }),
                        3_000,
                    )
                    .await
                    .ok()
                    .and_then(|v| v.pointer("/result/value").and_then(Value::as_str).map(String::from))
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok());
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "scroll",
                    "mouse_wheel",
                    "completed",
                    Some(json!({ "direction": dir })),
                );
                Ok(json!({
                    "scrolled": true,
                    "deltaX": dx,
                    "deltaY": dy,
                    "position": scroll_pos,
                }))
            }
            "getStatus" => Ok(json!({ "status": self.get_status(session_id).await })),
            "goBack" => Ok(json!({ "status": self.navigate_history(session_id, -1).await? })),
            "goForward" => Ok(json!({ "status": self.navigate_history(session_id, 1).await? })),
            "reload" => Ok(json!({ "status": self.reload_session(session_id).await? })),
            "dom" | "getContent" | "yo_browser_get_content" => {
                let (cdp, state) = self
                    .require_active_session_cdp(session_id, action)
                    .await?;
                let page_id = state.lock().ok().map(|s| s.page_id.clone());
                let max_chars = args
                    .get("maxChars")
                    .and_then(Value::as_u64)
                    .unwrap_or(24_000)
                    .clamp(1_000, 64_000);
                self.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "navigation",
                    "dom",
                    "started",
                    None,
                );
                let expr = format!(
                    "(() => {{\
                        const text = (document.body?.innerText || '').trim();\
                        const links = Array.from(document.querySelectorAll('a[href]'))\
                            .slice(0, 40)\
                            .map((a) => ({{\
                                text: (a.innerText || a.getAttribute('aria-label') || '').trim().slice(0, 120),\
                                href: a.href\
                            }}))\
                            .filter((item) => item.href && /^https?:/i.test(item.href));\
                        return JSON.stringify({{\
                            url: location.href,\
                            title: document.title || '',\
                            viewport: {{ width: window.innerWidth || 0, height: window.innerHeight || 0 }},\
                            text: text.slice(0, {max_chars}),\
                            truncated: text.length > {max_chars},\
                            links\
                        }});\
                    }})()"
                );
                let eval_res = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": expr,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        DEFAULT_CDP_CMD_TIMEOUT_MS,
                    )
                    .await;
                match eval_res {
                    Ok(v) => {
                        self.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "dom",
                            "completed",
                            None,
                        );
                        if let Some(raw) = v.pointer("/result/value").and_then(Value::as_str) {
                            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                                return Ok(parsed);
                            }
                        }
                        Ok(json!({ "value": v.pointer("/result/value").cloned().unwrap_or(Value::Null) }))
                    }
                    Err(err) => {
                        self.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "dom",
                            "failed",
                            None,
                        );
                        Err(err)
                    }
                }
            }
            other => Err(format!("Unsupported browser action: {other}")),
        }
    }

    // === Browser Profile Cookie Import (macOS Chrome / Arc) ===

    fn discover_local_profiles(&self) -> Vec<DiscoveredProfile> {
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
        #[cfg(target_os = "macos")]
        {
            let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
                return Vec::new();
            };
            let sources: [(&'static str, &'static str, PathBuf); 2] = [
                (
                    "chrome",
                    "Google Chrome",
                    home.join("Library/Application Support/Google/Chrome"),
                ),
                (
                    "arc",
                    "Arc",
                    home.join("Library/Application Support/Arc/User Data"),
                ),
            ];
            let mut profiles = Vec::new();
            for (browser_id, browser_name, user_data_dir) in sources {
                let Ok(entries) = std::fs::read_dir(&user_data_dir) else {
                    continue;
                };
                let profile_names = read_chromium_profile_names(&user_data_dir);
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let is_profile_dir = dir_name == "Default"
                        || dir_name
                            .strip_prefix("Profile ")
                            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
                    if !is_profile_dir {
                        continue;
                    }
                    let net_cookies = path.join("Network").join("Cookies");
                    let legacy_cookies = path.join("Cookies");
                    let cookie_path = if net_cookies.is_file() {
                        net_cookies
                    } else if legacy_cookies.is_file() {
                        legacy_cookies
                    } else {
                        continue;
                    };
                    let display_name = profile_names
                        .get(dir_name)
                        .cloned()
                        .unwrap_or_else(|| dir_name.to_string());
                    profiles.push(DiscoveredProfile {
                        id: format!("{browser_id}:{dir_name}"),
                        browser: browser_id,
                        browser_name,
                        profile_name: display_name,
                        cookie_path,
                    });
                }
            }
            profiles.sort_by(|a, b| a.id.cmp(&b.id));
            profiles
        }
    }

    fn scan_import_sources(&self) -> Value {
        if !cfg!(target_os = "macos") {
            return json!({
                "platformSupported": false,
                "profiles": [],
                "reason": "platform_unsupported",
            });
        }
        let discovered = self.discover_local_profiles();
        let profiles: Vec<Value> = discovered.iter().map(DiscoveredProfile::to_public_json).collect();
        if profiles.is_empty() {
            json!({
                "platformSupported": true,
                "profiles": [],
                "reason": "browser_not_found",
            })
        } else {
            json!({
                "platformSupported": true,
                "profiles": profiles,
            })
        }
    }

    fn preview_import(&self, profile_id: &str) -> Result<Value, String> {
        if !cfg!(target_os = "macos") {
            return Err("browser_import_platform_unsupported".into());
        }
        self.prune_expired_imports();
        let profile = self
            .discover_local_profiles()
            .into_iter()
            .find(|p| p.id == profile_id)
            .ok_or_else(|| "browser_import_profile_unavailable".to_string())?;

        // Snapshot SQLite file to a private temporary copy to avoid locking live browser DB
        let tmp_path = std::env::temp_dir().join(format!(
            "deepchat-cookie-preview-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        std::fs::copy(&profile.cookie_path, &tmp_path)
            .map_err(|e| format!("failed snapshotting browser cookie DB: {e}"))?;
        let scan = inspect_cookie_snapshot(&tmp_path);
        let _ = std::fs::remove_file(&tmp_path);
        let (cookies, skipped_expired, skipped_partitioned) = scan?;

        let token = format!("bimp-{}", uuid::Uuid::new_v4());
        let cookie_count = cookies.len();
        let staged = StagedImport {
            created_at: now_ms(),
            profile: profile.clone(),
            cookie_count,
            skipped_expired,
            skipped_partitioned,
            cookies,
        };
        if let Ok(mut guard) = self.staged_imports.lock() {
            guard.insert(token.clone(), staged);
        }

        Ok(json!({
            "token": token,
            "profile": profile.to_public_json(),
            "cookieCount": cookie_count,
            "skippedExpired": skipped_expired,
            "skippedPartitioned": skipped_partitioned,
        }))
    }

    async fn apply_import(&self, token: &str) -> Result<Value, String> {
        self.prune_expired_imports();
        let staged = self
            .staged_imports
            .lock()
            .ok()
            .and_then(|mut g| g.remove(token))
            .ok_or_else(|| "browser_import_preview_expired".to_string())?;

        // Persist non-empty unencrypted cookies into sandbox metadata & inject into live CDP targets
        let _ = std::fs::create_dir_all(&self.profile_dir);
        let synced_at = now_ms();
        let meta_path = self.profile_dir.join("imported-cookies-meta.json");
        let _ = std::fs::write(
            &meta_path,
            serde_json::to_string_pretty(&json!({
                "profileId": staged.profile.id,
                "importedCookies": staged.cookie_count,
                "syncedAt": synced_at,
            }))
            .unwrap_or_default(),
        );

        let cdp_cookies: Vec<Value> = staged
            .cookies
            .iter()
            .filter(|c| !c.get("value").and_then(Value::as_str).unwrap_or("").is_empty())
            .cloned()
            .collect();
        if !cdp_cookies.is_empty() {
            let active_conns: Vec<CdpConnection> = {
                let sessions = self.sessions.lock().await;
                sessions
                    .values()
                    .filter_map(|s| s.cdp.clone())
                    .filter(|c| c.alive.load(Ordering::SeqCst))
                    .collect()
            };
            for cdp in active_conns {
                let _ = cdp
                    .send_command("Network.setCookies", json!({ "cookies": cdp_cookies }), 5_000)
                    .await;
            }
        }

        Ok(json!({
            "importedCookies": staged.cookie_count,
            "skippedExpired": staged.skipped_expired,
            "skippedPartitioned": staged.skipped_partitioned,
            "syncedAt": synced_at,
        }))
    }

    fn prune_expired_imports(&self) {
        let cutoff = now_ms() - IMPORT_STAGE_TTL_MS;
        if let Ok(mut guard) = self.staged_imports.lock() {
            guard.retain(|_, v| v.created_at >= cutoff);
        }
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        if !route.starts_with("browser.") {
            return None;
        }
        let session_id = input
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        match route {
            "browser.getStatus" => {
                if session_id.is_empty() {
                    return Some(Err("browser.getStatus requires sessionId".into()));
                }
                let status = self.get_status(session_id).await;
                Some(Ok(json!({ "status": status })))
            }
            "browser.loadUrl" => {
                if session_id.is_empty() {
                    return Some(Err("browser.loadUrl requires sessionId".into()));
                }
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
                let timeout_ms = input
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Some(
                    self.load_url(session_id, url, timeout_ms, Some("user"))
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.goBack" => {
                if session_id.is_empty() {
                    return Some(Err("browser.goBack requires sessionId".into()));
                }
                Some(
                    self.navigate_history(session_id, -1)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.goForward" => {
                if session_id.is_empty() {
                    return Some(Err("browser.goForward requires sessionId".into()));
                }
                Some(
                    self.navigate_history(session_id, 1)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.reload" => {
                if session_id.is_empty() {
                    return Some(Err("browser.reload requires sessionId".into()));
                }
                Some(
                    self.reload_session(session_id)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.stop" => {
                if session_id.is_empty() {
                    return Some(Err("browser.stop requires sessionId".into()));
                }
                Some(
                    self.stop_loading(session_id)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.screenshot" => {
                if session_id.is_empty() {
                    return Some(Err("browser.screenshot requires sessionId".into()));
                }
                let full_page = input.get("fullPage").and_then(Value::as_bool).unwrap_or(false);
                let format = input.get("format").and_then(Value::as_str).unwrap_or("png");
                let quality = input.get("quality").and_then(Value::as_u64).map(|q| q as u8);
                Some(self.capture_screenshot(session_id, full_page, format, quality).await)
            }
            "browser.attachCurrentWindow" => {
                if session_id.is_empty() {
                    return Some(Err("browser.attachCurrentWindow requires sessionId".into()));
                }
                let status = {
                    let mut sessions = self.sessions.lock().await;
                    let entry = sessions.entry(session_id.to_string()).or_insert_with(|| {
                        BrowserSession {
                            state: Arc::new(Mutex::new(SessionSnapshot::uninitialized())),
                            cdp: None,
                            preview_stop: None,
                            preview_run_id: None,
                            preview_sequence: Arc::new(AtomicU64::new(0)),
                        }
                    });
                    if let Ok(mut snap) = entry.state.lock() {
                        snap.visible = true;
                        snap.updated_at = now_ms();
                        snap.to_status_json()
                    } else {
                        SessionSnapshot::uninitialized().to_status_json()
                    }
                };
                self.emit_status_changed(session_id, "visibility", Some(status));
                Some(Ok(json!({ "attached": true })))
            }
            "browser.updateCurrentWindowBounds" => {
                if session_id.is_empty() {
                    return Some(Err("browser.updateCurrentWindowBounds requires sessionId".into()));
                }
                let visible = input.get("visible").and_then(Value::as_bool).unwrap_or(false);
                let width = input
                    .pointer("/bounds/width")
                    .and_then(Value::as_f64)
                    .map(|v| (v.round() as u32).clamp(320, 1920))
                    .unwrap_or(1280);
                let height = input
                    .pointer("/bounds/height")
                    .and_then(Value::as_f64)
                    .map(|v| (v.round() as u32).clamp(240, 1200))
                    .unwrap_or(800);

                let (cdp_opt, status) = {
                    let mut sessions = self.sessions.lock().await;
                    let entry = sessions.entry(session_id.to_string()).or_insert_with(|| {
                        BrowserSession {
                            state: Arc::new(Mutex::new(SessionSnapshot::uninitialized())),
                            cdp: None,
                            preview_stop: None,
                            preview_run_id: None,
                            preview_sequence: Arc::new(AtomicU64::new(0)),
                        }
                    });
                    let st = if let Ok(mut snap) = entry.state.lock() {
                        snap.visible = visible;
                        snap.viewport_width = width;
                        snap.viewport_height = height;
                        snap.updated_at = now_ms();
                        snap.to_status_json()
                    } else {
                        SessionSnapshot::uninitialized().to_status_json()
                    };
                    (entry.cdp.clone(), st)
                };

                if let Some(cdp) = cdp_opt {
                    if cdp.alive.load(Ordering::SeqCst) {
                        let _ = cdp
                            .send_command(
                                "Emulation.setDeviceMetricsOverride",
                                json!({
                                    "width": width,
                                    "height": height,
                                    "deviceScaleFactor": 1,
                                    "mobile": false,
                                }),
                                3_000,
                            )
                            .await;
                    }
                }
                self.emit_status_changed(session_id, "visibility", Some(status));
                Some(Ok(json!({ "updated": true })))
            }
            "browser.detach" => {
                if session_id.is_empty() {
                    return Some(Err("browser.detach requires sessionId".into()));
                }
                let status = {
                    let mut sessions = self.sessions.lock().await;
                    if let Some(sess) = sessions.get_mut(session_id) {
                        if let Some(tx) = sess.preview_stop.take() {
                            let _ = tx.send(());
                        }
                        if let Ok(mut snap) = sess.state.lock() {
                            snap.visible = false;
                            snap.updated_at = now_ms();
                            Some(snap.to_status_json())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(st) = status {
                    self.emit_status_changed(session_id, "visibility", Some(st));
                }
                Some(Ok(json!({ "detached": true })))
            }
            "browser.destroy" => {
                if session_id.is_empty() {
                    return Some(Err("browser.destroy requires sessionId".into()));
                }
                let destroyed = self.destroy_session(session_id).await;
                Some(Ok(json!({ "destroyed": destroyed })))
            }
            "browser.focusContent" => {
                if session_id.is_empty() {
                    return Some(Err("browser.focusContent requires sessionId".into()));
                }
                let (cdp_opt, status_opt) = {
                    let sessions = self.sessions.lock().await;
                    match sessions.get(session_id) {
                        Some(s) => (
                            s.cdp.clone(),
                            s.state.lock().ok().filter(|st| st.initialized).map(|st| st.to_status_json()),
                        ),
                        None => (None, None),
                    }
                };
                if let Some(cdp) = cdp_opt {
                    if cdp.alive.load(Ordering::SeqCst) {
                        let _ = cdp.send_command("Page.bringToFront", json!({}), 3_000).await;
                    }
                }
                let focused = status_opt.is_some();
                if let Some(st) = status_opt {
                    self.emit_status_changed(session_id, "focused", Some(st));
                }
                Some(Ok(json!({ "focused": focused })))
            }
            "browser.setPreviewMode" => {
                if session_id.is_empty() {
                    return Some(Err("browser.setPreviewMode requires sessionId".into()));
                }
                let mode = input.get("mode").and_then(Value::as_str).unwrap_or("stopped");
                let run_id = input.get("runId").and_then(Value::as_str);
                Some(self.set_preview_mode(session_id, mode, run_id).await)
            }
            "browser.dismissPreview" => {
                if session_id.is_empty() {
                    return Some(Err("browser.dismissPreview requires sessionId".into()));
                }
                let run_id = input
                    .get("runId")
                    .and_then(Value::as_str)
                    .unwrap_or("preview");
                let _ = self.set_preview_mode(session_id, "stopped", Some(run_id)).await;
                Some(Ok(json!({ "dismissed": true })))
            }
            "browser.clearSandboxData" => {
                {
                    let mut sessions = self.sessions.lock().await;
                    for (sid, sess) in sessions.iter_mut() {
                        if let Some(tx) = sess.preview_stop.take() {
                            let _ = tx.send(());
                        }
                        if let Some(ref cdp) = sess.cdp {
                            cdp.alive.store(false, Ordering::SeqCst);
                        }
                        self.emit_status_changed(sid, "closed", None);
                    }
                    sessions.clear();
                }
                self.kill_child_process();
                if self.profile_dir.exists() {
                    let _ = std::fs::remove_dir_all(&self.profile_dir);
                }
                Some(Ok(json!({ "cleared": true })))
            }
            "browser.import.scan" => Some(Ok(self.scan_import_sources())),
            "browser.import.preview" => {
                let profile_id = input
                    .get("profileId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some(self.preview_import(profile_id))
            }
            "browser.import.apply" => {
                let token = input.get("token").and_then(Value::as_str).unwrap_or("");
                Some(self.apply_import(token).await)
            }
            _ => None,
        }
    }
}

fn normalize_nav_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL cannot be empty".into());
    }
    let with_scheme = if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed == "about:blank"
    {
        trimmed.to_string()
    } else if !trimmed.contains("://") {
        format!("https://{trimmed}")
    } else {
        return Err(format!("Unsupported URL scheme for external browser: {trimmed}"));
    };
    if with_scheme != "about:blank" {
        let parsed = url::Url::parse(&with_scheme)
            .map_err(|e| format!("Invalid URL `{trimmed}`: {e}"))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(format!("Disallowed URL scheme: {}", parsed.scheme()));
        }
    }
    Ok(with_scheme)
}

#[cfg(target_os = "macos")]
fn read_chromium_profile_names(user_data_dir: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(raw) = std::fs::read_to_string(user_data_dir.join("Local State")) else {
        return out;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return out;
    };
    if let Some(map) = parsed.pointer("/profile/info_cache").and_then(Value::as_object) {
        for (dir_name, val) in map {
            if let Some(name) = val.get("name").and_then(Value::as_str).map(str::trim) {
                if !name.is_empty() {
                    out.insert(dir_name.clone(), name.to_string());
                }
            }
        }
    }
    out
}

fn inspect_cookie_snapshot(db_path: &Path) -> Result<(Vec<Value>, usize, usize), String> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("failed opening cookie snapshot: {e}"))?;

    let mut has_top_frame = false;
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(cookies)") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for col in rows.flatten() {
                if col == "top_frame_site_key" {
                    has_top_frame = true;
                }
            }
        }
    }

    let sql = if has_top_frame {
        "SELECT host_key, COALESCE(top_frame_site_key, ''), name, COALESCE(value, ''), path, expires_utc, is_secure, is_httponly FROM cookies"
    } else {
        "SELECT host_key, '', name, COALESCE(value, ''), path, expires_utc, is_secure, is_httponly FROM cookies"
    };

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("failed reading cookies table: {e}"))?;
    let now_secs = now_ms() / 1000;
    let mut cookies = Vec::new();
    let mut skipped_expired = 0usize;
    let mut skipped_partitioned = 0usize;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })
        .map_err(|e| format!("failed querying cookies: {e}"))?;

    for row in rows.flatten() {
        let (host_key, top_frame, name, value, path, expires_utc, is_secure, is_httponly) = row;
        if !top_frame.is_empty() {
            skipped_partitioned += 1;
            continue;
        }
        if expires_utc > 0 {
            let unix_secs = (expires_utc / 1_000_000) - CHROME_EPOCH_OFFSET_SECS;
            if unix_secs <= now_secs {
                skipped_expired += 1;
                continue;
            }
        }
        cookies.push(json!({
            "name": name,
            "value": value,
            "domain": host_key,
            "path": path,
            "secure": is_secure != 0,
            "httpOnly": is_httponly != 0,
        }));
    }

    Ok((cookies, skipped_expired, skipped_partitioned))
}
