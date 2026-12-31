use crate::host_callbacks::try_handle_native_host_callback;
use crate::media_cache::default_user_data_dir;
use crate::sandbox_http::SandboxHttpServer;
use crate::secret_store::{
    has_unmigrated_legacy_db_security_blob, is_migration_deferred, load_or_create_master_key,
    record_migration_deferred, run_atomic_migration, unwrap_database_security_password,
};
use crate::stream_coalescer::{COALESCE_WINDOW, StreamCoalescer};
use deepchat_core::DeepChatCore;
use deepchat_core::runtime_ctx::NativeHostBridge;
use deepchat_infra::InfraServices;
use deepchat_infra::pty::TerminalEvent;
use deepchat_infra::watcher::{WatcherEventType, WatcherNotification};
use deepchat_storage::StorageRuntime;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

fn resolve_nsh_app_version() -> String {
    let raw = include_str!("../../../nsh.json");
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.get("version").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| "1.2.1-beta.1".to_string())
}

fn resolve_app_and_resources_paths(opts: &CoreStartOptions) -> (PathBuf, PathBuf) {
    let app_path = opts
        .app_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if let Ok(exe) = std::env::current_exe()
                && let Some(exe_dir) = exe.parent()
            {
                // 1. Packaged macOS .app bundle: <App>.app/Contents/MacOS/DeepChat -> Contents/Resources
                let macos_res = exe_dir.join("../Resources");
                if macos_res.join("core").is_dir() || macos_res.join("nsh").is_dir() {
                    return std::fs::canonicalize(&macos_res).unwrap_or(macos_res);
                }
                // 2. Packaged Windows / Linux directory or AppImage: <dir>/DeepChat(.exe) + <dir>/core
                if exe_dir.join("core").is_dir() {
                    return std::fs::canonicalize(exe_dir)
                        .unwrap_or_else(|_| exe_dir.to_path_buf());
                }
                // 3. Packaged Linux .deb / Flatpak: /usr/bin/deepchat -> /usr/share/deepchat
                let linux_share = exe_dir.join("../share/deepchat");
                if linux_share.join("core").is_dir() {
                    return std::fs::canonicalize(&linux_share).unwrap_or(linux_share);
                }
            }
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        });
    let resources_path = opts
        .resources_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let core_res = app_path.join("core").join("resources");
            if core_res.exists() {
                return core_res;
            }
            let direct = app_path.join("resources");
            if direct.exists() {
                return direct;
            }
            app_path.clone()
        });
    (app_path, resources_path)
}

/// Cleans up legacy Electron `auto_update_marker.json` once NSH successfully boots into the updated build.
fn reconcile_legacy_update_marker(user_data: &std::path::Path, current_version: &str) {
    let marker = user_data.join("auto_update_marker.json");
    if !marker.is_file() {
        return;
    }
    if let Ok(raw) = std::fs::read_to_string(&marker)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let marker_ver = val.get("version").and_then(Value::as_str).unwrap_or("");
        if marker_ver.is_empty() || marker_ver == current_version {
            let _ = std::fs::remove_file(&marker);
            return;
        }
    }
    let _ = std::fs::remove_file(&marker);
}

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
type PendingHostRequests =
    Arc<Mutex<HashMap<String, std::sync::mpsc::Sender<Result<Value, String>>>>>;

pub struct CoreSupervisor {
    active: Mutex<Option<Arc<ActiveNativeCore>>>,
    status: Mutex<CoreStatusSnapshot>,
    event_listeners: Arc<Mutex<HashMap<u64, UnboundedSender<String>>>>,
    host_req_listeners: Arc<Mutex<HashMap<u64, EventSink>>>,
    pending_host_requests: PendingHostRequests,
    sandbox: Mutex<Option<SandboxHttpServer>>,
    next_listener_id: AtomicU64,
}

struct SupervisorHostBridge {
    sandbox: Option<SandboxHttpServer>,
    host_req_listeners: Arc<Mutex<HashMap<u64, EventSink>>>,
    pending_host_requests: PendingHostRequests,
    next_req_id: AtomicU64,
}

impl SupervisorHostBridge {
    fn invoke_ui_request(&self, method: &str, params: &Value) -> Result<Value, String> {
        let listeners: Vec<EventSink> = self
            .host_req_listeners
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        if listeners.is_empty() {
            return Err(format!("no host UI listener registered for {method}"));
        }
        let req_id = format!(
            "host-req-{}",
            self.next_req_id.fetch_add(1, Ordering::SeqCst)
        );
        let (tx, rx) = std::sync::mpsc::channel();
        if let Ok(mut pending) = self.pending_host_requests.lock() {
            pending.insert(req_id.clone(), tx);
        }
        let envelope = json!({
            "type": "host_req",
            "id": req_id,
            "method": method,
            "params": params,
        })
        .to_string();
        for cb in &listeners {
            cb(envelope.clone());
        }
        match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(res) => res,
            Err(_) => {
                if let Ok(mut pending) = self.pending_host_requests.lock() {
                    pending.remove(&req_id);
                }
                Err(format!(
                    "timed out waiting for host UI response to {method}"
                ))
            }
        }
    }
}

impl NativeHostBridge for SupervisorHostBridge {
    fn show_open_dialog(&self, params: &Value) -> Result<Value, String> {
        match try_handle_native_host_callback(
            "dialog.showOpenDialog",
            params,
            self.sandbox.as_ref(),
        ) {
            Some(res) => res,
            None => Ok(json!({ "canceled": true, "filePaths": [] })),
        }
    }

    fn show_save_dialog(&self, params: &Value) -> Result<Value, String> {
        match try_handle_native_host_callback(
            "dialog.showSaveDialog",
            params,
            self.sandbox.as_ref(),
        ) {
            Some(res) => res,
            None => Ok(json!({ "canceled": true })),
        }
    }

    fn open_external(&self, url: &str) -> Result<(), String> {
        match try_handle_native_host_callback(
            "shell.openExternal",
            &json!({ "url": url }),
            self.sandbox.as_ref(),
        ) {
            Some(Ok(_)) => Ok(()),
            Some(Err(e)) => Err(e),
            None => Err("shell.openExternal unavailable".into()),
        }
    }

    fn open_path(&self, path: &str) -> Result<(), String> {
        match try_handle_native_host_callback(
            "shell.openPath",
            &json!({ "path": path }),
            self.sandbox.as_ref(),
        ) {
            Some(Ok(_)) => Ok(()),
            Some(Err(e)) => Err(e),
            None => Err("shell.openPath unavailable".into()),
        }
    }

    fn reveal_in_folder(&self, path: &str) -> Result<(), String> {
        match try_handle_native_host_callback(
            "shell.showItemInFolder",
            &json!({ "path": path }),
            self.sandbox.as_ref(),
        ) {
            Some(Ok(_)) => Ok(()),
            Some(Err(e)) => Err(e),
            None => Err("shell.showItemInFolder unavailable".into()),
        }
    }

    fn copy_image(&self, _path_or_data_url: &str) -> Result<bool, String> {
        Ok(false)
    }

    fn register_sandbox_view(
        &self,
        view_id: &str,
        mode: &str,
        content_or_dir: &str,
        csp: Option<&str>,
    ) -> Result<Value, String> {
        let Some(sb) = &self.sandbox else {
            return Err("sandbox HTTP server unavailable".into());
        };
        sb.register_view(
            view_id.to_string(),
            mode,
            content_or_dir.to_string(),
            csp.map(String::from),
        )
    }

    fn unregister_sandbox_view(&self, view_id: &str) -> Result<(), String> {
        if let Some(sb) = &self.sandbox {
            sb.unregister_view(view_id)?;
        }
        Ok(())
    }

    fn request_host_ui(&self, method: &str, params: &Value) -> Result<Value, String> {
        // Only interactive host prompts explicitly answered by the NSH UI (`bridge.ts` onHostRequest)
        // may block waiting for a reply; never block async worker threads on non-interactive shell routes.
        if method != "database.requestUnlock" {
            return Err(format!(
                "interactive host UI handler not registered for {method}"
            ));
        }
        self.invoke_ui_request(method, params)
    }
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
            pending_host_requests: Arc::new(Mutex::new(HashMap::new())),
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

    pub fn add_event_listener(&self, listener: UnboundedSender<String>) -> u64 {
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

        let fail_startup = |err: String| -> Result<Value, String> {
            self.set_status(CoreStatusSnapshot {
                state: "failed".into(),
                pid: None,
                socket_path: None,
                user_data_path: Some(user_data.display().to_string()),
                error: Some(err.clone()),
            });
            Err(err)
        };

        // 1. Atomic Electron 1.2.x safeStorage migration + native master key load.
        //    When `agent.db` has not completed `nsh_legacy_json_v1` yet or `database-security.json`
        //    still wraps the DB password in a legacy Electron blob, abort startup on migration
        //    failure so undecryptable ciphertexts are never imported into SQLite as plaintext.
        //    When `agent.db` has already completed legacy JSON import and does not require a legacy
        //    DB password, attempt migration once (unless previously deferred) without bricking Core
        //    startup over stale leftover legacy JSON files.
        let db_needs_legacy_secret = has_unmigrated_legacy_db_security_blob(&user_data);
        let legacy_import_done = !db_needs_legacy_secret
            && deepchat_core::schema::is_legacy_json_migration_completed(&user_data);
        let skip_deferred_migration = legacy_import_done && is_migration_deferred(&user_data);

        if !skip_deferred_migration && let Err(err) = run_atomic_migration(&user_data, None) {
            if legacy_import_done {
                record_migration_deferred(&user_data);
                eprintln!(
                    "[deepchat-native] Deferred leftover legacy Electron secret migration \
                         (agent.db already migrated): {err}"
                );
            } else {
                return fail_startup(format!(
                    "Legacy Electron credential migration failed and rolled back safely; \
                         unlock your OS keychain or supply the legacy passphrase and retry startup: {err}"
                ));
            }
        }
        let (master_key, _secret_backend) = match load_or_create_master_key(&user_data) {
            Ok(pair) => pair,
            Err(err) => return fail_startup(err),
        };

        // 2. Pure in-process SQLCipher 4 Single-Writer StorageRuntime (zero TCP proxy, zero Node).
        let storage = match StorageRuntime::start_in_process(user_data.clone()) {
            Ok(rt) => Arc::new(rt),
            Err(err) => return fail_startup(err),
        };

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
                dispatch_events(&c, &l, |queue| queue.push(frame));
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
        let core_holder: Arc<OnceLock<Arc<DeepChatCore>>> = Arc::new(OnceLock::new());
        let watch_core_holder = Arc::clone(&core_holder);
        let watcher_sink = Arc::new(move |notif: WatcherNotification| {
            let next_seq = watch_seq.fetch_add(1, Ordering::SeqCst);
            let resolve_root = |raw: &str| -> String {
                if let Some(c) = watch_core_holder.get() {
                    c.config.resolve_display_watch_root(raw)
                } else {
                    raw.to_string()
                }
            };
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
                    } else if batch.purpose == "workspace-git" || batch.root_path.ends_with(".git")
                    {
                        "git"
                    } else {
                        "fs"
                    };
                    let source = if batch.mode == "snapshot-polling"
                        || batch.mode == "git-metadata-polling"
                    {
                        "fallback"
                    } else {
                        "watcher"
                    };
                    watch_emit(json!({
                        "type": "event",
                        "seq": next_seq,
                        "channel": "deepchat:event",
                        "name": "workspace.invalidated",
                        "payload": {
                            "workspacePath": resolve_root(&batch.root_path),
                            "kind": kind,
                            "source": source,
                            "version": batch.version,
                        },
                    }));
                }
                WatcherNotification::Status { status } => {
                    let mut payload = json!({
                        "workspacePath": resolve_root(&status.root_path),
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

        let host_bridge = Arc::new(SupervisorHostBridge {
            sandbox: sandbox_server.clone(),
            host_req_listeners: Arc::clone(&self.host_req_listeners),
            pending_host_requests: Arc::clone(&self.pending_host_requests),
            next_req_id: AtomicU64::new(1),
        });
        let (app_path, resources_path) = resolve_app_and_resources_paths(&opts);
        let app_version = resolve_nsh_app_version();

        // Unwrap SQLCipher database password from `database-security.json` (or prompt unlock UI if needed!)
        let (db_enc_enabled, mut resolved_db_password) =
            unwrap_database_security_password(&user_data, &master_key);

        let make_event_sink = || -> deepchat_core::sessions::CoreEventSink {
            let core_seq = Arc::clone(&seq);
            let core_emit = Arc::clone(&emit_frame);
            Arc::new(move |name: String, payload: Value| {
                let next_seq = core_seq.fetch_add(1, Ordering::SeqCst);
                core_emit(json!({
                    "type": "event",
                    "seq": next_seq,
                    "channel": "deepchat:event",
                    "name": name,
                    "payload": payload,
                }));
            })
        };

        let mut core_result = DeepChatCore::new_with_host(
            Arc::clone(&storage),
            Arc::clone(&infra),
            Some(master_key),
            resolved_db_password.as_deref(),
            app_version.clone(),
            app_path.clone(),
            resources_path.clone(),
            make_event_sink(),
            Arc::clone(&host_bridge) as Arc<dyn NativeHostBridge>,
        );

        // If DB is encrypted / locked and UI listeners are registered, drive the interactive unlock dialog!
        if core_result.is_err()
            && (db_enc_enabled
                || core_result.as_ref().err().is_some_and(|e| {
                    e.contains("file is not a database") || e.contains("WrongKey")
                }))
        {
            let mut last_error = core_result.as_ref().err().cloned().unwrap_or_default();
            for attempt in 0..5 {
                self.set_status(CoreStatusSnapshot {
                    state: "unlock_required".into(),
                    pid: None,
                    socket_path: None,
                    user_data_path: Some(user_data.display().to_string()),
                    error: Some(last_error.clone()),
                });
                let prompt_res = host_bridge.request_host_ui(
                    "database.requestUnlock",
                    &json!({
                        "attempt": attempt + 1,
                        "error": if attempt == 0 { Value::Null } else { json!(last_error) },
                    }),
                );
                let Ok(reply) = prompt_res else {
                    break;
                };
                if reply
                    .get("canceled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    break;
                }
                let supplied = reply
                    .get("password")
                    .and_then(Value::as_str)
                    .map(String::from);
                resolved_db_password = supplied;
                core_result = DeepChatCore::new_with_host(
                    Arc::clone(&storage),
                    Arc::clone(&infra),
                    Some(master_key),
                    resolved_db_password.as_deref(),
                    app_version.clone(),
                    app_path.clone(),
                    resources_path.clone(),
                    make_event_sink(),
                    Arc::clone(&host_bridge) as Arc<dyn NativeHostBridge>,
                );
                match &core_result {
                    Ok(_) => break,
                    Err(e) => last_error = e.clone(),
                }
            }
        }

        let core = match core_result {
            Ok(core) => Arc::new(core),
            Err(err) => return fail_startup(err),
        };
        let _ = core_holder.set(Arc::clone(&core));
        core.start_background_services();

        // Wire McpAppHost directly to SandboxHttpServer (ZERO Node hop!).
        if let Some(sb) = sandbox_server {
            core.mcp
                .set_sandbox_registrar(Arc::new(move |view_id, html, csp| {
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
                    dispatch_events(
                        &flusher_coalescer,
                        &flusher_listeners,
                        StreamCoalescer::flush_if_due,
                    );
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

        reconcile_legacy_update_marker(&user_data, &app_version);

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

        let result = active
            .core
            .handle_route(&route, &input, eff_window_id)
            .await?;
        serde_json::to_string(&result).map_err(|e| e.to_string())
    }

    pub fn reply_host_request(
        &self,
        id: String,
        ok: bool,
        payload_json: String,
    ) -> Result<(), String> {
        let sender = self
            .pending_host_requests
            .lock()
            .map_err(|_| "pending host requests lock poisoned")?
            .remove(&id);
        if let Some(tx) = sender {
            let res = if ok {
                serde_json::from_str::<Value>(&payload_json).or_else(|_| Ok(json!({})))
            } else {
                Err(payload_json)
            };
            let _ = tx.send(res);
        }
        Ok(())
    }

    /// Handles OS power lifecycle events natively in Rust (e.g. cron catch-up on wake/resume).
    pub fn send_power_event(&self, event: String) -> Result<(), String> {
        if event == "resume" || event == "unlock-screen" {
            let active = self.active.lock().ok().and_then(|g| g.clone());
            if let Some(a) = active {
                let _ = a.core.scheduler.on_power_resume();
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

fn dispatch_events(
    coalescer: &Mutex<StreamCoalescer>,
    listeners: &Mutex<HashMap<u64, UnboundedSender<String>>>,
    collect: impl FnOnce(&mut StreamCoalescer) -> Vec<Value>,
) {
    // Keep timer and producer flushes ordered through the nonblocking channel sends.
    // NSH callbacks run on the receiving task, outside these locks.
    let mut queue = coalescer.lock().unwrap_or_else(|err| err.into_inner());
    let batch = collect(&mut queue);
    if batch.is_empty() {
        return;
    }
    let listeners = listeners.lock().unwrap_or_else(|err| err.into_inner());
    if listeners.is_empty() {
        return;
    }
    for event in batch {
        let serialized = event.to_string();
        for tx in listeners.values() {
            let _ = tx.send(serialized.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn terminal_watermark_cannot_overtake_a_timer_flush() {
        let queue = Mutex::new(StreamCoalescer::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let listeners = Mutex::new(HashMap::from([(1, tx)]));
        let output = |offset: u64, data: &str| {
            json!({
                "name": "terminal.output",
                "payload": { "terminalId": "tty", "offset": offset, "data": data }
            })
        };
        let tail = "x".repeat(crate::stream_coalescer::TERMINAL_FLUSH_BYTES);
        dispatch_events(&queue, &listeners, |q| q.push(output(48, "head")));
        tokio::time::advance(COALESCE_WINDOW).await;
        let ready = std::sync::Barrier::new(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                ready.wait();
                dispatch_events(&queue, &listeners, |q| q.push(output(52, &tail)));
            });
            dispatch_events(&queue, &listeners, |q| {
                let batch = q.flush_if_due();
                ready.wait();
                batch
            });
        });
        for (offset, data) in [(48, "head"), (52, tail.as_str())] {
            let frame: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
            assert_eq!(frame["payload"], output(offset, data)["payload"]);
        }
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn zero_resident_node_full_native_rust_lifecycle_and_legacy_electron_upgrade() {
        unsafe { std::env::set_var("DEEPCHAT_DISABLE_OS_KEYCHAIN", "1") };
        let tmp = tempfile::tempdir().unwrap();

        // Seed a legacy Electron 1.2.x config directory with floatingButtonEnabled=true + stale update marker
        std::fs::write(
            tmp.path().join("config.json"),
            r#"{"floatingButtonEnabled":true,"language":"zh-CN"}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("auto_update_marker.json"),
            r#"{"version":"1.2.1-beta.1","timestamp":1700000000000}"#,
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
        assert!(
            !tmp.path().join("auto_update_marker.json").exists(),
            "Legacy Electron auto_update_marker.json should be cleaned up on successful NSH boot"
        );
        // Wave 5 Gate 4 Invariant: ZERO resident Node daemon child process!
        assert!(started["pid"].is_null());
        assert!(
            boot_ms < 2000,
            "Native Rust core cold start took {boot_ms}ms"
        );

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
        let _ = sup
            .invoke(
                "workspace.register".into(),
                json!({ "workspacePath": search_dir.display().to_string() }).to_string(),
                Some(1),
            )
            .await
            .unwrap();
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
            &sup.invoke(
                "terminal.kill".into(),
                json!({ "terminalId": tid }).to_string(),
                Some(1),
            )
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
            &sup.invoke(
                "memory.getHealth".into(),
                json!({ "agentId": "deepchat" }).to_string(),
                Some(1),
            )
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
        assert_eq!(start_inmem["started"], true);

        let app_view: Value = serde_json::from_str(
            &sup.invoke(
                "mcp.apps.prepareHtmlRender".into(),
                json!({ "conversationId": "conv-m15", "messageId": "msg-m15", "blockId": "blk-m15" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let url = app_view["view"]["sandboxUrl"].as_str().unwrap();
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
            &sup.invoke(
                "mcp.startServer".into(),
                json!({ "serverName": "ondemand-test" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(started_node["started"], true);

        let tool_res: Value = serde_json::from_str(
            &sup.invoke(
                "mcp.callTool".into(),
                json!({
                    "request": {
                        "id": "call-ping-1",
                        "type": "function",
                        "function": { "name": "ping_node", "arguments": "{}" },
                        "server": { "name": "ondemand-test", "icons": "", "description": "" }
                    }
                })
                .to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            tool_res["rawData"]["content"][0]["text"],
            "pong-from-ondemand-node"
        );

        let teardown_start = std::time::Instant::now();
        let stopped_node: Value = serde_json::from_str(
            &sup.invoke(
                "mcp.stopServer".into(),
                json!({ "serverName": "ondemand-test" }).to_string(),
                Some(1),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(stopped_node["stopped"], true);
        assert!(teardown_start.elapsed().as_secs() < 5);

        sup.shutdown_async().await.unwrap();
        assert_eq!(sup.status().state, "stopped");
    }

    #[tokio::test]
    async fn aborts_startup_on_legacy_secret_migration_failure_and_recovers_on_retry() {
        unsafe { std::env::set_var("DEEPCHAT_DISABLE_OS_KEYCHAIN", "1") };
        let tmp = tempfile::tempdir().unwrap();

        let iters = if cfg!(target_os = "macos") { 1003 } else { 1 };
        let legacy_api_key = crate::secret_store::make_test_electron_v10_blob(
            "sk-legacy-electron-secret",
            "electron-keychain-passphrase",
            iters,
        );
        let legacy_settings = json!({
            "providers": [
                {
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": legacy_api_key,
                    "baseUrl": "https://api.openai.com/v1",
                    "enable": true
                }
            ]
        });
        let settings_path = tmp.path().join("app-settings.json");
        std::fs::write(
            &settings_path,
            serde_json::to_string_pretty(&legacy_settings).unwrap(),
        )
        .unwrap();

        // Startup without the legacy passphrase must fail, set failed status, roll back, and
        // NEVER create/import the SQLite DB with undecryptable ciphertext.
        let sup = CoreSupervisor::new();
        let err = sup
            .start_blocking(CoreStartOptions {
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap_err();
        assert!(
            err.contains("migration failed") && err.contains("rolled back"),
            "expected recoverable migration error, got: {err}"
        );
        let status = sup.status();
        assert_eq!(status.state, "failed");
        assert_eq!(status.error.as_deref(), Some(err.as_str()));
        assert!(
            !tmp.path().join("app_db/agent.db").exists(),
            "startup must abort before opening/importing agent.db"
        );
        let intact: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(intact, legacy_settings);

        // Once migration succeeds with the real legacy passphrase, retrying startup boots cleanly
        // and imports the decrypted API key.
        let migrated =
            run_atomic_migration(tmp.path(), Some("electron-keychain-passphrase".into())).unwrap();
        assert_eq!(migrated["migrated"], 1);

        let started = sup
            .start_blocking(CoreStartOptions {
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(started["state"], "ready");

        let providers: Value = serde_json::from_str(
            &sup.invoke("providers.list".into(), "{}".into(), Some(1))
                .await
                .unwrap(),
        )
        .unwrap();
        let openai = providers["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "openai")
            .expect("openai provider imported after migration recovery");
        assert_eq!(openai["apiKey"], "********");

        let active = sup.active.lock().unwrap().clone().unwrap();
        let record = active
            .core
            .providers
            .get_provider("openai")
            .unwrap()
            .expect("openai provider record stored in SQLite");
        assert_eq!(record.api_key, "sk-legacy-electron-secret");

        sup.shutdown_async().await.unwrap();
    }

    #[tokio::test]
    async fn continues_startup_when_db_already_migrated_and_leftover_legacy_blob_fails_migration() {
        unsafe { std::env::set_var("DEEPCHAT_DISABLE_OS_KEYCHAIN", "1") };
        let tmp = tempfile::tempdir().unwrap();

        // 1. Initial boot initializes agent.db and records `nsh_legacy_json_v1`.
        let sup = CoreSupervisor::new();
        let started = sup
            .start_blocking(CoreStartOptions {
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(started["state"], "ready");
        assert!(deepchat_core::schema::is_legacy_json_migration_completed(
            tmp.path()
        ));
        sup.shutdown_async().await.unwrap();

        // 2. Leftover unmigrated legacy OAuth file + disabled database-security.json must NOT
        //    brick DeepChatCore once agent.db has already completed legacy import.
        let iters = if cfg!(target_os = "macos") { 1003 } else { 1 };
        let legacy_oauth = crate::secret_store::make_test_electron_v10_blob(
            r#"{"accessToken":"stale-oauth-token"}"#,
            "other-machine-keychain-pw",
            iters,
        );
        std::fs::create_dir_all(tmp.path().join("chatgpt-auth")).unwrap();
        let oauth_path = tmp.path().join("chatgpt-auth/credentials.json");
        let oauth_doc = json!({
            "version": 1,
            "storage": "safeStorage",
            "wrapped": legacy_oauth
        });
        std::fs::write(
            &oauth_path,
            serde_json::to_string_pretty(&oauth_doc).unwrap(),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("database-security.json"),
            json!({ "metadata": { "enabled": false, "passwordStorage": "none" } }).to_string(),
        )
        .unwrap();

        let restarted = sup
            .start_blocking(CoreStartOptions {
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(restarted["state"], "ready");
        assert!(is_migration_deferred(tmp.path()));
        // Leftover file must remain untouched (rolled back cleanly).
        let intact_oauth: Value =
            serde_json::from_str(&std::fs::read_to_string(&oauth_path).unwrap()).unwrap();
        assert_eq!(intact_oauth, oauth_doc);
        sup.shutdown_async().await.unwrap();

        // 3. If database-security.json itself requires decrypting a legacy blob, startup must
        //    NOT defer and must still fail cleanly.
        let legacy_db_pw = crate::secret_store::make_test_electron_v10_blob(
            "secret-db-password",
            "other-machine-keychain-pw",
            iters,
        );
        std::fs::write(
            tmp.path().join("database-security.json"),
            json!({
                "metadata": {
                    "enabled": true,
                    "passwordStorage": "safeStorage",
                    "wrappedPassword": legacy_db_pw
                }
            })
            .to_string(),
        )
        .unwrap();

        let err = sup
            .start_blocking(CoreStartOptions {
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap_err();
        assert!(
            err.contains("migration failed") && err.contains("rolled back"),
            "expected migration failure for encrypted DB security, got: {err}"
        );
    }
}
