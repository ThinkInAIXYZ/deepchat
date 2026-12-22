mod host_callbacks;
mod media_cache;
mod protocol;
mod sandbox_http;
mod secret_store;
mod stream_coalescer;
mod supervisor;

use crate::media_cache::{default_user_data_dir, resolve_media_uri};
use crate::secret_store::{inspect_migration_status, run_atomic_migration};
use crate::supervisor::{CoreStartOptions, CoreSupervisor};
use nsh_core::prelude::*;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

fn shared_supervisor() -> &'static Arc<CoreSupervisor> {
    static INSTANCE: OnceLock<Arc<CoreSupervisor>> = OnceLock::new();
    INSTANCE.get_or_init(|| Arc::new(CoreSupervisor::new()))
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
                match host_callbacks::try_handle_native_host_callback("dialog.showOpenDialog", &params, None) {
                    Some(res) => res,
                    None => Ok(serde_json::json!({ "canceled": true, "filePaths": [] })),
                }
            })
            .await
            .map_err(|e| format!("open dialog join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background open dialog error: {e}"))??;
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
                match host_callbacks::try_handle_native_host_callback("dialog.showSaveDialog", &params, None) {
                    Some(res) => res,
                    None => Ok(serde_json::json!({ "canceled": true })),
                }
            })
            .await
            .map_err(|e| format!("save dialog join error: {e}"))?
        })
        .await
        .map_err(|e| format!("background save dialog error: {e}"))??;
        serde_json::to_string(&val).map_err(|e| e.to_string())
    }

    /// Gracefully shuts down Headless Core and cleans up its local IPC endpoint.
    pub async fn shutdown() -> Result<(), String> {
        let sup = Arc::clone(shared_supervisor());
        background(async move {
            tokio::task::spawn_blocking(move || sup.shutdown_blocking())
                .await
                .map_err(|e| format!("shutdown join error: {e}"))?
        })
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
        shared_supervisor().ensure_sandbox()?.unregister_view(&view_id)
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
    pub fn resolve_image_path(uri: String, user_data_path: Option<String>) -> Result<String, String> {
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
