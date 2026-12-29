use crate::schema::now_ms;
use crate::sessions::CoreEventSink;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ProxySettings {
    pub mode: String,
    pub custom_proxy_url: String,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            mode: "system".to_string(),
            custom_proxy_url: String::new(),
        }
    }
}

/// Host capabilities injected by `apps/desktop-nsh/ext/deepchat-native` (or standalone CLI/tests).
pub trait NativeHostBridge: Send + Sync {
    fn show_open_dialog(&self, params: &Value) -> Result<Value, String>;
    fn show_save_dialog(&self, params: &Value) -> Result<Value, String>;
    fn open_external(&self, url: &str) -> Result<(), String>;
    fn open_path(&self, path: &str) -> Result<(), String>;
    fn reveal_in_folder(&self, path: &str) -> Result<(), String>;
    fn copy_image(&self, path_or_data_url: &str) -> Result<bool, String>;
    fn register_sandbox_view(
        &self,
        view_id: &str,
        mode: &str,
        content_or_dir: &str,
        csp: Option<&str>,
    ) -> Result<Value, String>;
    fn unregister_sandbox_view(&self, view_id: &str) -> Result<(), String>;
    fn request_host_ui(&self, method: &str, params: &Value) -> Result<Value, String>;
}

/// Default bridge for standalone Rust unit tests / headless CLI without NSH GUI host.
pub struct StandaloneHostBridge;

impl NativeHostBridge for StandaloneHostBridge {
    fn show_open_dialog(&self, _params: &Value) -> Result<Value, String> {
        Ok(json!({ "canceled": true, "filePaths": [] }))
    }

    fn show_save_dialog(&self, _params: &Value) -> Result<Value, String> {
        Ok(json!({ "canceled": true }))
    }

    fn open_external(&self, url: &str) -> Result<(), String> {
        if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:")) {
            return Err("disallowed external URL scheme".into());
        }
        open_os_target(url)
    }

    fn open_path(&self, path: &str) -> Result<(), String> {
        open_os_target(path)
    }

    fn reveal_in_folder(&self, path: &str) -> Result<(), String> {
        reveal_os_target(path)
    }

    fn copy_image(&self, _path_or_data_url: &str) -> Result<bool, String> {
        Ok(false)
    }

    fn register_sandbox_view(
        &self,
        view_id: &str,
        _mode: &str,
        _content_or_dir: &str,
        _csp: Option<&str>,
    ) -> Result<Value, String> {
        Ok(json!({
            "origin": "http://127.0.0.1:0",
            "url": format!("http://127.0.0.1:0/view/{view_id}/standalone/index.html"),
            "token": "standalone"
        }))
    }

    fn unregister_sandbox_view(&self, _view_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn request_host_ui(&self, method: &str, _params: &Value) -> Result<Value, String> {
        Err(format!("interactive host UI unavailable for {method}"))
    }
}

pub fn open_os_target(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let status = Command::new("/usr/bin/open")
        .arg(target)
        .status()
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "windows")]
    let status = Command::new("cmd")
        .args(["/C", "start", "", target])
        .status()
        .map_err(|e| e.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = Command::new("xdg-open")
        .arg(target)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("failed opening target: {target}"))
    }
}

pub fn reveal_os_target(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let status = Command::new("/usr/bin/open")
        .args(["-R", target])
        .status()
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "windows")]
    let status = Command::new("explorer")
        .arg(format!("/select,{target}"))
        .status()
        .map_err(|e| e.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = {
        let dir = std::path::Path::new(target)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| target.to_string());
        Command::new("xdg-open")
            .arg(dir)
            .status()
            .map_err(|e| e.to_string())?
    };
    if status.success() {
        Ok(())
    } else {
        Err(format!("failed revealing target: {target}"))
    }
}

/// Shared runtime context injected into all DeepChat Rust domain services.
pub struct CoreRuntimeContext {
    pub user_data_dir: PathBuf,
    pub app_path: PathBuf,
    pub resources_path: PathBuf,
    pub app_version: String,
    pub master_key: Option<[u8; 32]>,
    pub events: CoreEventSink,
    pub host: Arc<dyn NativeHostBridge>,
    proxy: RwLock<ProxySettings>,
}

impl CoreRuntimeContext {
    pub fn new(
        user_data_dir: PathBuf,
        app_path: PathBuf,
        resources_path: PathBuf,
        app_version: String,
        master_key: Option<[u8; 32]>,
        events: CoreEventSink,
        host: Arc<dyn NativeHostBridge>,
    ) -> Self {
        Self {
            user_data_dir,
            app_path,
            resources_path,
            app_version,
            master_key,
            events,
            host,
            proxy: RwLock::new(ProxySettings::default()),
        }
    }

    pub fn emit(&self, name: &str, payload: Value) {
        (self.events)(name.to_string(), payload);
    }

    pub fn proxy_settings(&self) -> ProxySettings {
        self.proxy
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    // A proxy is an HTTP(S) authority. Validate the raw input before URL
    // normalization can erase an empty port, a path, or extra slashes.
    pub fn valid_proxy_url(value: &str) -> bool {
        let Some(raw) = value
            .strip_prefix("http://")
            .or_else(|| value.strip_prefix("https://"))
        else {
            return false;
        };
        let authority = raw.strip_suffix('/').unwrap_or(raw);
        if authority.starts_with('@')
            || authority.contains(['/', '?', '#', '\\'])
            || authority.contains(|c: char| c.is_whitespace() || c.is_control())
        {
            return false;
        }
        let host_port = authority.rsplit('@').next().unwrap_or_default();
        if host_port.ends_with(':') {
            return false;
        }
        let Ok(parsed) = url::Url::parse(value) else {
            return false;
        };
        if !parsed.has_host() || parsed.port() == Some(0) {
            return false;
        }
        if host_port.starts_with('[') {
            return matches!(parsed.host(), Some(url::Host::Ipv6(_)));
        }
        let host = host_port.split(':').next().unwrap_or_default();
        host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    }

    pub fn set_proxy(&self, mode: Option<&str>, custom_proxy_url: Option<&str>) {
        if let Ok(mut g) = self.proxy.write() {
            if let Some(m) = mode {
                g.mode = m.to_string();
            }
            if let Some(u) = custom_proxy_url {
                // An invalid legacy value remains editable in settings.
                g.custom_proxy_url = if Self::valid_proxy_url(u) {
                    u.into()
                } else {
                    String::new()
                };
            }
        }
    }

    /// Builds a `reqwest::Client` honoring the active DeepChat proxy settings (`system` / `none` / `custom`).
    pub fn http_client(&self, timeout_secs: u64) -> reqwest::Client {
        self.http_client_builder(timeout_secs)
            .build()
            .unwrap_or_default()
    }

    pub(crate) fn http_client_builder(&self, timeout_secs: u64) -> reqwest::ClientBuilder {
        let cfg = self.proxy_settings();
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(timeout_secs));
        match cfg.mode.as_str() {
            "none" => {
                builder = builder.no_proxy();
            }
            "custom" => {
                let trimmed = cfg.custom_proxy_url.trim();
                if !trimmed.is_empty() {
                    if let Ok(proxy) = reqwest::Proxy::all(trimmed) {
                        builder = builder.proxy(proxy);
                    }
                }
            }
            _ => {
                // "system": reqwest respects HTTP_PROXY / HTTPS_PROXY / ALL_PROXY env vars
            }
        }
        builder
    }

    /// Resolves a bundled asset path (e.g. `model-db/providers.json`, `skills`, `acp-registry/registry.json`,
    /// `runtime-versions.json`) across packaged bundle resources, app root, and development repo root.
    pub fn resolve_resource(&self, rel: &str) -> Option<PathBuf> {
        let mut candidates = vec![
            self.resources_path.join(rel),
            self.resources_path.join("resources").join(rel),
            self.resources_path.join("core").join("resources").join(rel),
            self.app_path.join("resources").join(rel),
            self.app_path.join(rel),
        ];
        if let Some(parent) = self.app_path.parent() {
            candidates.push(parent.join("resources").join(rel));
            candidates.push(parent.join(rel));
            if let Some(grand) = parent.parent() {
                candidates.push(grand.join("resources").join(rel));
                candidates.push(grand.join(rel));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("resources").join(rel));
            candidates.push(cwd.join(rel));
        }
        candidates.into_iter().find(|p| p.exists())
    }

    pub fn record_settings_activity(
        &self,
        conn: &Connection,
        category: &str,
        action: &str,
        target_type: &str,
        target_id: Option<&str>,
        target_label: &str,
        summary_key: &str,
        summary_params: Value,
    ) {
        let id = uuid::Uuid::new_v4().to_string();
        let _ = conn.execute(
            "INSERT INTO settings_activity (id, category, action, target_type, target_id, target_label, route_name, route_params_json, summary_key, summary_params_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, '{}', ?7, ?8, ?9)",
            params![
                id,
                category,
                action,
                target_type,
                target_id,
                target_label,
                summary_key,
                summary_params.to_string(),
                now_ms(),
            ],
        );
    }
}
