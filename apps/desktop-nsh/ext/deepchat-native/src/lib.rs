mod host_callbacks;
mod media_cache;
mod sandbox_http;
mod secret_store;
mod stream_coalescer;
mod supervisor;

use crate::media_cache::{default_user_data_dir, resolve_media_uri};
use crate::secret_store::{inspect_migration_status, run_atomic_migration};
use crate::supervisor::{CoreStartOptions, CoreSupervisor};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use nsh_core::prelude::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const UI_PREFS_FILENAME: &str = "nsh-ui-prefs.json";
const MAX_UI_PREFS_BYTES: usize = 2 * 1024 * 1024;
const MAX_GRANTED_FILE_BYTES: usize = 25 * 1024 * 1024;

fn shared_supervisor() -> &'static Arc<CoreSupervisor> {
    static INSTANCE: OnceLock<Arc<CoreSupervisor>> = OnceLock::new();
    INSTANCE.get_or_init(|| Arc::new(CoreSupervisor::new()))
}

fn granted_read_paths() -> &'static Mutex<HashSet<PathBuf>> {
    static INSTANCE: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    INSTANCE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn granted_write_paths() -> &'static Mutex<HashSet<PathBuf>> {
    static INSTANCE: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    INSTANCE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn ui_prefs_write_lock() -> &'static Mutex<()> {
    static INSTANCE: OnceLock<Mutex<()>> = OnceLock::new();
    INSTANCE.get_or_init(|| Mutex::new(()))
}

fn next_temp_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn resolve_user_data_root(user_data_path: Option<String>) -> PathBuf {
    user_data_path
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_user_data_dir)
}

fn normalize_granted_read_path(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path).map_err(|e| format!("failed to resolve file path: {e}"))
}

fn normalize_granted_write_path(path: &Path) -> Result<PathBuf, String> {
    let file_name = path
        .file_name()
        .ok_or_else(|| "save path must include a file name".to_string())?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "save path must include a parent directory".to_string())?;
    let resolved_parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    Ok(resolved_parent.join(file_name))
}

fn record_granted_read_path(path: &Path) {
    if let Ok(canon) = normalize_granted_read_path(path)
        && let Ok(mut guard) = granted_read_paths().lock()
    {
        guard.insert(canon);
    }
}

fn record_granted_write_path(path: &Path) {
    if let Ok(norm) = normalize_granted_write_path(path)
        && let Ok(mut guard) = granted_write_paths().lock()
    {
        guard.insert(norm);
    }
}

fn read_ui_prefs_at(root: &Path) -> Result<String, String> {
    let path = root.join(UI_PREFS_FILENAME);
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(format!("failed to stat UI prefs: {e}")),
    };
    if !meta.is_file() {
        return Err("UI prefs path is not a file".into());
    }
    if meta.len() as usize > MAX_UI_PREFS_BYTES {
        return Err("UI prefs file exceeds size limit".into());
    }
    std::fs::read_to_string(&path).map_err(|e| format!("failed to read UI prefs: {e}"))
}

fn write_ui_prefs_at(root: &Path, content: &str) -> Result<(), String> {
    if content.len() > MAX_UI_PREFS_BYTES {
        return Err("UI prefs payload exceeds size limit".into());
    }
    let parsed: serde_json::Value =
        serde_json::from_str(content).map_err(|e| format!("invalid UI prefs JSON: {e}"))?;
    if !parsed.is_object() {
        return Err("UI prefs JSON must be an object".into());
    }
    let _guard = ui_prefs_write_lock()
        .lock()
        .map_err(|_| "UI prefs lock poisoned".to_string())?;
    std::fs::create_dir_all(root).map_err(|e| format!("failed to create user data dir: {e}"))?;
    let target = root.join(UI_PREFS_FILENAME);
    let tmp = root.join(format!(
        "{UI_PREFS_FILENAME}.tmp.{}.{}",
        std::process::id(),
        next_temp_seq()
    ));
    std::fs::write(&tmp, content.as_bytes())
        .map_err(|e| format!("failed to write temporary UI prefs: {e}"))?;
    if let Err(rename_err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&target);
        if let Err(retry_err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "failed to commit UI prefs: {rename_err}; retry: {retry_err}"
            ));
        }
    }
    Ok(())
}

fn read_granted_file_blocking(path: &str, encoding: Option<&str>) -> Result<String, String> {
    let canon = normalize_granted_read_path(Path::new(path))?;
    let is_granted = granted_read_paths()
        .lock()
        .map_err(|_| "granted read path registry lock poisoned".to_string())?
        .contains(&canon);
    if !is_granted {
        return Err("file path was not granted by a user open dialog".into());
    }
    let meta = std::fs::metadata(&canon).map_err(|e| format!("failed to stat file: {e}"))?;
    if !meta.is_file() {
        return Err("granted path is not a regular file".into());
    }
    if meta.len() as usize > MAX_GRANTED_FILE_BYTES {
        return Err("file exceeds maximum allowed size (25 MB)".into());
    }
    let bytes = std::fs::read(&canon).map_err(|e| format!("failed to read file: {e}"))?;
    match encoding.unwrap_or("utf8") {
        "base64" => Ok(BASE64.encode(bytes)),
        "utf8" | "utf-8" => {
            String::from_utf8(bytes).map_err(|e| format!("file is not valid UTF-8: {e}"))
        }
        other => Err(format!("unsupported encoding: {other}")),
    }
}

fn write_granted_file_blocking(path: &str, content: &str) -> Result<(), String> {
    if content.len() > MAX_GRANTED_FILE_BYTES {
        return Err("content exceeds maximum allowed size (25 MB)".into());
    }
    let norm = normalize_granted_write_path(Path::new(path))?;
    let is_granted = granted_write_paths()
        .lock()
        .map_err(|_| "granted write path registry lock poisoned".to_string())?
        .contains(&norm);
    if !is_granted {
        return Err("file path was not granted by a user save dialog".into());
    }
    std::fs::write(&norm, content.as_bytes()).map_err(|e| format!("failed to write file: {e}"))
}

/// DeepChat thin native bridge connecting NSH TSX to Headless Core, native sandbox HTTP,
/// Electron-compatible secret migration, and local media resolution.
#[native_module("deepchat-native")]
fn native(registry: &mut Registry) {
    registry
        .module::<CoreBridge>()
        .module::<SandboxServer>()
        .module::<MediaBridge>()
        .module::<SecretMigration>();
}

/// Manages the Headless Core child process, authenticated local IPC bus, and coalesced event stream.
#[module]
pub struct CoreBridge;

#[module]
impl CoreBridge {
    /// Starts Headless Core if not already running and returns the JSON status snapshot.
    pub async fn start(options_json: String) -> Result<String, String> {
        let opts: CoreStartOptions = if options_json.trim().is_empty() {
            CoreStartOptions::default()
        } else {
            serde_json::from_str(&options_json)
                .map_err(|e| format!("invalid CoreBridge.start options JSON: {e}"))?
        };
        let sup = Arc::clone(shared_supervisor());
        let val = background(async move {
            tokio::task::spawn_blocking(move || sup.start_blocking(opts))
                .await
                .map_err(|e| format!("supervisor join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background start error: {e}"))??;
        serde_json::to_string(&val).map_err(|e| e.to_string())
    }

    /// Invokes a typed DeepChat route on Headless Core and resolves with JSON output.
    pub async fn invoke(
        route: String,
        input_json: String,
        window_id: Option<i32>,
    ) -> Result<String, String> {
        let sup = Arc::clone(shared_supervisor());
        background(async move { sup.invoke(route, input_json, window_id).await })
            .await
            .map_err(|e| format!("background invoke error: {e}"))?
    }

    /// Subscribes to coalesced Headless Core events (`chat.stream.updated`, `terminal.data`, etc.).
    pub fn on_event(#[args(eventJson)] listener: Callback<String>, _cx: &mut ModuleCx) -> Stop {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let sup = Arc::clone(shared_supervisor());
        let id = sup.add_event_listener(Arc::new(move |json| {
            let _ = tx.send(json);
        }));
        let task = spawn(async move {
            while let Some(json) = rx.recv().await {
                listener.post(json);
            }
        });
        Stop::new(move || {
            sup.remove_event_listener(id);
            drop(task);
        })
    }

    /// Subscribes to reverse host callbacks that require UI handling (e.g. database unlock prompt).
    pub fn on_host_request(
        #[args(requestJson)] listener: Callback<String>,
        _cx: &mut ModuleCx,
    ) -> Stop {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let sup = Arc::clone(shared_supervisor());
        let id = sup.add_host_request_listener(Arc::new(move |json| {
            let _ = tx.send(json);
        }));
        let task = spawn(async move {
            while let Some(json) = rx.recv().await {
                listener.post(json);
            }
        });
        Stop::new(move || {
            sup.remove_host_request_listener(id);
            drop(task);
        })
    }

    /// Replies to a reverse host callback emitted via `onHostRequest`.
    pub fn reply_host_request(id: String, ok: bool, payload_json: String) -> Result<(), String> {
        shared_supervisor().reply_host_request(id, ok, payload_json)
    }

    /// Forwards an OS power lifecycle event (`suspend`, `resume`, `unlock-screen`) to Headless Core.
    pub fn send_power_event(event: String) -> Result<(), String> {
        shared_supervisor().send_power_event(event)
    }

    /// Returns the current Headless Core supervisor status snapshot as JSON.
    pub fn status() -> String {
        shared_supervisor().status().to_json().to_string()
    }

    /// Returns the host CPU architecture in Node.js `process.arch` format (`arm64`, `x64`, `ia32`).
    pub fn arch() -> String {
        match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            "x86" => "ia32",
            other => other,
        }
        .to_string()
    }

    /// Shows a native OS open file/folder dialog and returns `{ canceled, filePaths }` JSON.
    pub async fn show_open_dialog(options_json: String) -> Result<String, String> {
        let params: serde_json::Value = if options_json.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&options_json)
                .map_err(|e| format!("invalid open dialog options JSON: {e}"))?
        };
        let val = background(async move {
            tokio::task::spawn_blocking(move || {
                match host_callbacks::try_handle_native_host_callback(
                    "dialog.showOpenDialog",
                    &params,
                    None,
                ) {
                    Some(res) => res,
                    None => Ok(serde_json::json!({ "canceled": true, "filePaths": [] })),
                }
            })
            .await
            .map_err(|e| format!("open dialog join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background open dialog error: {e}"))??;
        if !val
            .get("canceled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true)
            && let Some(paths) = val.get("filePaths").and_then(serde_json::Value::as_array)
        {
            for p in paths.iter().filter_map(serde_json::Value::as_str) {
                record_granted_read_path(Path::new(p));
            }
        }
        serde_json::to_string(&val).map_err(|e| e.to_string())
    }

    /// Shows a native OS save file dialog and returns `{ canceled, filePath }` JSON.
    pub async fn show_save_dialog(options_json: String) -> Result<String, String> {
        let params: serde_json::Value = if options_json.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&options_json)
                .map_err(|e| format!("invalid save dialog options JSON: {e}"))?
        };
        let val = background(async move {
            tokio::task::spawn_blocking(move || {
                match host_callbacks::try_handle_native_host_callback(
                    "dialog.showSaveDialog",
                    &params,
                    None,
                ) {
                    Some(res) => res,
                    None => Ok(serde_json::json!({ "canceled": true })),
                }
            })
            .await
            .map_err(|e| format!("save dialog join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background save dialog error: {e}"))??;
        if !val
            .get("canceled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true)
            && let Some(path) = val.get("filePath").and_then(serde_json::Value::as_str)
        {
            record_granted_write_path(Path::new(path));
        }
        serde_json::to_string(&val).map_err(|e| e.to_string())
    }

    /// Reads profile-scoped NSH UI preferences (`nsh-ui-prefs.json`) from `userData`.
    /// Returns an empty string when the file does not yet exist.
    pub fn read_ui_prefs(user_data_path: Option<String>) -> Result<String, String> {
        let root = resolve_user_data_root(user_data_path);
        read_ui_prefs_at(&root)
    }

    /// Atomically writes profile-scoped NSH UI preferences (`nsh-ui-prefs.json`) inside `userData`.
    pub fn write_ui_prefs(content: String, user_data_path: Option<String>) -> Result<(), String> {
        let root = resolve_user_data_root(user_data_path);
        write_ui_prefs_at(&root, &content)
    }

    /// Reads a file previously selected by the user through `showOpenDialog`.
    pub async fn read_granted_file(
        path: String,
        encoding: Option<String>,
    ) -> Result<String, String> {
        background(async move {
            tokio::task::spawn_blocking(move || {
                read_granted_file_blocking(&path, encoding.as_deref())
            })
            .await
            .map_err(|e| format!("read granted file join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background read granted file error: {e}"))?
    }

    /// Writes UTF-8 content to a file path previously chosen by the user through `showSaveDialog`.
    pub async fn write_granted_file(path: String, content: String) -> Result<(), String> {
        background(async move {
            tokio::task::spawn_blocking(move || write_granted_file_blocking(&path, &content))
                .await
                .map_err(|e| format!("write granted file join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background write granted file error: {e}"))?
    }

    /// Gracefully shuts down the native Rust core and tears down any on-demand stdio MCP processes.
    pub async fn shutdown() -> Result<(), String> {
        let sup = Arc::clone(shared_supervisor());
        background(async move { sup.shutdown_async().await })
            .await
            .map_err(|e| format!("background shutdown error: {e}"))?
    }
}

/// Manages the isolated-origin `127.0.0.1:0` loopback HTTP sandbox for MCP Apps and HTML previews.
#[module]
pub struct SandboxServer;

#[module]
impl SandboxServer {
    /// Returns the loopback origin (`http://127.0.0.1:<port>`) for isolated WebView previews.
    pub fn origin() -> Result<String, String> {
        Ok(shared_supervisor().ensure_sandbox()?.origin().to_string())
    }

    /// Registers a sandboxed HTML string or directory view with an unpredictable per-view token.
    pub fn register_view(
        view_id: String,
        mode: String,
        content_or_dir: String,
        csp: Option<String>,
    ) -> Result<String, String> {
        let server = shared_supervisor().ensure_sandbox()?;
        let res = server.register_view(view_id, &mode, content_or_dir, csp)?;
        serde_json::to_string(&res).map_err(|e| e.to_string())
    }

    /// Unregisters a previously registered sandbox view and revokes its access token.
    pub fn unregister_view(view_id: String) -> Result<(), String> {
        shared_supervisor()
            .ensure_sandbox()?
            .unregister_view(&view_id)
    }
}

/// Resolves DeepChat `userData` paths and validates local media cache URIs.
#[module]
pub struct MediaBridge;

#[module]
impl MediaBridge {
    /// Returns the Electron-aligned DeepChat `userData` directory path on this OS.
    pub fn default_user_data_dir() -> String {
        default_user_data_dir().display().to_string()
    }

    /// Safely resolves an `imgcache://` or `deepcdn://` URI into a verified local file path.
    pub fn resolve_image_path(
        uri: String,
        user_data_path: Option<String>,
    ) -> Result<String, String> {
        let root = user_data_path
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_user_data_dir);
        let resolved = resolve_media_uri(&uri, &root)?;
        Ok(resolved.display().to_string())
    }
}

/// Inspects and atomically migrates Electron `safeStorage` secrets to NSH native keyring (`dcn1`).
#[module]
pub struct SecretMigration;

#[module]
impl SecretMigration {
    /// Inspects legacy Electron ciphertexts vs migrated `dcn1` blobs without exposing secrets.
    pub fn inspect_status(user_data_path: Option<String>) -> Result<String, String> {
        let root = user_data_path
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_user_data_dir);
        let status = inspect_migration_status(&root)?;
        serde_json::to_string(&status).map_err(|e| e.to_string())
    }

    /// Runs journaled atomic migration with automatic backup rollback on error.
    pub fn run_migration(
        user_data_path: Option<String>,
        legacy_passphrase: Option<String>,
    ) -> Result<String, String> {
        let root = user_data_path
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_user_data_dir);
        let result = run_atomic_migration(&root, legacy_passphrase)?;
        serde_json::to_string(&result).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_prefs_round_trip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_ui_prefs_at(dir.path()).unwrap(), "");

        let payload = r#"{"sidebarGroupMode":"date","newThreadDrafts":{"__new__::deepchat":{"text":"hello","attachments":[],"inlineItems":[]}}}"#;
        write_ui_prefs_at(dir.path(), payload).unwrap();
        assert_eq!(read_ui_prefs_at(dir.path()).unwrap(), payload);

        // Non-object JSON must be rejected.
        assert!(write_ui_prefs_at(dir.path(), "[1,2,3]").is_err());
        assert!(write_ui_prefs_at(dir.path(), "not-json").is_err());
    }

    #[test]
    fn granted_files_enforce_dialog_grants() {
        let dir = tempfile::tempdir().unwrap();
        let read_target = dir.path().join("prompts.json");
        std::fs::write(&read_target, r#"[{"name":"hi"}]"#).unwrap();

        // Reading without a dialog grant must fail.
        assert!(read_granted_file_blocking(read_target.to_str().unwrap(), Some("utf8")).is_err());

        record_granted_read_path(&read_target);
        assert_eq!(
            read_granted_file_blocking(read_target.to_str().unwrap(), Some("utf8")).unwrap(),
            r#"[{"name":"hi"}]"#
        );
        assert_eq!(
            read_granted_file_blocking(read_target.to_str().unwrap(), Some("base64")).unwrap(),
            BASE64.encode(br#"[{"name":"hi"}]"#)
        );

        let write_target = dir.path().join("export.md");
        // Writing without a dialog grant must fail.
        assert!(write_granted_file_blocking(write_target.to_str().unwrap(), "# Export").is_err());

        record_granted_write_path(&write_target);
        write_granted_file_blocking(write_target.to_str().unwrap(), "# Export").unwrap();
        assert_eq!(std::fs::read_to_string(&write_target).unwrap(), "# Export");
    }
}
