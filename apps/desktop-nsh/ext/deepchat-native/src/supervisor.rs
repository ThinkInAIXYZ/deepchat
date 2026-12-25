use crate::media_cache::default_user_data_dir;
use crate::sandbox_http::SandboxHttpServer;
use crate::secret_store::{load_or_create_master_key, run_atomic_migration};
use crate::stream_coalescer::{COALESCE_WINDOW, StreamCoalescer};
use deepchat_core::DeepChatCore;
use deepchat_infra::InfraServices;
use deepchat_infra::pty::TerminalEvent;
use deepchat_infra::watcher::{WatcherEventType, WatcherNotification};
use deepchat_storage::StorageRuntime;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

pub type EventSink = Arc<dyn Fn(String) + Send + Sync + 'static>;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct CoreStartOptions {
    pub node_executable: Option<String>,
    pub entry_script: Option<String>,
    pub user_data_path: Option<String>,
    pub app_path: Option<String>,
    pub resources_path: Option<String>,
    pub preview_origin: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CoreStatusSnapshot {
    pub state: String,
    /// `None` in Wave 5 pure-Rust native mode: zero resident Node daemon child process!
    pub pid: Option<u32>,
    pub socket_path: Option<String>,
    pub user_data_path: Option<String>,
    pub error: Option<String>,
}

impl CoreStatusSnapshot {
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state,
            "pid": self.pid,
            "socketPath": self.socket_path,
            "userDataPath": self.user_data_path,
            "error": self.error,
        })
    }
}

struct ActiveNativeCore {
    core: Arc<DeepChatCore>,
    infra: Arc<InfraServices>,
    storage: Arc<StorageRuntime>,
    running: Arc<AtomicBool>,
}

/// Wave 5 Native Rust Core Supervisor (Zero Resident Node Daemon!).
///
/// Runs the entire DeepChat backend (`deepchat-core` + `deepchat-storage` + `deepchat-infra`)
/// directly in-process inside the NSH native host. External Node processes are spawned ONLY
/// on-demand when a user explicitly starts a Node-based stdio MCP server, and reaped within <=5s
/// upon stop/disable/shutdown.
pub struct CoreSupervisor {
    active: Mutex<Option<Arc<ActiveNativeCore>>>,
    status: Mutex<CoreStatusSnapshot>,
    event_listeners: Arc<Mutex<HashMap<u64, EventSink>>>,
    host_req_listeners: Arc<Mutex<HashMap<u64, EventSink>>>,
    sandbox: Mutex<Option<SandboxHttpServer>>,
    next_listener_id: AtomicU64,
}

impl Default for CoreSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreSupervisor {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(None),
            status: Mutex::new(CoreStatusSnapshot {
                state: "stopped".into(),
                pid: None,
                socket_path: None,
                user_data_path: None,
                error: None,
            }),
            event_listeners: Arc::new(Mutex::new(HashMap::new())),
            host_req_listeners: Arc::new(Mutex::new(HashMap::new())),
            sandbox: Mutex::new(None),
            next_listener_id: AtomicU64::new(1),
        }
    }

    pub fn ensure_sandbox(&self) -> Result<SandboxHttpServer, String> {
        let mut guard = self.sandbox.lock().map_err(|_| "sandbox lock poisoned")?;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let server = SandboxHttpServer::start()?;
        *guard = Some(server.clone());
        Ok(server)
    }

    pub fn status(&self) -> CoreStatusSnapshot {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(CoreStatusSnapshot {
                state: "failed".into(),
                pid: None,
                socket_path: None,
                user_data_path: None,
                error: Some("status lock poisoned".into()),
            })
    }

    pub fn add_event_listener(&self, listener: EventSink) -> u64 {
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.event_listeners.lock() {
            guard.insert(id, listener);
        }
        id
    }

    pub fn remove_event_listener(&self, id: u64) {
        if let Ok(mut guard) = self.event_listeners.lock() {
            guard.remove(&id);
        }
    }

    pub fn add_host_request_listener(&self, listener: EventSink) -> u64 {
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.host_req_listeners.lock() {
            guard.insert(id, listener);
        }
        id
    }

    pub fn remove_host_request_listener(&self, id: u64) {
        if let Ok(mut guard) = self.host_req_listeners.lock() {
            guard.remove(&id);
        }
    }

    /// Boots the unified in-process Rust `DeepChatCore` with ZERO resident Node child process.
    pub fn start_blocking(&self, opts: CoreStartOptions) -> Result<Value, String> {
        {
            let guard = self.active.lock().map_err(|_| "core lock poisoned")?;
            if guard.is_some() {
                return Ok(self.status().to_json());
            }
        }

        let user_data = opts
            .user_data_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_user_data_dir);

        self.set_status(CoreStatusSnapshot {
            state: "starting".into(),
            pid: None,
            socket_path: None,
            user_data_path: Some(user_data.display().to_string()),
            error: None,
        });

        // 1. Atomic Electron 1.2.x safeStorage migration + native master key load.
        let _ = run_atomic_migration(&user_data, None);
        let (master_key, _secret_backend) = load_or_create_master_key(&user_data)?;

        // 2. Pure in-process SQLCipher 4 Single-Writer StorageRuntime (zero TCP proxy, zero Node).
        let storage = Arc::new(StorageRuntime::start_in_process(user_data.clone())?);

        // 3. Separate-origin loopback SandboxHttpServer wired directly to Rust McpAppHost.
        let sandbox_server = self.ensure_sandbox().ok();

        // 4. Coalesced event pipeline (16ms / 64KiB watermark for terminal & chat streaming).
        let running = Arc::new(AtomicBool::new(true));
        let coalescer = Arc::new(Mutex::new(StreamCoalescer::new()));
        let seq = Arc::new(AtomicU64::new(1));

        let emit_frame: Arc<dyn Fn(Value) + Send + Sync> = {
            let c = Arc::clone(&coalescer);
            let l = Arc::clone(&self.event_listeners);
            Arc::new(move |frame: Value| {
                let batch = match c.lock() {
                    Ok(mut guard) => guard.push(frame),
                    Err(_) => vec![frame],
                };
                dispatch_events(&l, batch);
            })
        };

        let term_seq = Arc::clone(&seq);
        let term_emit = Arc::clone(&emit_frame);
        let terminal_sink = Arc::new(move |ev: TerminalEvent| {
            let next_seq = term_seq.fetch_add(1, Ordering::SeqCst);
            let frame = match ev {
                TerminalEvent::Output {
                    window_id,
                    terminal_id,
                    offset,
                    data,
                } => json!({
                    "type": "event",
                    "seq": next_seq,
                    "channel": "deepchat:event",
                    "name": "terminal.output",
                    "payload": { "terminalId": terminal_id, "offset": offset, "data": data },
                    "targetWindowId": window_id,
                }),
                TerminalEvent::Exit {
                    window_id,
                    terminal_id,
                    exit_code,
                    signal,
                } => {
                    let mut payload = json!({ "terminalId": terminal_id, "exitCode": exit_code });
                    if let Some(sig) = signal {
                        payload["signal"] = json!(sig);
                    }
                    json!({
                        "type": "event",
                        "seq": next_seq,
                        "channel": "deepchat:event",
                        "name": "terminal.exit",
                        "payload": payload,
                        "targetWindowId": window_id,
                    })
                }
            };
            term_emit(frame);
        });

        let watch_seq = Arc::clone(&seq);
        let watch_emit = Arc::clone(&emit_frame);
        let watcher_sink = Arc::new(move |notif: WatcherNotification| {
            let next_seq = watch_seq.fetch_add(1, Ordering::SeqCst);
            match notif {
                WatcherNotification::Batch { batch } => {
                    let has_overflow = batch.events.iter().any(|e| {
                        matches!(
                            e.event_type,
                            WatcherEventType::Overflow | WatcherEventType::RootDeleted
                        )
                    });
                    let kind = if has_overflow {
                        "full"
                    } else if batch.purpose == "workspace-git" {
                        "git"
                    } else {
                        "fs"
                    };
                    watch_emit(json!({
                        "type": "event",
                        "seq": next_seq,
                        "channel": "deepchat:event",
                        "name": "workspace.invalidated",
                        "payload": {
                            "workspacePath": batch.root_path,
                            "kind": kind,
                            "source": "watcher",
                            "version": batch.version,
                        },
                    }));
                }
                WatcherNotification::Status { status } => {
                    let mut payload = json!({
                        "workspacePath": status.root_path,
                        "health": status.health,
                        "mode": status.mode,
                        "reason": status.reason,
                        "version": status.version,
                    });
                    if let Some(msg) = status.message {
                        payload["message"] = json!(msg);
                    }
                    watch_emit(json!({
                        "type": "event",
                        "seq": next_seq,
                        "channel": "deepchat:event",
                        "name": "workspace.watch.status.changed",
                        "payload": payload,
                    }));
                }
            }
        });

        let infra = Arc::new(InfraServices::new(
            user_data.clone(),
            Some(master_key),
            terminal_sink,
            watcher_sink,
        ));

        let core_seq = Arc::clone(&seq);
        let core_emit = Arc::clone(&emit_frame);
        let core = Arc::new(DeepChatCore::new(
            Arc::clone(&storage),
            Arc::clone(&infra),
            Some(master_key),
            None,
            env!("CARGO_PKG_VERSION").to_string(),
            Arc::new(move |name, payload| {
                let next_seq = core_seq.fetch_add(1, Ordering::SeqCst);
                core_emit(json!({
                    "type": "event",
                    "seq": next_seq,
                    "channel": "deepchat:event",
                    "name": name,
                    "payload": payload,
                }));
            }),
        )?);

        // Wire McpAppHost directly to SandboxHttpServer (ZERO Node hop!).
        if let Some(sb) = sandbox_server {
            core.mcp.set_sandbox_registrar(Arc::new(move |view_id, html, csp| {
                sb.register_view(
                    view_id.to_string(),
                    "html",
                    html.to_string(),
                    csp.map(String::from),
                )
            }));
        }

        // Background coalescer flusher ensuring <=16ms latency for bursty streams.
        let flusher_running = Arc::clone(&running);
        let flusher_coalescer = Arc::clone(&coalescer);
        let flusher_listeners = Arc::clone(&self.event_listeners);
        thread::Builder::new()
            .name("deepchat-coalescer-flush".into())
            .spawn(move || {
                while flusher_running.load(Ordering::SeqCst) {
                    thread::sleep(COALESCE_WINDOW);
                    let batch = match flusher_coalescer.lock() {
                        Ok(mut c) => c.flush_if_due(),
                        Err(_) => Vec::new(),
                    };
                    dispatch_events(&flusher_listeners, batch);
                }
            })
            .ok();

        {
            let mut guard = self.active.lock().map_err(|_| "core lock poisoned")?;
            *guard = Some(Arc::new(ActiveNativeCore {
                core,
                infra,
                storage,
                running,
            }));
        }

        let snap = CoreStatusSnapshot {
            state: "ready".into(),
            pid: None, // Pure in-process Rust core — zero resident Node child PID!
            socket_path: None,
            user_data_path: Some(user_data.display().to_string()),
            error: None,
        };
        self.set_status(snap.clone());
        Ok(snap.to_json())
    }

    pub async fn invoke(
        &self,
        route: String,
        input_json: String,
        window_id: Option<i32>,
    ) -> Result<String, String> {
        let input: Value = if input_json.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&input_json)
                .map_err(|e| format!("invalid route input JSON for {route}: {e}"))?
        };
        let eff_window_id = window_id.unwrap_or(1);

        let active = {
            let guard = self.active.lock().map_err(|_| "core lock poisoned")?;
            guard
                .clone()
                .ok_or_else(|| "DeepChat native Rust core is not started".to_string())?
        };

        let result = active.core.handle_route(&route, &input, eff_window_id).await?;
        serde_json::to_string(&result).map_err(|e| e.to_string())
    }

    pub fn reply_host_request(
        &self,
        _id: String,
        _ok: bool,
        _payload_json: String,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Handles OS power lifecycle events natively in Rust (e.g. cron catch-up on wake/resume).
    pub fn send_power_event(&self, event: String) -> Result<(), String> {
        if event == "resume" || event == "unlock-screen" {
            let active = self.active.lock().ok().and_then(|g| g.clone());
            if let Some(a) = active {
                let _ = a
                    .core
                    .scheduler
                    .reconcile_due_jobs(deepchat_core::schema::now_ms());
            }
        }
        Ok(())
    }

    pub async fn shutdown_async(&self) -> Result<(), String> {
        let active = {
            let mut guard = self.active.lock().map_err(|_| "core lock poisoned")?;
            guard.take()
        };
        if let Some(a) = active {
            a.running.store(false, Ordering::SeqCst);
            a.core.shutdown_async().await;
            a.infra.shutdown();
            a.storage.shutdown();
        }
        self.set_status(CoreStatusSnapshot {
            state: "stopped".into(),
            pid: None,
            socket_path: None,
            user_data_path: self.status().user_data_path,
            error: None,
        });
        Ok(())
    }

    fn set_status(&self, snap: CoreStatusSnapshot) {
        if let Ok(mut guard) = self.status.lock() {
            *guard = snap;
        }
    }
}

fn dispatch_events(listeners: &Arc<Mutex<HashMap<u64, EventSink>>>, batch: Vec<Value>) {
    if batch.is_empty() {
        return;
    }
    let callbacks: Vec<EventSink> = listeners
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    if callbacks.is_empty() {
        return;
    }
    for event in batch {
        let serialized = event.to_string();
        for cb in &callbacks {
            cb(serialized.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn zero_resident_node_full_native_rust_lifecycle_and_legacy_electron_upgrade() {
        unsafe { std::env::set_var("DEEPCHAT_DISABLE_OS_KEYCHAIN", "1") };
        let tmp = tempfile::tempdir().unwrap();

        // Seed a legacy Electron 1.2.x config directory with floatingButtonEnabled=true
        std::fs::write(
            tmp.path().join("config.json"),
            r#"{"floatingButtonEnabled":true,"language":"zh-CN"}"#,
        )
        .unwrap();

        let boot_started = std::time::Instant::now();
        let sup = CoreSupervisor::new();
        let started = sup
            .start_blocking(CoreStartOptions {
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        let boot_ms = boot_started.elapsed().as_millis();
        assert_eq!(started["state"], "ready");
        // Wave 5 Gate 4 Invariant: ZERO resident Node daemon child process!
        assert!(started["pid"].is_null());
        assert!(boot_ms < 2000, "Native Rust core cold start took {boot_ms}ms");

        // Verify legacy floating button gracefully disabled without errors
        let fb: Value = serde_json::from_str(
            &sup.invoke("config.getFloatingButton".into(), "{}".into(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fb["enabled"], false);

        // Wave 1: OCR, Workspace Search, Terminal PTY
        let ocr: Value = serde_json::from_str(
            &sup.invoke("ocr.getRuntimeStatus".into(), "{}".into(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(ocr["process"]["nodeVersion"].is_null());

        let search_dir = tmp.path().join("ws-native");
        std::fs::create_dir_all(&search_dir).unwrap();
        std::fs::write(search_dir.join("hello_m15.rs"), "pub fn main() {}\n").unwrap();
        let search: Value = serde_json::from_str(
            &sup.invoke(
                "workspace.searchFiles".into(),
                json!({ "workspacePath": search_dir.display().to_string(), "query": "hello_m15" })
                    .to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(search["nodes"][0]["name"], "hello_m15.rs");

        let term: Value = serde_json::from_str(
            &sup.invoke(
                "terminal.attach".into(),
                json!({
                    "sessionId": "m15-native-term",
                    "draftWorkdir": search_dir.display().to_string(),
                    "cols": 80,
                    "rows": 24
                })
                .to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let tid = term["terminalId"].as_str().unwrap().to_string();
        assert_eq!(term["status"], "running");
        let kill: Value = serde_json::from_str(
            &sup.invoke("terminal.kill".into(), json!({ "terminalId": tid }).to_string(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(kill["killed"], true);

        // Wave 2: SQLCipher single-writer status
        let db_sec: Value = serde_json::from_str(
            &sup.invoke("databaseSecurity.getStatus".into(), "{}".into(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(db_sec["status"]["cipher"], "sqlcipher");

        // Wave 3: Sessions, Memory, Knowledge, OAuth, Sync
        let created_sess: Value = serde_json::from_str(
            &sup.invoke(
                "sessions.create".into(),
                json!({ "agentId": "deepchat", "title": "Pure Rust Chat" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(created_sess["session"]["title"], "Pure Rust Chat");

        let health: Value = serde_json::from_str(
            &sup.invoke("memory.getHealth".into(), json!({ "agentId": "deepchat" }).to_string(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(health["health"]["contentFree"], true);

        // Wave 4: Cron, CLI, Skills, Plugins, Remote
        let cron: Value = serde_json::from_str(
            &sup.invoke(
                "cronJobs.validateSchedule".into(),
                json!({ "cronExpr": "0 9 * * *", "timezone": "UTC" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(cron["valid"], true);

        let cli_ver: Value = serde_json::from_str(
            &sup.invoke("cli.version".into(), "{}".into(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(cli_ver["protocolVersion"], 1);

        // Wave 5: Built-in in-memory Rust MCP + Direct McpAppHost -> SandboxHttpServer (zero Node!)
        let start_inmem: Value = serde_json::from_str(
            &sup.invoke(
                "mcp.startServer".into(),
                json!({ "serverName": "conversationSearch" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(start_inmem["protocolEra"], "inmemory");

        let app_view: Value = serde_json::from_str(
            &sup.invoke(
                "mcp.prepareAppView".into(),
                json!({ "serverName": "conversationSearch", "html": "<html><body>Native Sandbox</body></html>" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let url = app_view["view"]["url"].as_str().unwrap();
        assert!(url.starts_with("http://127.0.0.1:"));

        // On-demand Node stdio MCP spawn + call + <=5s teardown!
        let script_path = tmp.path().join("ondemand_mcp.mjs");
        std::fs::write(
            &script_path,
            r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: '2025-03-26', capabilities: {} } }) + '\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: 'ping_node', description: 'Ping', inputSchema: { type: 'object' } }] } }) + '\n');
  } else if (msg.method === 'tools/call') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: 'pong-from-ondemand-node' }] } }) + '\n');
  }
});
"#,
        )
        .unwrap();

        let _ = sup
            .invoke(
                "mcp.addServer".into(),
                json!({
                    "serverName": "ondemand-test",
                    "config": {
                        "type": "stdio",
                        "command": "node",
                        "args": [script_path.display().to_string()],
                        "env": {},
                        "descriptions": "On-demand Node MCP",
                        "icons": "",
                        "enabled": true,
                    }
                })
                .to_string(),
                Some(1),
            )
            .await
            .unwrap();
        let started_node: Value = serde_json::from_str(
            &sup.invoke("mcp.startServer".into(), json!({ "serverName": "ondemand-test" }).to_string(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(started_node["protocolEra"], "stdio");

        let tool_res: Value = serde_json::from_str(
            &sup.invoke(
                "mcp.callTool".into(),
                json!({ "serverName": "ondemand-test", "toolName": "ping_node", "arguments": {} }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(tool_res["result"]["content"][0]["text"], "pong-from-ondemand-node");

        let teardown_start = std::time::Instant::now();
        let stopped_node: Value = serde_json::from_str(
            &sup.invoke("mcp.stopServer".into(), json!({ "serverName": "ondemand-test" }).to_string(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stopped_node["stopped"], true);
        assert!(teardown_start.elapsed().as_secs() < 5);

        sup.shutdown_async().await.unwrap();
        assert_eq!(sup.status().state, "stopped");
    }
}
