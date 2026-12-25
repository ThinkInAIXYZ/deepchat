use deepchat_core::DeepChatCore;
use deepchat_infra::InfraServices;
use deepchat_infra::pty::TerminalEvent;
use deepchat_infra::search::search_workspace_nodes;
use deepchat_infra::watcher::{WatchRequest, WatcherEventType, WatcherNotification};
use deepchat_storage::StorageRuntime;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const WATCH_IGNORED_DIRS: &[&str] = &[
    "node_modules",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
    ".cache",
    "coverage",
    ".next",
    ".nuxt",
    "out",
    ".turbo",
    ".git",
];

pub type RouterEventDispatch = Arc<dyn Fn(Value) + Send + Sync + 'static>;

/// Strangler Router intercepting routes migrated to Rust before they reach Node Headless Core.
/// NSH TSX callers invoke routes identically via `CoreBridge.invoke` and receive identical events.
pub struct StranglerRouter {
    infra: Arc<InfraServices>,
    storage: Arc<StorageRuntime>,
    core: Option<Arc<DeepChatCore>>,
    active_workspace_watches: Mutex<HashMap<String, usize>>,
}

impl StranglerRouter {
    pub fn new(
        user_data_dir: PathBuf,
        master_key: Option<[u8; 32]>,
        storage: Arc<StorageRuntime>,
        dispatch_event: RouterEventDispatch,
    ) -> Self {
        let seq = Arc::new(AtomicU64::new(1_000_000));

        let term_seq = Arc::clone(&seq);
        let term_dispatch = Arc::clone(&dispatch_event);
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
                    "payload": {
                        "terminalId": terminal_id,
                        "offset": offset,
                        "data": data,
                    },
                    "targetWindowId": window_id,
                }),
                TerminalEvent::Exit {
                    window_id,
                    terminal_id,
                    exit_code,
                    signal,
                } => {
                    let mut payload = json!({
                        "terminalId": terminal_id,
                        "exitCode": exit_code,
                    });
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
            term_dispatch(frame);
        });

        let watch_seq = Arc::clone(&seq);
        let watch_dispatch = Arc::clone(&dispatch_event);
        let watcher_sink = Arc::new(move |notif: WatcherNotification| {
            let next_seq = watch_seq.fetch_add(1, Ordering::SeqCst);
            match notif {
                WatcherNotification::Batch { batch } => {
                    // Only emit UI workspace.invalidated events for watches owned by StranglerRouter.
                    if !batch.watch_id.starts_with("rs_ws_") {
                        return;
                    }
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
                    watch_dispatch(json!({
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
                    if !status.watch_id.starts_with("rs_ws_") {
                        return;
                    }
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
                    watch_dispatch(json!({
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
            user_data_dir,
            master_key,
            terminal_sink,
            watcher_sink,
        ));
        let core_seq = Arc::clone(&seq);
        let core_dispatch = Arc::clone(&dispatch_event);
        let core = match DeepChatCore::new(
            Arc::clone(&storage),
            Arc::clone(&infra),
            master_key,
            None,
            env!("CARGO_PKG_VERSION").to_string(),
            Arc::new(move |name, payload| {
                let next_seq = core_seq.fetch_add(1, Ordering::SeqCst);
                core_dispatch(json!({
                    "type": "event",
                    "seq": next_seq,
                    "channel": "deepchat:event",
                    "name": name,
                    "payload": payload,
                }));
            }),
        ) {
            Ok(c) => Some(Arc::new(c)),
            Err(err) => {
                eprintln!("[StranglerRouter] DeepChatCore init failed: {err}");
                None
            }
        };
        Self {
            infra,
            storage,
            core,
            active_workspace_watches: Mutex::new(HashMap::new()),
        }
    }

    pub fn infra(&self) -> Arc<InfraServices> {
        Arc::clone(&self.infra)
    }

    #[allow(dead_code)]
    pub fn storage(&self) -> Arc<StorageRuntime> {
        Arc::clone(&self.storage)
    }

    #[allow(dead_code)]
    pub fn core(&self) -> Option<Arc<DeepChatCore>> {
        self.core.as_ref().map(Arc::clone)
    }

    pub fn shutdown(&self) {
        if let Some(core) = &self.core {
            core.shutdown();
        }
        self.infra.shutdown();
        self.storage.shutdown();
    }

    /// Returns `Some(result)` when `route` has been migrated to Rust (Wave 1),
    /// or `None` to forward transparently to Node Headless Core.
    pub async fn try_handle<F, Fut>(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
        invoke_node: F,
    ) -> Option<Result<Value, String>>
    where
        F: FnOnce(String, Value) -> Fut,
        Fut: Future<Output = Result<Value, String>>,
    {
        match route {
            "terminal.attach" => Some(
                self.handle_terminal_open(input, window_id, false, invoke_node)
                    .await,
            ),
            "terminal.restart" => Some(
                self.handle_terminal_open(input, window_id, true, invoke_node)
                    .await,
            ),
            "terminal.input" => Some(self.handle_terminal_input(input, window_id)),
            "terminal.resize" => Some(self.handle_terminal_resize(input, window_id)),
            "terminal.kill" => Some(self.handle_terminal_kill(input, window_id)),
            "workspace.watch" => Some(self.handle_workspace_watch(input)),
            "workspace.unwatch" => Some(self.handle_workspace_unwatch(input)),
            "workspace.searchFiles" => Some(self.handle_workspace_search(input).await),
            "ocr.getRuntimeStatus" => Some(Ok(self.infra.ocr.get_runtime_status())),
            "ocr.clearCache" => Some(
                self.infra
                    .ocr
                    .clear_cache()
                    .map(|cache| json!({ "cache": cache })),
            ),
            "databaseSecurity.getStatus" => {
                Some(Ok(json!({ "status": self.storage.security.get_status() })))
            }
            "databaseSecurity.repairSchema" => Some(
                self.storage
                    .security
                    .repair_main_schema(None)
                    .map(|report| json!({ "report": report })),
            ),
            // === Wave 3–4 (M13–M14): Unified Rust Core ===
            r if is_wave3_or_wave4_native_route(r) => {
                if let Some(core) = &self.core {
                    core.try_handle_wave4_route(r, input, window_id).await
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    async fn handle_terminal_open<F, Fut>(
        &self,
        input: &Value,
        window_id: i32,
        restart: bool,
        invoke_node: F,
    ) -> Result<Value, String>
    where
        F: FnOnce(String, Value) -> Fut,
        Fut: Future<Output = Result<Value, String>>,
    {
        let session_id = input
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "terminal open requires sessionId".to_string())?;
        let cols = input
            .get("cols")
            .and_then(Value::as_u64)
            .ok_or_else(|| "terminal open requires cols".to_string())?
            .clamp(2, 1000) as u16;
        let rows = input
            .get("rows")
            .and_then(Value::as_u64)
            .ok_or_else(|| "terminal open requires rows".to_string())?
            .clamp(1, 500) as u16;

        let mut cwd = input
            .get("draftWorkdir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        if cwd.is_none() {
            // During Wave 1–2 while session catalog still lives in Node, query `sessions.get` for workdir.
            if let Ok(sess) = invoke_node(
                "sessions.get".to_string(),
                json!({ "sessionId": session_id }),
            )
            .await
            {
                cwd = sess
                    .get("session")
                    .and_then(|s| s.get("projectDir").or_else(|| s.get("workdir")))
                    .or_else(|| sess.get("projectDir").or_else(|| sess.get("workdir")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
            }
        }

        let resolved_cwd = cwd.ok_or_else(|| {
            "[terminal:no_workdir] Session has no working directory".to_string()
        })?;

        let terminals = Arc::clone(&self.infra.terminals);
        let sid = session_id.to_string();
        let snap = tokio::task::spawn_blocking(move || {
            if restart {
                terminals.restart(&sid, window_id, &resolved_cwd, cols, rows)
            } else {
                terminals.attach(&sid, window_id, &resolved_cwd, cols, rows)
            }
        })
        .await
        .map_err(|e| format!("terminal task join error: {e}"))??;

        serde_json::to_value(snap).map_err(|e| e.to_string())
    }

    fn handle_terminal_input(&self, input: &Value, window_id: i32) -> Result<Value, String> {
        let terminal_id = input
            .get("terminalId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "terminal.input requires terminalId".to_string())?;
        let data = input
            .get("data")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "terminal.input requires data".to_string())?;
        self.infra.terminals.write(terminal_id, window_id, data)?;
        Ok(json!({ "sent": true }))
    }

    fn handle_terminal_resize(&self, input: &Value, window_id: i32) -> Result<Value, String> {
        let terminal_id = input
            .get("terminalId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "terminal.resize requires terminalId".to_string())?;
        let cols = input
            .get("cols")
            .and_then(Value::as_u64)
            .ok_or_else(|| "terminal.resize requires cols".to_string())?
            .clamp(2, 1000) as u16;
        let rows = input
            .get("rows")
            .and_then(Value::as_u64)
            .ok_or_else(|| "terminal.resize requires rows".to_string())?
            .clamp(1, 500) as u16;
        let resized = self
            .infra
            .terminals
            .resize(terminal_id, window_id, cols, rows)?;
        Ok(json!({ "resized": resized }))
    }

    fn handle_terminal_kill(&self, input: &Value, window_id: i32) -> Result<Value, String> {
        let terminal_id = input
            .get("terminalId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "terminal.kill requires terminalId".to_string())?;
        let killed = self.infra.terminals.kill(terminal_id, window_id)?;
        Ok(json!({ "killed": killed }))
    }

    fn handle_workspace_watch(&self, input: &Value) -> Result<Value, String> {
        let workspace_path = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "workspace.watch requires workspacePath".to_string())?;
        let normalized = normalize_workspace_path(workspace_path);
        let should_start = {
            let mut guard = self
                .active_workspace_watches
                .lock()
                .map_err(|_| "workspace watch lock poisoned")?;
            let count = guard.entry(normalized.clone()).or_insert(0);
            *count += 1;
            *count == 1
        };

        if should_start && Path::new(&normalized).is_dir() {
            let watch_id = format!("rs_ws_content_{normalized}");
            self.infra.watcher.watch(WatchRequest {
                id: watch_id,
                root_path: normalized.clone(),
                purpose: "workspace-content".into(),
                host_kind: "content".into(),
                recursive: true,
                includes: Vec::new(),
                excludes: WATCH_IGNORED_DIRS.iter().map(|s| (*s).to_string()).collect(),
                fallback_mode: Some("snapshot-polling".into()),
            })?;

            let git_dir = Path::new(&normalized).join(".git");
            if git_dir.is_dir() {
                let git_watch_id = format!("rs_ws_git_{normalized}");
                let _ = self.infra.watcher.watch(WatchRequest {
                    id: git_watch_id,
                    root_path: git_dir.to_string_lossy().into_owned(),
                    purpose: "workspace-git".into(),
                    host_kind: "git".into(),
                    recursive: false,
                    includes: Vec::new(),
                    excludes: Vec::new(),
                    fallback_mode: Some("git-metadata-polling".into()),
                });
            }
        }
        Ok(json!({ "watching": true }))
    }

    fn handle_workspace_unwatch(&self, input: &Value) -> Result<Value, String> {
        let workspace_path = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "workspace.unwatch requires workspacePath".to_string())?;
        let normalized = normalize_workspace_path(workspace_path);
        let should_stop = {
            let mut guard = self
                .active_workspace_watches
                .lock()
                .map_err(|_| "workspace watch lock poisoned")?;
            if let Some(count) = guard.get_mut(&normalized) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.remove(&normalized);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if should_stop {
            self.infra
                .watcher
                .unwatch(&format!("rs_ws_content_{normalized}"));
            self.infra
                .watcher
                .unwatch(&format!("rs_ws_git_{normalized}"));
        }
        Ok(json!({ "watching": false }))
    }

    async fn handle_workspace_search(&self, input: &Value) -> Result<Value, String> {
        let workspace_path = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "workspace.searchFiles requires workspacePath".to_string())?
            .to_string();
        let query = input
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let nodes = tokio::task::spawn_blocking(move || search_workspace_nodes(&workspace_path, &query))
            .await
            .map_err(|e| format!("workspace search join error: {e}"))??;
        Ok(json!({ "nodes": nodes }))
    }
}

fn normalize_workspace_path(raw: &str) -> String {
    let path = Path::new(raw);
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn is_wave3_or_wave4_native_route(route: &str) -> bool {
    // Wave 4 prefixes migrated to native/deepchat-core (M14)
    if route.starts_with("cronJobs.")
        || route.starts_with("tools.")
        || route.starts_with("tool.")
        || route.starts_with("approvals.")
        || route.starts_with("toolchains.")
        || route.starts_with("skills.")
        || route.starts_with("skillSync.")
        || route.starts_with("plugins.")
        || route.starts_with("computerUse.")
        || route.starts_with("acpAuth.")
        || route.starts_with("acp.")
        || route.starts_with("cli.")
        || route.starts_with("remoteControl.")
        || route.starts_with("upgrade.")
        || route.starts_with("performance.")
        || route.starts_with("shortcut.")
    {
        return true;
    }
    matches!(
        route,
        "device.sanitizeSvg"
            | "file.getMimeType"
            | "file.isDirectory"
            | "file.readFile"
            | "file.prepareFile"
            | "file.prepareDirectory"
            | "file.writeImageBase64"
            | "file.writeTempBase64"
            | "knowledge.isSupported"
            | "knowledge.getSupportedLanguages"
            | "knowledge.getSeparatorsForLanguage"
            | "knowledge.getSupportedFileExtensions"
            | "knowledge.validateFile"
            | "knowledge.listFiles"
            | "knowledge.addFile"
            | "knowledge.deleteFile"
            | "knowledge.reAddFile"
            | "knowledge.similarityQuery"
            | "knowledge.pauseAllRunningTasks"
            | "knowledge.resumeAllPausedTasks"
            | "nowledgeMem.getConfig"
            | "nowledgeMem.updateConfig"
            | "nowledgeMem.testConnection"
            | "oauth.chatgpt.getStatus"
            | "oauth.chatgpt.startLogin"
            | "oauth.chatgpt.reopenBrowser"
            | "oauth.chatgpt.cancelLogin"
            | "oauth.chatgpt.logout"
            | "oauth.chatgpt.dismissNotice"
            | "oauth.xaiGrok.getStatus"
            | "oauth.xaiGrok.startDeviceLogin"
            | "oauth.xaiGrok.cancelLogin"
            | "oauth.xaiGrok.logout"
            | "oauth.githubCopilot.startLogin"
            | "oauth.githubCopilot.startDeviceFlowLogin"
            | "sync.getBackupStatus"
            | "sync.listBackups"
            | "sync.startBackup"
            | "sync.import"
            | "sync.openFolder"
            | "sync.getCloudConfig"
            | "sync.setCloudConfig"
            | "sync.testCloud"
            | "sync.uploadToCloud"
            | "sync.pullFromCloud"
            | "syncHost.getStatus"
            | "syncHost.setEnabled"
            | "syncHost.createPairingCode"
            | "syncHost.listDevices"
            | "syncHost.revokeDevice"
            | "syncHost.renameDevice"
            | "syncHost.setDeviceWritable"
            | "syncHost.getAudit"
            | "syncHost.publish"
            | "syncPeer.getStatus"
            | "syncPeer.pair"
            | "syncPeer.pull"
            | "syncPeer.cancel"
            | "syncPeer.forget"
            | "syncPeer.setAutomatic"
            | "syncPeer.syncNow"
            | "memory.getHealth"
            | "providers.listPublic"
            | "providers.addPublic"
            | "providers.updatePublic"
            | "providers.setCredential"
            | "models.invoke"
            | "artifacts.describe"
            | "artifacts.read"
            | "artifacts.delete"
            | "workspace.readDirectory"
            | "workspace.expandDirectory"
            | "workspace.readFilePreview"
            | "workspace.writeFile"
            | "workspace.readFileBase64"
            | "workspace.resolveMarkdownLinkedFile"
            | "workspace.getGitStatus"
            | "workspace.getGitDiff"
            | "workspace.register"
            | "workspace.unregister"
    )
}
