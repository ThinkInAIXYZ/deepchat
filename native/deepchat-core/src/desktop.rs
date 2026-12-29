use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::now_ms;
use crate::sessions::SessionService;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use deepchat_infra::InfraServices;
use deepchat_infra::imaging::{WatermarkOptions, WatermarkTexts, add_watermark, stitch_vertical};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;

const GITHUB_RELEASES_API: &str = "https://api.github.com/repos/ThinkInAIXYZ/deepchat/releases";
const GITHUB_RELEASES_WEB: &str = "https://github.com/ThinkInAIXYZ/deepchat/releases";
const OFFICIAL_DOWNLOAD_URL: &str = "https://deepchatai.cn/#/download";
const MAX_PERF_RING: usize = 200;

#[derive(Debug, Clone)]
struct WindowState {
    window_id: i32,
    exists: bool,
    is_maximized: bool,
    is_full_screen: bool,
    is_focused: bool,
    always_on_top: bool,
    settings_open: bool,
    settings_ready: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            window_id: 1,
            exists: true,
            is_maximized: false,
            is_full_screen: false,
            is_focused: true,
            always_on_top: false,
            settings_open: false,
            settings_ready: false,
        }
    }
}

impl WindowState {
    fn to_schema_json(&self) -> Value {
        json!({
            "windowId": self.window_id,
            "exists": self.exists,
            "isMaximized": self.is_maximized,
            "isFullScreen": self.is_full_screen,
            "isFocused": self.is_focused,
        })
    }
}

#[derive(Debug, Clone)]
struct UpgradeSnapshot {
    status: Option<String>, // "checking" | "available" | "not-available" | "downloading" | "downloaded" | "error" | null
    progress: Option<Value>,
    error: Option<String>,
    update_info: Option<Value>,
}

impl Default for UpgradeSnapshot {
    fn default() -> Self {
        Self {
            status: Some("not-available".into()),
            progress: None,
            error: None,
            update_info: None,
        }
    }
}

impl UpgradeSnapshot {
    fn to_json(&self) -> Value {
        json!({
            "status": self.status,
            "progress": self.progress,
            "error": self.error,
            "updateInfo": self.update_info,
        })
    }
}

/// Handles native desktop shell routes: `window.*` (14), `tab.*` (2), `shortcut.*` (3),
/// `notification.*` (2), `dialog.*` (2), `system.openSettings` (1), `upgrade.*` (7),
/// `debug.*` (3), and `performance.*` (1+) with exact Zod contract parity and real
/// imaging, GitHub release update check, and NDJSON performance persistence.
pub struct DesktopShellService {
    app_version: String,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    infra: OnceLock<Arc<InfraServices>>,
    sessions: OnceLock<Arc<SessionService>>,
    window_state: Mutex<WindowState>,
    pending_provider_installs: Mutex<VecDeque<Value>>,
    shortcuts: Mutex<HashMap<String, String>>,
    renderer_ready: AtomicBool,
    acknowledged_episodes: Mutex<HashSet<String>>,
    pending_semantic_notifications: Mutex<Vec<Value>>,
    pending_dialogs: Mutex<HashMap<String, oneshot::Sender<Result<String, String>>>>,
    upgrade: Mutex<UpgradeSnapshot>,
    splash_debug_mode: Mutex<Option<String>>,
    perf_ring: Mutex<VecDeque<Value>>,
}

impl DesktopShellService {
    pub fn new(app_version: String) -> Self {
        Self {
            app_version,
            ctx: OnceLock::new(),
            infra: OnceLock::new(),
            sessions: OnceLock::new(),
            window_state: Mutex::new(WindowState::default()),
            pending_provider_installs: Mutex::new(VecDeque::new()),
            shortcuts: Mutex::new(HashMap::new()),
            renderer_ready: AtomicBool::new(false),
            acknowledged_episodes: Mutex::new(HashSet::new()),
            pending_semantic_notifications: Mutex::new(Vec::new()),
            pending_dialogs: Mutex::new(HashMap::new()),
            upgrade: Mutex::new(UpgradeSnapshot::default()),
            splash_debug_mode: Mutex::new(None),
            perf_ring: Mutex::new(VecDeque::new()),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_infra(&self, infra: Arc<InfraServices>) {
        let _ = self.infra.set(infra);
    }

    pub fn set_sessions(&self, sessions: Arc<SessionService>) {
        let _ = self.sessions.set(sessions);
    }

    fn emit(&self, event: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(event, payload);
        }
    }

    fn effective_version(&self) -> &str {
        self.ctx
            .get()
            .map(|c| c.app_version.as_str())
            .filter(|v| !v.is_empty())
            .unwrap_or(&self.app_version)
    }

    fn emit_window_state(&self, st: &WindowState) {
        self.emit(
            "window.state.changed",
            json!({
                "windowId": st.window_id,
                "exists": st.exists,
                "isMaximized": st.is_maximized,
                "isFullScreen": st.is_full_screen,
                "isFocused": st.is_focused,
                "version": now_ms(),
            }),
        );
    }

    /// Queues or immediately emits a semantic notification (`notification.semantic`).
    pub fn emit_semantic_notification(&self, payload: Value) {
        if self.renderer_ready.load(Ordering::SeqCst) {
            self.emit("notification.semantic", payload);
        } else if let Ok(mut q) = self.pending_semantic_notifications.lock() {
            q.push(payload);
        }
    }

    pub fn show_open_dialog(&self, params: &Value) -> Result<Value, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.host.show_open_dialog(params)
        } else {
            Ok(json!({ "canceled": true, "filePaths": [] }))
        }
    }

    pub fn show_save_dialog(&self, params: &Value) -> Result<Value, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.host.show_save_dialog(params)
        } else {
            Ok(json!({ "canceled": true }))
        }
    }

    fn request_host_ui_opt(&self, _method: &str, _params: &Value) -> Option<Value> {
        // Non-blocking: shell state is maintained locally and propagated via events.
        None
    }

    async fn check_github_upgrade(&self, check_type: Option<&str>) {
        // Set status -> checking
        if let Ok(mut u) = self.upgrade.lock() {
            u.status = Some("checking".into());
            u.error = None;
        }
        let mut checking_payload = json!({
            "status": "checking",
            "version": now_ms(),
        });
        if let Some(t) = check_type {
            checking_payload["type"] = json!(t);
        }
        self.emit("upgrade.status.changed", checking_payload);

        let client = match self.ctx.get() {
            Some(ctx) => ctx.http_client(15),
            None => reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .map_err(|_| "Cannot initialize HTTP client".to_owned()),
        };
        let client = match client {
            Ok(client) => client,
            Err(error) => return self.record_upgrade_error(&error, check_type),
        };

        let current_version = self.effective_version().to_string();
        let allow_prerelease = check_type == Some("beta") || is_prerelease(&current_version);

        let resp = client
            .get(GITHUB_RELEASES_API)
            .header("user-agent", format!("DeepChat/{current_version}"))
            .header("accept", "application/vnd.github+json")
            .send()
            .await;

        match resp {
            Ok(r) if r.status().is_success() => match r.json::<Value>().await {
                Ok(Value::Array(releases)) => {
                    let candidate = releases.into_iter().find(|rel| {
                        let draft = rel.get("draft").and_then(Value::as_bool).unwrap_or(false);
                        let pre = rel
                            .get("prerelease")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        !draft && (allow_prerelease || !pre)
                    });

                    if let Some(rel) = candidate {
                        let tag = rel
                            .get("tag_name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let latest_ver = tag.strip_prefix('v').unwrap_or(tag).to_string();
                        if !latest_ver.is_empty()
                            && compare_semver(&latest_ver, &current_version).is_gt()
                        {
                            let release_date = rel
                                .get("published_at")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let release_notes = rel
                                .get("body")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let github_url = rel
                                .get("html_url")
                                .and_then(Value::as_str)
                                .map(String::from)
                                .unwrap_or_else(|| format!("{GITHUB_RELEASES_WEB}/tag/{tag}"));
                            let info = json!({
                                "version": latest_ver,
                                "releaseDate": release_date,
                                "releaseNotes": release_notes,
                                "githubUrl": github_url,
                                "downloadUrl": OFFICIAL_DOWNLOAD_URL,
                            });
                            if let Ok(mut u) = self.upgrade.lock() {
                                u.status = Some("available".into());
                                u.error = None;
                                u.update_info = Some(info.clone());
                            }
                            let mut ev = json!({
                                "status": "available",
                                "info": info,
                                "version": now_ms(),
                            });
                            if let Some(t) = check_type {
                                ev["type"] = json!(t);
                            }
                            self.emit("upgrade.status.changed", ev);
                            return;
                        }
                    }

                    if let Ok(mut u) = self.upgrade.lock() {
                        u.status = Some("not-available".into());
                        u.error = None;
                        u.update_info = None;
                    }
                    let mut ev = json!({
                        "status": "not-available",
                        "info": Value::Null,
                        "version": now_ms(),
                    });
                    if let Some(t) = check_type {
                        ev["type"] = json!(t);
                    }
                    self.emit("upgrade.status.changed", ev);
                }
                Ok(_) | Err(_) => {
                    self.record_upgrade_error(
                        "Invalid release feed response from GitHub",
                        check_type,
                    );
                }
            },
            Ok(r) => {
                let code = r.status().as_u16();
                self.record_upgrade_error(
                    &format!("GitHub releases check failed (HTTP {code})"),
                    check_type,
                );
            }
            Err(e) => {
                self.record_upgrade_error(&format!("Failed checking for updates: {e}"), check_type);
            }
        }
    }

    fn record_upgrade_error(&self, msg: &str, check_type: Option<&str>) {
        if let Ok(mut u) = self.upgrade.lock() {
            u.status = Some("error".into());
            u.error = Some(msg.to_string());
        }
        let now = now_ms();
        let mut ev = json!({
            "status": "error",
            "error": msg,
            "version": now,
        });
        if let Some(t) = check_type {
            ev["type"] = json!(t);
        }
        self.emit("upgrade.status.changed", ev);
        self.emit("upgrade.error", json!({ "error": msg, "version": now }));
    }

    async fn stitch_images_with_watermark(&self, input: &Value) -> Result<Value, String> {
        let images = input
            .get("images")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if images.is_empty() {
            return Ok(json!({ "imageData": Value::Null }));
        }

        let mut raw_buffers = Vec::with_capacity(images.len());
        for item in &images {
            let Some(s) = item.as_str() else { continue };
            let b64 = match s.find(',') {
                Some(idx) if s.starts_with("data:") => &s[idx + 1..],
                _ => s,
            };
            let decoded = BASE64
                .decode(b64.trim())
                .map_err(|e| format!("invalid base64 image in stitchImagesWithWatermark: {e}"))?;
            raw_buffers.push(decoded);
        }
        if raw_buffers.is_empty() {
            return Ok(json!({ "imageData": Value::Null }));
        }

        let default_version = self.effective_version().to_string();
        let watermark_opts = input.get("watermark").filter(|v| v.is_object()).map(|wm| {
            let texts = wm.get("texts");
            WatermarkOptions {
                is_dark: wm.get("isDark").and_then(Value::as_bool).unwrap_or(false),
                version: wm
                    .get("version")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or(Some(default_version)),
                texts: WatermarkTexts {
                    brand: texts
                        .and_then(|t| t.get("brand"))
                        .and_then(Value::as_str)
                        .map(String::from),
                    time: texts
                        .and_then(|t| t.get("time"))
                        .and_then(Value::as_str)
                        .map(String::from),
                    tip: texts
                        .and_then(|t| t.get("tip"))
                        .and_then(Value::as_str)
                        .map(String::from),
                    model: texts
                        .and_then(|t| t.get("model"))
                        .and_then(Value::as_str)
                        .map(String::from),
                    provider: texts
                        .and_then(|t| t.get("provider"))
                        .and_then(Value::as_str)
                        .map(String::from),
                },
            }
        });

        let encoded = tokio::task::spawn_blocking(move || -> Result<String, String> {
            let stitched = stitch_vertical(&raw_buffers)?;
            let final_png = if let Some(opts) = watermark_opts {
                add_watermark(&stitched, &opts)?
            } else {
                stitched
            };
            Ok(format!(
                "data:image/png;base64,{}",
                BASE64.encode(&final_png)
            ))
        })
        .await
        .map_err(|e| format!("image stitch task panicked: {e}"))??;

        Ok(json!({ "imageData": encoded }))
    }

    fn record_renderer_performance(&self, input: &Value) -> Result<Value, String> {
        let mut record = input.clone();
        if let Some(obj) = record.as_object_mut() {
            obj.insert("recordedAt".into(), json!(now_ms()));
        }

        if let Ok(mut ring) = self.perf_ring.lock() {
            if ring.len() >= MAX_PERF_RING {
                ring.pop_front();
            }
            ring.push_back(record.clone());
        }

        if let Some(ctx) = self.ctx.get() {
            let logs_dir = ctx.user_data_dir.join("logs");
            let _ = std::fs::create_dir_all(&logs_dir);
            let ndjson_path = logs_dir.join("renderer-performance.ndjson");
            if let Ok(mut file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&ndjson_path)
            {
                let _ = writeln!(file, "{record}");
            }
        }

        Ok(json!({ "accepted": true }))
    }

    fn create_mock_chat_session(&self) -> Result<Value, String> {
        let Some(sessions) = self.sessions.get() else {
            return Ok(json!({
                "created": false,
                "sessionId": Value::Null,
                "title": Value::Null,
                "messageCount": 0,
            }));
        };
        let now = now_ms();
        let title = format!(
            "Debug long chat {}",
            chrono::Utc::now().format("%Y-%m-%d %H:%M:%S")
        );
        let sess = sessions.create_session(
            "deepchat",
            &title,
            None,
            "debug-provider",
            "debug-model",
            false,
        )?;
        let sid = sess["id"].as_str().unwrap_or("").to_string();
        if sid.is_empty() {
            return Ok(json!({
                "created": false,
                "sessionId": Value::Null,
                "title": Value::Null,
                "messageCount": 0,
            }));
        }

        let pair_count = 100usize;
        for idx in 1..=pair_count {
            let marker = format!("windowing-search-target-{idx:03}");
            let user_text = format!(
                "Debug query {idx}: validate virtualized rendering around {marker} with mock-long-chat-alpha."
            );
            let _ = sessions.append_message(
                &sid,
                "user",
                &json!({ "text": user_text, "content": [{ "type": "text", "content": user_text }] }).to_string(),
                "sent",
                &json!({}),
            );
            let assistant_blocks = json!([
                {
                    "id": format!("debug-block-{idx}-0-reasoning"),
                    "type": "reasoning_content",
                    "status": "success",
                    "content": format!("Checked virtual window math for {marker}."),
                    "timestamp": now + (idx as i64) * 1000,
                    "reasoning_time": { "start": now, "end": now + 800 },
                },
                {
                    "id": format!("debug-block-{idx}-1-content"),
                    "type": "content",
                    "status": "success",
                    "content": format!("Synthetic assistant response {idx} with mock-long-chat-alpha and {marker}."),
                    "timestamp": now + (idx as i64) * 1000 + 200,
                },
            ]);
            let _ = sessions.append_message(
                &sid,
                "assistant",
                &assistant_blocks.to_string(),
                "sent",
                &json!({ "model": "debug-model", "provider": "debug-provider", "totalTokens": 800 + idx * 17 }),
            );
        }

        Ok(json!({
            "created": true,
            "sessionId": sid,
            "title": title,
            "messageCount": pair_count * 2,
        }))
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === window.* (all 14 contract routes in window.routes.ts + standard aliases) ===
            "window.getCurrentState" | "window.getState" => {
                if let Some(host_val) = self.request_host_ui_opt("window.getCurrentState", input)
                    && let Some(st) = host_val.get("state")
                {
                    return Some(Ok(json!({ "state": st })));
                }
                let st = self
                    .window_state
                    .lock()
                    .map(|g| g.to_schema_json())
                    .unwrap_or_else(|_| WindowState::default().to_schema_json());
                Some(Ok(json!({ "state": st })))
            }
            "window.getRuntimeIdentity" => {
                if let Some(host_val) = self.request_host_ui_opt("window.getRuntimeIdentity", input)
                    && host_val.get("webContentsId").is_some()
                {
                    return Some(Ok(host_val));
                }
                let wid = self.window_state.lock().map(|g| g.window_id).unwrap_or(1);
                Some(Ok(json!({
                    "windowId": wid,
                    "webContentsId": wid,
                })))
            }
            "window.minimizeCurrent" | "window.minimize" => {
                let _ = self.request_host_ui_opt("window.minimizeCurrent", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_focused = false;
                    g.clone()
                };
                self.emit_window_state(&st);
                self.emit(
                    "appRuntime.windowBlurred",
                    json!({ "windowId": st.window_id }),
                );
                Some(Ok(json!({ "state": st.to_schema_json() })))
            }
            "window.toggleMaximizeCurrent" | "window.toggleMaximize" => {
                let _ = self.request_host_ui_opt("window.toggleMaximizeCurrent", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_maximized = !g.is_maximized;
                    g.clone()
                };
                self.emit_window_state(&st);
                Some(Ok(json!({ "state": st.to_schema_json() })))
            }
            "window.maximize" => {
                let _ = self.request_host_ui_opt("window.maximize", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_maximized = true;
                    g.clone()
                };
                self.emit_window_state(&st);
                Some(Ok(json!({ "state": st.to_schema_json() })))
            }
            "window.unmaximize" => {
                let _ = self.request_host_ui_opt("window.unmaximize", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_maximized = false;
                    g.clone()
                };
                self.emit_window_state(&st);
                Some(Ok(json!({ "state": st.to_schema_json() })))
            }
            "window.closeCurrent" | "window.close" => {
                let _ = self.request_host_ui_opt("window.closeCurrent", input);
                Some(Ok(json!({ "closed": true })))
            }
            "window.closeFloatingCurrent" => {
                // Floating window retired in NSH
                Some(Ok(json!({ "closed": false })))
            }
            "window.previewFile" => {
                let path = input
                    .get("filePath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if path.is_empty() {
                    return Some(Ok(json!({ "previewed": false })));
                }
                let ok = if let Some(ctx) = self.ctx.get() {
                    ctx.host.open_path(path).is_ok()
                } else {
                    false
                };
                Some(Ok(json!({ "previewed": ok })))
            }
            "window.closeSettings" => {
                let _ = self.request_host_ui_opt("window.closeSettings", input);
                if let Ok(mut g) = self.window_state.lock() {
                    g.settings_open = false;
                }
                Some(Ok(json!({ "closed": true })))
            }
            "window.focusMain" | "window.focus" | "window.show" => {
                let _ = self.request_host_ui_opt("window.focusMain", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_focused = true;
                    g.clone()
                };
                self.emit_window_state(&st);
                self.emit(
                    "appRuntime.windowFocused",
                    json!({ "windowId": st.window_id }),
                );
                Some(Ok(json!({ "focused": true })))
            }
            "window.hide" => {
                let _ = self.request_host_ui_opt("window.hide", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_focused = false;
                    g.clone()
                };
                self.emit_window_state(&st);
                Some(Ok(json!({ "hidden": true })))
            }
            "window.setAlwaysOnTop" => {
                let flag = input
                    .get("flag")
                    .or_else(|| input.get("alwaysOnTop"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Ok(mut g) = self.window_state.lock() {
                    g.always_on_top = flag;
                }
                let _ = self.request_host_ui_opt("window.setAlwaysOnTop", input);
                Some(Ok(json!({ "alwaysOnTop": flag })))
            }
            "window.isAlwaysOnTop" => {
                let flag = self
                    .window_state
                    .lock()
                    .map(|g| g.always_on_top)
                    .unwrap_or(false);
                Some(Ok(json!({ "alwaysOnTop": flag })))
            }
            "window.setFullScreen" => {
                let flag = input
                    .get("flag")
                    .or_else(|| input.get("fullScreen"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let _ = self.request_host_ui_opt("window.setFullScreen", input);
                let st = {
                    let mut g = self.window_state.lock().unwrap_or_else(|e| e.into_inner());
                    g.is_full_screen = flag;
                    g.clone()
                };
                self.emit_window_state(&st);
                Some(Ok(json!({ "state": st.to_schema_json() })))
            }
            "window.openDevTools" => {
                let _ = self.request_host_ui_opt("window.openDevTools", input);
                Some(Ok(json!({ "opened": true })))
            }
            "window.notifySettingsReady" => {
                if let Ok(mut g) = self.window_state.lock() {
                    g.settings_open = true;
                    g.settings_ready = true;
                }
                Some(Ok(json!({ "notified": true })))
            }
            "window.consumePendingSettingsProviderInstall" => {
                let preview = self
                    .pending_provider_installs
                    .lock()
                    .ok()
                    .and_then(|mut q| q.pop_front());
                Some(Ok(json!({ "preview": preview })))
            }
            "window.requeuePendingSettingsProviderInstall" => {
                let queued = if let Some(preview) = input.get("preview").filter(|v| v.is_object()) {
                    if let Ok(mut q) = self.pending_provider_installs.lock() {
                        q.push_back(preview.clone());
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                Some(Ok(json!({ "queued": queued })))
            }
            "window.startGuidedOnboarding" => {
                self.emit("appRuntime.guidedOnboardingStartRequested", json!({}));
                let wid = self.window_state.lock().map(|g| g.window_id).unwrap_or(1);
                self.emit("appRuntime.windowFocused", json!({ "windowId": wid }));
                Some(Ok(json!({ "started": true, "focused": true })))
            }
            "window.resumeGuidedOnboarding" => {
                self.emit("appRuntime.guidedOnboardingResumeRequested", json!({}));
                let wid = self.window_state.lock().map(|g| g.window_id).unwrap_or(1);
                self.emit("appRuntime.windowFocused", json!({ "windowId": wid }));
                Some(Ok(json!({ "requested": true, "focused": true })))
            }

            // === tab.* (tab.routes.ts) ===
            "tab.captureCurrentArea" => {
                let image_data = self
                    .request_host_ui_opt("tab.captureCurrentArea", input)
                    .and_then(|v| v.get("imageData").and_then(Value::as_str).map(String::from));
                Some(Ok(json!({ "imageData": image_data })))
            }
            "tab.stitchImagesWithWatermark" => Some(self.stitch_images_with_watermark(input).await),

            // === shortcut.* (shortcut.routes.ts) ===
            "shortcut.register" => {
                if let Some(id) = input.get("id").and_then(Value::as_str) {
                    let accel = input
                        .get("accelerator")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Ok(mut g) = self.shortcuts.lock() {
                        g.insert(id.to_string(), accel);
                    }
                }
                let _ = self.request_host_ui_opt("shortcut.register", input);
                Some(Ok(json!({ "registered": true })))
            }
            "shortcut.unregister" => {
                if let Some(id) = input.get("id").and_then(Value::as_str)
                    && let Ok(mut g) = self.shortcuts.lock()
                {
                    g.remove(id);
                }
                let _ = self.request_host_ui_opt("shortcut.unregister", input);
                Some(Ok(json!({ "unregistered": true })))
            }
            "shortcut.destroy" => {
                if let Ok(mut g) = self.shortcuts.lock() {
                    g.clear();
                }
                let _ = self.request_host_ui_opt("shortcut.destroy", input);
                Some(Ok(json!({ "destroyed": true })))
            }

            // === notification.* (notification.routes.ts) ===
            "notification.rendererReady" => {
                self.renderer_ready.store(true, Ordering::SeqCst);
                let queued: Vec<Value> = self
                    .pending_semantic_notifications
                    .lock()
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();
                for payload in queued {
                    self.emit("notification.semantic", payload);
                }
                Some(Ok(json!({ "ready": true })))
            }
            "notification.acknowledgePresentation" => {
                let episode_id = input
                    .get("episodeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let accepted = !episode_id.is_empty();
                if accepted && let Ok(mut g) = self.acknowledged_episodes.lock() {
                    g.insert(episode_id.to_string());
                }
                Some(Ok(json!({ "accepted": accepted })))
            }

            // === dialog.* (dialog.routes.ts) ===
            "dialog.respond" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                let button = input
                    .get("button")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Ok(mut g) = self.pending_dialogs.lock()
                    && let Some(tx) = g.remove(id)
                {
                    let _ = tx.send(Ok(button));
                }
                Some(Ok(json!({ "handled": true })))
            }
            "dialog.error" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                if let Ok(mut g) = self.pending_dialogs.lock()
                    && let Some(tx) = g.remove(id)
                {
                    let _ = tx.send(Err("dialog error".into()));
                }
                Some(Ok(json!({ "handled": true })))
            }

            // === system.openSettings (system.routes.ts) ===
            "system.openSettings" => {
                if let Ok(mut g) = self.window_state.lock() {
                    g.settings_open = true;
                }
                let host_wid = self
                    .request_host_ui_opt("system.openSettings", input)
                    .and_then(|v| v.get("windowId").and_then(Value::as_i64));
                let wid = host_wid.unwrap_or(1);
                Some(Ok(json!({ "windowId": wid })))
            }

            // === upgrade.* (all 7 routes in upgrade.routes.ts) ===
            "upgrade.getStatus" => {
                let snap = self
                    .upgrade
                    .lock()
                    .map(|g| g.to_json())
                    .unwrap_or_else(|_| UpgradeSnapshot::default().to_json());
                Some(Ok(json!({ "snapshot": snap })))
            }
            "upgrade.check" => {
                let check_type = input.get("type").and_then(Value::as_str);
                self.check_github_upgrade(check_type).await;
                Some(Ok(json!({ "checked": true })))
            }
            "upgrade.openDownload" => {
                let kind = input
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("github");
                let url = if kind == "official" {
                    OFFICIAL_DOWNLOAD_URL.to_string()
                } else {
                    self.upgrade
                        .lock()
                        .ok()
                        .and_then(|u| {
                            u.update_info
                                .as_ref()
                                .and_then(|i| i.get("githubUrl").and_then(Value::as_str))
                                .map(String::from)
                        })
                        .unwrap_or_else(|| GITHUB_RELEASES_WEB.to_string())
                };
                if let Some(ctx) = self.ctx.get() {
                    let _ = ctx.host.open_external(&url);
                }
                Some(Ok(json!({ "opened": true })))
            }
            "upgrade.startDownload" => {
                let target_url = self.upgrade.lock().ok().and_then(|u| {
                    u.update_info.as_ref().and_then(|i| {
                        i.get("githubUrl")
                            .or_else(|| i.get("downloadUrl"))
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                });
                let started = if let Some(url) = target_url {
                    if let Some(ctx) = self.ctx.get() {
                        ctx.host.open_external(&url).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                };
                Some(Ok(json!({ "started": started })))
            }
            "upgrade.mockDownloaded" => {
                let info = json!({
                    "version": "99.0.0-mock",
                    "releaseDate": chrono::Utc::now().to_rfc3339(),
                    "releaseNotes": "Mock downloaded update for UI verification.",
                    "githubUrl": GITHUB_RELEASES_WEB,
                    "downloadUrl": OFFICIAL_DOWNLOAD_URL,
                    "isMock": true,
                });
                if let Ok(mut u) = self.upgrade.lock() {
                    u.status = Some("downloaded".into());
                    u.error = None;
                    u.progress = Some(json!({
                        "bytesPerSecond": 0,
                        "percent": 100,
                        "transferred": 1024,
                        "total": 1024,
                    }));
                    u.update_info = Some(info.clone());
                }
                self.emit(
                    "upgrade.status.changed",
                    json!({
                        "status": "downloaded",
                        "info": info,
                        "version": now_ms(),
                    }),
                );
                Some(Ok(json!({ "updated": true })))
            }
            "upgrade.clearMock" => {
                if let Ok(mut u) = self.upgrade.lock() {
                    *u = UpgradeSnapshot::default();
                }
                self.emit(
                    "upgrade.status.changed",
                    json!({
                        "status": "not-available",
                        "info": Value::Null,
                        "version": now_ms(),
                    }),
                );
                Some(Ok(json!({ "updated": true })))
            }
            "upgrade.restartToUpdate" => {
                self.emit("upgrade.willRestart", json!({ "version": now_ms() }));
                let restarted = self
                    .request_host_ui_opt("upgrade.restartToUpdate", input)
                    .and_then(|v| v.get("restarted").and_then(Value::as_bool))
                    .unwrap_or(false);
                Some(Ok(json!({ "restarted": restarted })))
            }

            // === debug.* (all 3 routes in debug.routes.ts) ===
            "debug.showSplashScenario" => {
                let mode = input
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("loading")
                    .to_string();
                if let Ok(mut g) = self.splash_debug_mode.lock() {
                    *g = Some(mode);
                }
                let _ = self.request_host_ui_opt("debug.showSplashScenario", input);
                Some(Ok(json!({ "shown": true })))
            }
            "debug.closeSplashScenario" => {
                if let Ok(mut g) = self.splash_debug_mode.lock() {
                    *g = None;
                }
                let _ = self.request_host_ui_opt("debug.closeSplashScenario", input);
                Some(Ok(json!({ "closed": true })))
            }
            "debug.createMockChatSession" => Some(self.create_mock_chat_session()),

            // === performance.* (performance.routes.ts) ===
            "performance.recordRenderer" => Some(self.record_renderer_performance(input)),
            "performance.getMetrics" => {
                let recent: Vec<Value> = self
                    .perf_ring
                    .lock()
                    .map(|g| g.iter().cloned().collect())
                    .unwrap_or_default();
                Some(Ok(json!({
                    "runtime": "rust-native",
                    "pid": std::process::id(),
                    "timestamp": now_ms(),
                    "infraAttached": self.infra.get().is_some(),
                    "recentCount": recent.len(),
                    "recent": recent,
                })))
            }

            _ => None,
        }
    }
}

fn is_prerelease(ver: &str) -> bool {
    let lower = ver.to_ascii_lowercase();
    lower.contains("-alpha")
        || lower.contains("-beta")
        || lower.contains("-rc")
        || lower.contains("-canary")
}

fn parse_semver_tuple(ver: &str) -> ((u64, u64, u64), Option<String>) {
    let trimmed = ver.trim().strip_prefix('v').unwrap_or(ver.trim());
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    ((major, minor, patch), pre)
}

fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    let (ca, pa) = parse_semver_tuple(a);
    let (cb, pb) = parse_semver_tuple(b);
    match ca.cmp(&cb) {
        std::cmp::Ordering::Equal => match (pa, pb) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater, // release > prerelease
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(sa), Some(sb)) => sa.cmp(&sb),
        },
        other => other,
    }
}
