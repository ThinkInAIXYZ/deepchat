use crate::files::{detect_mime_type, sanitize_svg};
use crate::providers::ProviderCatalogService;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use deepchat_infra::InfraServices;
use deepchat_infra::search::search_workspace_nodes;
use deepchat_infra::watcher::WatchRequest;
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};

const SENSITIVE_WORKSPACE_PATTERNS: &[&str] =
    &[".env", ".pem", ".key", "credentials", "secret", "password"];

/// Blocks sensitive workspace files (`.env` except `.env.example`, `.pem`, `.key`,
/// `credentials`, `secret`, `password`) matching Electron's `checkSensitiveFile`.
pub fn is_sensitive_workspace_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/").to_ascii_lowercase();
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == ".env.example" {
        return false;
    }
    if let Some(parent) = trimmed.strip_suffix("/.env.example")
        && !SENSITIVE_WORKSPACE_PATTERNS
            .iter()
            .any(|p| parent.contains(p))
    {
        return false;
    }
    SENSITIVE_WORKSPACE_PATTERNS
        .iter()
        .any(|p| trimmed.contains(p))
}

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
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
const DIR_EXCLUDED_NAMES: &[&str] = &[
    ".DS_Store",
    ".git",
    "node_modules",
    ".env",
    ".env.local",
    ".env.production",
    ".env.development",
    "__pycache__",
    ".venv",
    "Thumbs.db",
];
const GUIDED_ONBOARDING_STEP_IDS: &[(&str, bool)] = &[
    ("select-provider", true),
    ("provider-api-key", false),
    ("provider-model", false),
    ("mcp", false),
    ("skills", false),
    ("switch-agent", true),
    ("switch-model", true),
    ("first-chat", true),
];

type GroupedEnvironments = (Vec<Value>, Vec<Value>, Vec<Value>);

pub struct ConfigWorkspaceService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    infra: Arc<InfraServices>,
    ctx: Arc<CoreRuntimeContext>,
    providers: Arc<ProviderCatalogService>,
    registered_workspaces: Mutex<HashSet<PathBuf>>,
    /// Maps canonical watched root -> (original display path, refcount)
    active_watches: Mutex<HashMap<PathBuf, (String, usize)>>,
}

impl ConfigWorkspaceService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        infra: Arc<InfraServices>,
        ctx: Arc<CoreRuntimeContext>,
        providers: Arc<ProviderCatalogService>,
    ) -> Self {
        let svc = Self {
            storage,
            main_db_handle,
            infra,
            ctx,
            providers,
            registered_workspaces: Mutex::new(HashSet::new()),
            active_watches: Mutex::new(HashMap::new()),
        };
        svc.hydrate_proxy_from_db();
        svc
    }

    fn hydrate_proxy_from_db(&self) {
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mode =
                get_app_setting(conn, "proxyMode").and_then(|v| v.as_str().map(String::from));
            let custom =
                get_app_setting(conn, "customProxyUrl").and_then(|v| v.as_str().map(String::from));
            self.ctx.set_proxy(mode.as_deref(), custom.as_deref());
            Ok(())
        });
    }

    /// Resolves a watched path emitted by `deepchat-infra` back to the original UI display workspace path
    /// (fixing symlinked macOS roots & `.git` sub-watchers so `useWorkspaceSync.ts` never drops events).
    pub fn resolve_display_watch_root(&self, raw_root: &str) -> String {
        let p = PathBuf::from(raw_root);
        let stripped = if p.file_name().and_then(|n| n.to_str()) == Some(".git") {
            p.parent().map(Path::to_path_buf).unwrap_or(p)
        } else {
            p
        };
        let canon = fs::canonicalize(&stripped).unwrap_or_else(|_| stripped.clone());
        if let Ok(guard) = self.active_watches.lock()
            && let Some((orig, _)) = guard.get(&canon)
        {
            return orig.clone();
        }
        stripped.display().to_string()
    }

    pub fn is_path_within_registered_workspace(&self, target: &Path) -> bool {
        let Ok(guard) = self.registered_workspaces.lock() else {
            return false;
        };
        if guard.is_empty() {
            return false;
        }
        let Ok(resolved_target) = canonicalize_allowing_missing_leaf(target) else {
            return false;
        };
        guard.iter().any(|root| resolved_target.starts_with(root))
    }

    fn require_workspace_access(&self, target: &Path) -> Result<PathBuf, String> {
        let resolved = canonicalize_allowing_missing_leaf(target)?;
        // Always permit active chat workspace, registered workspaces, and persisted projects/sessions.
        if self.is_path_within_registered_workspace(&resolved) {
            return Ok(resolved);
        }
        let default_ws = self.default_chat_workspace_path();
        if let Ok(canon_default) = canonicalize_allowing_missing_leaf(&default_ws)
            && resolved.starts_with(canon_default)
        {
            return Ok(resolved);
        }
        // Check persisted project_dir / new_projects / new_environments so direct opens after restart work
        // while still blocking arbitrary OS paths (e.g. /etc/passwd, ~/.ssh).
        let allowed_db: bool = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut roots: Vec<PathBuf> = Vec::new();
            for sql in [
                "SELECT path FROM new_projects",
                "SELECT path FROM new_environments",
                "SELECT DISTINCT project_dir FROM new_sessions WHERE project_dir IS NOT NULL AND project_dir != ''",
            ] {
                if let Ok(mut stmt) = conn.prepare(sql)
                    && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                        for p in rows.flatten() {
                            if let Ok(root) = canonicalize_allowing_missing_leaf(Path::new(&p)) {
                                roots.push(root);
                            }
                        }
                    }
            }
            Ok(roots.iter().any(|r| resolved.starts_with(r)))
        })
        .unwrap_or(false);
        if allowed_db {
            return Ok(resolved);
        }
        Err(format!(
            "workspace access denied: path is outside registered workspaces ({})",
            target.display()
        ))
    }

    pub fn default_chat_workspace_path(&self) -> PathBuf {
        if let Some(home) = dirs_home() {
            let docs = home.join("Documents").join("DeepChat");
            if docs.parent().is_some_and(|p| p.exists()) {
                return docs;
            }
        }
        self.storage
            .user_data_dir
            .join("workspaces")
            .join("DeepChat")
    }

    pub fn settings_snapshot(&self, keys: Option<&[String]>) -> Result<Value, String> {
        let defaults = json!({
            "fontSizeLevel": 1,
            "fontFamily": "",
            "codeFontFamily": "",
            "autoScrollEnabled": true,
            "autoCompactionEnabled": true,
            "autoCompactionTriggerThreshold": 80,
            "autoCompactionRetainRecentPairs": 2,
            "contentProtectionEnabled": false,
            "privacyModeEnabled": false,
            "notificationsEnabled": true,
            "launchAtLoginEnabled": false,
            "traceDebugEnabled": false,
            "copyWithCotEnabled": true,
            "loggingEnabled": false,
            "ocrAutoExtractForNonVisionModels": true,
            "ocrBackend": "auto",
        });
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut values = Map::new();
            let def_map = defaults.as_object().unwrap();
            for (k, def_val) in def_map {
                if let Some(filter) = keys
                    && !filter.iter().any(|f| f == k)
                {
                    continue;
                }
                let val = get_app_setting(conn, k).unwrap_or_else(|| def_val.clone());
                values.insert(k.clone(), val);
            }
            Ok(json!({
                "version": now_ms(),
                "values": Value::Object(values),
            }))
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === Startup & Onboarding ===
            "startup.getBootstrap" => Some(self.handle_startup_bootstrap()),
            "onboarding.getState"
            | "onboarding.start"
            | "onboarding.setStepStatus"
            | "onboarding.complete"
            | "onboarding.reset" => Some(self.handle_onboarding(route, input)),

            // === Device ===
            "device.getAppVersion" => Some(Ok(json!({ "version": self.ctx.app_version }))),
            "device.getInfo" => Some(Ok(json!({
                "info": {
                    "platform": normalize_platform(),
                    "arch": normalize_arch(),
                    "cpuModel": std::env::consts::ARCH,
                    "totalMemory": detect_total_memory_bytes(),
                    "osVersion": std::env::consts::OS,
                    "osVersionMetadata": [],
                }
            }))),
            "device.selectDirectory" => Some(self.ctx.host.show_open_dialog(&json!({
                "properties": ["openDirectory", "createDirectory"],
                "defaultPath": input.get("defaultPath"),
                "title": input.get("title"),
            })).map(|res| {
                let canceled = res.get("canceled").and_then(Value::as_bool).unwrap_or(true);
                let paths = res.get("filePaths").and_then(Value::as_array).cloned().unwrap_or_default();
                json!({ "canceled": canceled, "filePaths": paths })
            })),
            "device.selectFiles" => Some(self.ctx.host.show_open_dialog(&json!({
                "properties": input.get("properties").cloned().unwrap_or_else(|| json!(["openFile", "multiSelections"])),
                "filters": input.get("filters"),
                "defaultPath": input.get("defaultPath"),
                "title": input.get("title"),
            })).map(|res| {
                let canceled = res.get("canceled").and_then(Value::as_bool).unwrap_or(true);
                let paths = res.get("filePaths").and_then(Value::as_array).cloned().unwrap_or_default();
                json!({ "canceled": canceled, "filePaths": paths })
            })),
            "device.sanitizeSvg" => {
                let svg = input.get("svgContent").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({ "content": sanitize_svg(svg) })))
            }
            "device.restartApp" => Some(Ok(json!({ "restarted": false }))),
            "device.resetDataByType" => {
                let reset_type = input.get("resetType").and_then(Value::as_str).unwrap_or("chat");
                Some(self.reset_data_by_type(reset_type))
            }

            // === Settings ===
            "settings.getSnapshot" | "settings.getPublic" => {
                let keys: Option<Vec<String>> = input
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
                Some(self.settings_snapshot(keys.as_deref()))
            }
            "settings.update" | "settings.updatePublic" => Some((|| {
                let changes = input
                    .get("changes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut changed_keys = Vec::new();
                let mut updated_values = Map::new();
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    for ch in &changes {
                        if let (Some(k), Some(v)) =
                            (ch.get("key").and_then(Value::as_str), ch.get("value"))
                        {
                            set_app_setting(conn, k, v, false)?;
                            changed_keys.push(k.to_string());
                            updated_values.insert(k.to_string(), v.clone());
                        }
                    }
                    Ok(())
                })?;
                let ver = now_ms();
                let payload = json!({
                    "version": ver,
                    "changedKeys": changed_keys,
                    "values": Value::Object(updated_values),
                });
                self.ctx.emit("settings.changed", payload.clone());
                Ok(payload)
            })()),
            "settings.listSystemFonts" => Some(Ok(json!({ "fonts": enumerate_system_fonts() }))),
            "settings.activity.list" => {
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50).clamp(1, 200);
                Some(self.list_settings_activity(limit))
            }
            "settings.commandShell.get" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let cfg = get_app_setting(conn, "agentCommandShell")
                    .or_else(|| get_app_setting(conn, "commandShell"))
                    .map(normalize_command_shell_config)
                    .unwrap_or_else(|| json!({ "preference": "auto" }));
                Ok(json!({ "config": cfg }))
            })),
            "settings.commandShell.update" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let raw = input.get("config").cloned().unwrap_or_else(|| json!({ "preference": "auto" }));
                let cfg = normalize_command_shell_config(raw);
                set_app_setting(conn, "agentCommandShell", &cfg, false)?;
                self.ctx.emit("settings.commandShell.changed", json!({ "config": cfg }));
                Ok(json!({ "config": cfg }))
            })),
            "settings.commandShell.check" => Some(Ok(check_command_shell_availability())),

            // === Config ===
            "config.getEntries" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let keys: Option<Vec<String>> = input
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
                let all_keys = [
                    "init_complete", "assistantModel", "preferredModel", "defaultModel",
                    "default_system_prompt", "maxFileSize", "input_deepThinking",
                    "input_chatMode", "think_collapse", "providerOrder", "providerTimestamps",
                    "configuredProviders", "providerHealth", "sidebar_group_mode",
                    "input_enabledMcpTools",
                ];
                let mut values = Map::new();
                for k in all_keys {
                    if let Some(ref filter) = keys
                        && !filter.iter().any(|f| f == k) {
                            continue;
                        }
                    if let Some(v) = get_app_setting(conn, k) {
                        values.insert(k.to_string(), v);
                    }
                }
                Ok(json!({
                    "version": now_ms(),
                    "values": Value::Object(values),
                }))
            })),
            "config.updateEntries" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut changed_keys = Vec::new();
                let mut values = Map::new();
                if let Some(changes) = input.get("changes").and_then(Value::as_array) {
                    for ch in changes {
                        if let (Some(k), Some(v)) =
                            (ch.get("key").and_then(Value::as_str), ch.get("value"))
                        {
                            set_app_setting(conn, k, v, false)?;
                            changed_keys.push(k.to_string());
                            values.insert(k.to_string(), v.clone());
                        }
                    }
                } else if let Some(entries) = input.get("entries").and_then(Value::as_object) {
                    for (k, v) in entries {
                        set_app_setting(conn, k, v, false)?;
                        changed_keys.push(k.clone());
                        values.insert(k.clone(), v.clone());
                    }
                }
                Ok(json!({
                    "version": now_ms(),
                    "changedKeys": changed_keys,
                    "values": Value::Object(values),
                }))
            })),
            "config.getLanguage" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let req = get_app_setting(conn, "language")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                Ok(format_language_response(&req))
            })),
            "config.setLanguage" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let lang = input.get("language").and_then(Value::as_str).unwrap_or("system");
                set_app_setting(conn, "language", &json!(lang), false)?;
                let resp = format_language_response(lang);
                self.ctx.emit("config.language.changed", resp.clone());
                Ok(resp)
            })),
            "config.getTheme" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let theme = get_app_setting(conn, "theme")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                Ok(json!({ "theme": theme, "isDark": theme == "dark" }))
            })),
            "config.setTheme" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let theme = input.get("theme").and_then(Value::as_str).unwrap_or("system");
                set_app_setting(conn, "theme", &json!(theme), false)?;
                let resp = json!({ "theme": theme, "isDark": theme == "dark" });
                self.ctx.emit("config.theme.changed", resp.clone());
                Ok(resp)
            })),
            "config.getFloatingButton" | "config.setFloatingButton" => {
                Some(Ok(json!({ "enabled": false })))
            }
            "config.getSyncSettings" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let enabled = get_app_setting(conn, "syncEnabled")
                    .as_ref()
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let folder = get_app_setting(conn, "syncFolderPath")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| self.storage.user_data_dir.join("sync").display().to_string());
                Ok(json!({ "enabled": enabled, "folderPath": folder }))
            })),
            "config.updateSyncSettings" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                if let Some(en) = input.get("enabled") {
                    set_app_setting(conn, "syncEnabled", en, false)?;
                }
                if let Some(fp) = input.get("folderPath") {
                    set_app_setting(conn, "syncFolderPath", fp, false)?;
                }
                let resp = json!({
                    "enabled": get_app_setting(conn, "syncEnabled").as_ref().and_then(Value::as_bool).unwrap_or(false),
                    "folderPath": get_app_setting(conn, "syncFolderPath").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| self.storage.user_data_dir.join("sync").display().to_string()),
                });
                self.ctx.emit("config.syncSettings.changed", resp.clone());
                Ok(resp)
            })),
            "config.getProxySettings" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                Ok(json!({
                    "mode": get_app_setting(conn, "proxyMode").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "system".into()),
                    "customProxyUrl": get_app_setting(conn, "customProxyUrl").and_then(|v| v.as_str().map(|s| s.trim().to_owned())).unwrap_or_default(),
                }))
            })),
            "config.setProxyMode" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mode = input.get("mode").and_then(Value::as_str).unwrap_or("system");
                set_app_setting(conn, "proxyMode", &json!(mode), false)?;
                let url = get_app_setting(conn, "customProxyUrl")
                    .and_then(|v| v.as_str().map(|s| s.trim().to_owned()))
                    .unwrap_or_default();
                self.ctx.set_proxy(Some(mode), Some(&url));
                Ok(json!({ "mode": mode, "customProxyUrl": url }))
            })),
            "config.setCustomProxyUrl" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
                let url = if url.trim().is_empty() { "" } else { url };
                if !url.is_empty() && !CoreRuntimeContext::valid_proxy_url(url) {
                    return Err("Invalid proxy URL".into());
                }
                set_app_setting(conn, "customProxyUrl", &json!(url), false)?;
                let mode = get_app_setting(conn, "proxyMode")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                self.ctx.set_proxy(Some(&mode), Some(url));
                Ok(json!({ "mode": mode, "customProxyUrl": url }))
            })),
            "config.openLoggingFolder" => {
                let log_dir = self.storage.user_data_dir.join("logs");
                let _ = fs::create_dir_all(&log_dir);
                let opened = self.ctx.host.open_path(&log_dir.display().to_string()).is_ok();
                Some(Ok(json!({ "opened": opened })))
            }
            "config.refreshProviderDb" => Some(
                self.providers
                    .refresh_provider_db()
                    .await
                    .map(|result| json!({ "result": result })),
            ),
            "config.getUpdateChannel" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let saved = get_app_setting(conn, "updateChannel")
                    .and_then(|v| v.as_str().map(String::from));
                let ch = self.resolve_update_channel(saved.as_deref());
                Ok(json!({ "channel": ch }))
            })),
            "config.setUpdateChannel" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let ch = match input.get("channel").and_then(Value::as_str).map(str::trim) {
                    Some("beta") => "beta",
                    Some("stable") => "stable",
                    _ => default_update_channel_for_version(&self.ctx.app_version),
                };
                set_app_setting(conn, "updateChannel", &json!(ch), false)?;
                Ok(json!({ "channel": ch }))
            })),
            "config.getDefaultProjectPath" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let p = get_app_setting(conn, "defaultProjectPath").and_then(|v| v.as_str().map(String::from));
                Ok(json!({ "path": p }))
            })),
            "config.setDefaultProjectPath" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let p = input.get("path").cloned().unwrap_or(Value::Null);
                set_app_setting(conn, "defaultProjectPath", &p, false)?;
                self.ctx.emit("config.defaultProjectPath.changed", json!({ "path": p }));
                Ok(json!({ "path": p }))
            })),
            "config.testHookCommand" => Some(self.test_hook_command(input).await),

            // === DeepChat Agents ===
            "config.listAgents" => Some(self.list_agents(input)),
            "config.createDeepChatAgent" => Some(self.create_deepchat_agent(input)),
            "config.updateDeepChatAgent" => Some(self.update_deepchat_agent(input)),
            "config.deleteDeepChatAgent" => Some(self.delete_deepchat_agent(input)),
            "config.resolveDeepChatAgentConfig" => Some(self.resolve_deepchat_agent_config(input)),

            // === Canonical single-key misc configs (ZERO `cfg:{route}` mismatch!) ===
            "config.getSystemPrompts"
            | "config.setSystemPrompts"
            | "config.addSystemPrompt"
            | "config.updateSystemPrompt"
            | "config.deleteSystemPrompt"
            | "config.getDefaultSystemPrompt"
            | "config.setDefaultSystemPrompt"
            | "config.resetDefaultSystemPrompt"
            | "config.clearDefaultSystemPrompt"
            | "config.setDefaultSystemPromptId" => Some(self.handle_system_prompts(route, input)),
            "config.listCustomPrompts"
            | "config.setCustomPrompts"
            | "config.addCustomPrompt"
            | "config.updateCustomPrompt"
            | "config.deleteCustomPrompt" => Some(self.handle_custom_prompts(route, input)),
            "config.getShortcutKeys" | "config.setShortcutKeys" | "config.resetShortcutKeys" => {
                Some(self.handle_shortcuts(route, input))
            }
            "config.getHooksNotifications" | "config.setHooksNotifications" => {
                Some(self.handle_hooks_config(route, input))
            }
            "config.getVoiceAiConfig" | "config.updateVoiceAiConfig" => {
                Some(self.handle_voice_ai_config(route, input))
            }
            "config.getSkillDraftSuggestions" | "config.setSkillDraftSuggestions" => {
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    if route == "config.setSkillDraftSuggestions" {
                        let en = input.get("enabled").and_then(Value::as_bool).ok_or("Missing enabled flag")?;
                        set_app_setting(conn, "skillDraftSuggestionsEnabled", &json!(en), false)?;
                        Ok(json!({ "enabled": en }))
                    } else {
                        let en = get_app_setting(conn, "skillDraftSuggestionsEnabled") == Some(Value::Bool(true));
                        Ok(json!({ "enabled": en }))
                    }
                }))
            }
            "config.getGeminiSafety" | "config.setGeminiSafety" => {
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let cat = input.get("key").and_then(Value::as_str).unwrap_or("default");
                    let db_key = format!("geminiSafety_{cat}");
                    if route == "config.setGeminiSafety" {
                        let val = input
                            .get("value")
                            .and_then(Value::as_str)
                            .unwrap_or("BLOCK_NONE");
                        set_app_setting(conn, &db_key, &json!(val), false)?;
                        Ok(json!({ "value": val }))
                    } else {
                        let val = get_app_setting(conn, &db_key)
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_else(|| "BLOCK_NONE".into());
                        Ok(json!({ "value": val }))
                    }
                }))
            }
            "config.getAzureApiVersion" | "config.setAzureApiVersion" => {
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    if route == "config.setAzureApiVersion" {
                        let ver = input
                            .get("version")
                            .and_then(Value::as_str)
                            .unwrap_or("2024-10-21");
                        set_app_setting(conn, "azureApiVersion", &json!(ver), false)?;
                        Ok(json!({ "version": ver }))
                    } else {
                        let ver = get_app_setting(conn, "azureApiVersion")
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_else(|| "2024-10-21".into());
                        Ok(json!({ "version": ver }))
                    }
                }))
            }
            "config.getAwsBedrockCredential" | "config.setAwsBedrockCredential" => {
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    if route == "config.setAwsBedrockCredential" {
                        let cred = input.get("credential").cloned().unwrap_or(Value::Null);
                        let enc = encrypt_secret(self.ctx.master_key.as_ref(), &cred.to_string());
                        set_app_setting(conn, "awsBedrockCredential", &json!(enc), true)?;
                        if cred.is_null() {
                            Ok(json!({}))
                        } else {
                            Ok(json!({ "value": cred }))
                        }
                    } else {
                        let stored = get_app_setting(conn, "awsBedrockCredential");
                        let value = stored.and_then(|v| match v {
                            Value::String(s) => {
                                let plain = decrypt_secret(self.ctx.master_key.as_ref(), &s);
                                serde_json::from_str::<Value>(&plain).ok()
                            }
                            other if !other.is_null() => Some(other),
                            _ => None,
                        });
                        match value {
                            Some(v) if !v.is_null() => Ok(json!({ "value": v })),
                            _ => Ok(json!({})),
                        }
                    }
                }))
            }

            // === Project (All 11 routes!) ===
            "project.getSnapshot"
            | "project.ensureChatWorkspace"
            | "project.listRecent"
            | "project.listEnvironments"
            | "project.reorderEnvironments"
            | "project.archiveEnvironment"
            | "project.restoreEnvironment"
            | "project.removeEnvironment"
            | "project.openDirectory"
            | "project.pathExists"
            | "project.selectDirectory" => Some(self.handle_project_route(route, input)),

            // === Workspace (All 17 routes with workspace boundary guard!) ===
            "workspace.register" => Some(self.ws_register(input)),
            "workspace.unregister" => Some(self.ws_unregister(input)),
            "workspace.watch" => Some(self.ws_watch(input)),
            "workspace.unwatch" => Some(self.ws_unwatch(input)),
            "workspace.readDirectory" | "workspace.expandDirectory" => Some(self.ws_read_dir(input)),
            "workspace.readFilePreview" => Some(self.ws_read_preview(input)),
            "workspace.writeFile" => Some(self.ws_write_file(input)),
            "workspace.readFileBase64" => Some(self.ws_read_base64(input)),
            "workspace.resolveMarkdownLinkedFile" => Some(self.ws_resolve_markdown_link(input)),
            "workspace.getGitStatus" => Some(self.ws_git_status(input).await),
            "workspace.getGitDiff" => Some(self.ws_git_diff(input).await),
            "workspace.searchFiles" => Some(self.ws_search_files(input).await),
            "workspace.revealFileInFolder" | "workspace.openFile" | "workspace.openFileWithApp" => {
                Some(self.ws_open_native(route, input))
            }
            "workspace.listFileOpenApps" => Some(self.ws_list_open_apps(input)),

            _ => None,
        }
    }

    fn handle_startup_bootstrap(&self) -> Result<Value, String> {
        let agents_val = self.list_agents(&json!({}))?;
        let agents = agents_val
            .get("agents")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let default_ws = self.default_chat_workspace_path();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let default_project_path = get_app_setting(conn, "defaultProjectPath")
                .and_then(|v| v.as_str().map(String::from));
            let active_id =
                get_app_setting(conn, "activeSessionId").and_then(|v| v.as_str().map(String::from));
            Ok(json!({
                "bootstrap": {
                    "startupRunId": uuid::Uuid::new_v4().to_string(),
                    "activeSessionId": active_id,
                    "activeSession": Value::Null,
                    "agents": agents,
                    "defaultProjectPath": default_project_path,
                    "defaultChatWorkspacePath": default_ws.display().to_string(),
                }
            }))
        })
    }

    fn default_onboarding_state(now: i64, completed: bool) -> Value {
        let steps: Vec<Value> = GUIDED_ONBOARDING_STEP_IDS
            .iter()
            .map(|(id, req)| {
                json!({
                    "id": id,
                    "required": req,
                    "status": if completed { "completed" } else { "pending" },
                    "startedAt": if completed { json!(now) } else { Value::Null },
                    "completedAt": if completed { json!(now) } else { Value::Null },
                    "skippedAt": Value::Null,
                })
            })
            .collect();
        json!({
            "version": 4,
            "status": if completed { "completed" } else { "idle" },
            "startedAt": if completed { json!(now) } else { Value::Null },
            "completedAt": if completed { json!(now) } else { Value::Null },
            "lastActiveAt": now,
            "currentStepId": if completed { Value::Null } else { json!("select-provider") },
            "steps": steps,
        })
    }

    fn normalize_onboarding_state(raw: Option<Value>, now: i64) -> Value {
        let Some(mut state) = raw else {
            return Self::default_onboarding_state(now, false);
        };
        if state.get("version").and_then(Value::as_i64) != Some(4)
            || !state.get("steps").is_some_and(Value::is_array)
            || state
                .get("steps")
                .and_then(Value::as_array)
                .is_none_or(|a| a.len() != GUIDED_ONBOARDING_STEP_IDS.len())
        {
            let was_completed = state.get("status").and_then(Value::as_str) == Some("completed");
            return Self::default_onboarding_state(now, was_completed);
        }
        state["version"] = json!(4);
        state
    }

    fn handle_onboarding(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let now = now_ms();
            let existing = get_app_setting(conn, "guidedOnboardingState");
            let mut state = Self::normalize_onboarding_state(existing, now);
            if route == "onboarding.getState" {
                return Ok(json!({ "state": state }));
            }
            match route {
                "onboarding.start" => {
                    let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
                    if force || state.get("status").and_then(Value::as_str) != Some("completed") {
                        if force {
                            state = Self::default_onboarding_state(now, false);
                        }
                        state["status"] = json!("active");
                        if state["startedAt"].is_null() {
                            state["startedAt"] = json!(now);
                        }
                        state["lastActiveAt"] = json!(now);
                        let step = input
                            .get("stepId")
                            .and_then(Value::as_str)
                            .unwrap_or("select-provider");
                        state["currentStepId"] = json!(step);
                    }
                }
                "onboarding.setStepStatus" => {
                    let step_id = input.get("stepId").and_then(Value::as_str).unwrap_or("");
                    let next_status = input
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed");
                    if let Some(steps) = state.get_mut("steps").and_then(Value::as_array_mut) {
                        for s in steps.iter_mut() {
                            if s.get("id").and_then(Value::as_str) == Some(step_id) {
                                s["status"] = json!(next_status);
                                match next_status {
                                    "in_progress" => s["startedAt"] = json!(now),
                                    "completed" => {
                                        if s["startedAt"].is_null() {
                                            s["startedAt"] = json!(now);
                                        }
                                        s["completedAt"] = json!(now);
                                    }
                                    "skipped" => s["skippedAt"] = json!(now),
                                    _ => {}
                                }
                            }
                        }
                        let next_step = steps
                            .iter()
                            .find(|s| {
                                matches!(
                                    s.get("status").and_then(Value::as_str),
                                    Some("in_progress" | "pending")
                                )
                            })
                            .and_then(|s| s.get("id").and_then(Value::as_str))
                            .map(String::from);
                        state["currentStepId"] = match next_step {
                            Some(id) => json!(id),
                            None => Value::Null,
                        };
                    }
                    state["lastActiveAt"] = json!(now);
                }
                "onboarding.complete" => {
                    let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
                    let all_req_done =
                        state
                            .get("steps")
                            .and_then(Value::as_array)
                            .is_some_and(|steps| {
                                steps.iter().all(|s| {
                                    !s.get("required").and_then(Value::as_bool).unwrap_or(false)
                                        || s.get("status").and_then(Value::as_str)
                                            == Some("completed")
                                })
                            });
                    if force || all_req_done {
                        state["status"] = json!("completed");
                        state["completedAt"] = json!(now);
                        state["currentStepId"] = Value::Null;
                        state["lastActiveAt"] = json!(now);
                    }
                }
                "onboarding.reset" => {
                    state = Self::default_onboarding_state(now, false);
                }
                _ => {}
            }
            set_app_setting(conn, "guidedOnboardingState", &state, false)?;
            Ok(json!({ "state": state }))
        })
    }

    fn list_settings_activity(&self, limit: i64) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, category, action, target_type, target_id, target_label, route_name, route_params_json, summary_key, summary_params_json, created_at
                     FROM settings_activity ORDER BY created_at DESC LIMIT ?1",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![limit], |r| {
                    let rp_raw: String = r
                        .get::<_, Option<String>>(7)?
                        .unwrap_or_else(|| "{}".into());
                    let sp_raw: String = r
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| "{}".into());
                    let route_params: Value =
                        serde_json::from_str(&rp_raw).unwrap_or_else(|_| json!({}));
                    let summary_params: Value =
                        serde_json::from_str(&sp_raw).unwrap_or_else(|_| json!({}));
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "category": r.get::<_, String>(1)?,
                        "action": r.get::<_, String>(2)?,
                        "targetType": r.get::<_, String>(3)?,
                        "targetId": r.get::<_, Option<String>>(4)?,
                        "targetLabel": r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        "routeName": r.get::<_, Option<String>>(6)?,
                        "routeParams": route_params,
                        "summaryKey": r.get::<_, String>(8)?,
                        "summaryParams": summary_params,
                        "createdAt": r.get::<_, i64>(10)?,
                    }))
                })
                .map_err(|e| e.to_string())?;
            let activities: Vec<Value> = rows.flatten().collect();
            Ok(json!({ "activities": activities }))
        })
    }

    fn reset_data_by_type(&self, reset_type: &str) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            if matches!(reset_type, "chat" | "all") {
                for sql in [
                    "DELETE FROM new_sessions",
                    "DELETE FROM deepchat_sessions",
                    "DELETE FROM deepchat_messages",
                    "DELETE FROM deepchat_assistant_blocks",
                    "DELETE FROM deepchat_message_traces",
                    "DELETE FROM deepchat_pending_inputs",
                    "DELETE FROM deepchat_tape_entries",
                    "DELETE FROM deepchat_usage_stats",
                    "DELETE FROM live_delegations",
                    "DELETE FROM live_delegation_turns",
                    "DELETE FROM live_delegation_events",
                ] {
                    let _ = conn.execute(sql, []);
                }
            }
            if matches!(reset_type, "knowledge" | "all") {
                let _ = set_app_setting(conn, "knowledgeConfigs", &json!([]), false);
                for rel in ["knowledge", "app_db/KnowledgeBase"] {
                    let p = self.storage.user_data_dir.join(rel);
                    if p.exists() {
                        let _ = fs::remove_dir_all(&p);
                    }
                }
            }
            if matches!(reset_type, "config" | "all") {
                for sql in [
                    "DELETE FROM app_settings",
                    "DELETE FROM providers",
                    "DELETE FROM provider_models",
                    "DELETE FROM model_configs",
                    "DELETE FROM model_status",
                    "DELETE FROM mcp_servers",
                    "DELETE FROM mcp_settings",
                    "DELETE FROM oauth_sessions",
                ] {
                    let _ = conn.execute(sql, []);
                }
            }
            if reset_type == "all" {
                for sql in [
                    "DELETE FROM agent_memory",
                    "DELETE FROM agent_memory_fts",
                    "DELETE FROM agent_memory_tombstone",
                    "DELETE FROM agent_memory_audit",
                    "DELETE FROM agent_memory_directive",
                    "DELETE FROM cron_jobs",
                    "DELETE FROM cron_job_runs",
                    "DELETE FROM cron_job_deliveries",
                    "DELETE FROM new_projects",
                    "DELETE FROM new_environments",
                    "DELETE FROM new_environment_preferences",
                ] {
                    let _ = conn.execute(sql, []);
                }
            }
            Ok(json!({ "reset": true }))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn format_agent_row(
        id: String,
        agent_type: String,
        source: String,
        name: String,
        enabled: bool,
        protected: bool,
        description: Option<String>,
        icon: Option<String>,
        avatar: Option<Value>,
        cfg: Value,
    ) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("type".into(), json!(agent_type));
        obj.insert("agentType".into(), json!(agent_type));
        obj.insert("source".into(), json!(source));
        obj.insert("name".into(), json!(name));
        obj.insert("enabled".into(), json!(enabled));
        obj.insert("protected".into(), json!(protected));
        if let Some(d) = description.filter(|s| !s.is_empty()) {
            obj.insert("description".into(), json!(d));
        }
        if let Some(ic) = icon.filter(|s| !s.is_empty()) {
            obj.insert("icon".into(), json!(ic));
        }
        if let Some(av) = avatar.filter(|v| !v.is_null()) {
            obj.insert("avatar".into(), av);
        }
        obj.insert("config".into(), cfg);
        Value::Object(obj)
    }

    pub fn list_agents(&self, input: &Value) -> Result<Value, String> {
        let filter_type = input.get("agentType").and_then(Value::as_str);
        let filter_ids: Option<HashSet<String>> =
            input.get("ids").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            });
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare("SELECT id, agent_type, COALESCE(source, 'builtin'), name, enabled, protected, description, icon, avatar_json, config_json FROM agents ORDER BY protected DESC, created_at ASC")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    let id: String = r.get(0)?;
                    let agent_type: String = r.get(1)?;
                    let source: String = r.get(2)?;
                    let name: String = r.get(3)?;
                    let enabled = r.get::<_, i64>(4)? != 0;
                    let protected = r.get::<_, i64>(5)? != 0;
                    let desc: Option<String> = r.get(6)?;
                    let icon: Option<String> = r.get(7)?;
                    let avatar: Option<Value> = r
                        .get::<_, Option<String>>(8)?
                        .and_then(|s| serde_json::from_str(&s).ok());
                    let cfg: Value = r
                        .get::<_, Option<String>>(9)?
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_else(|| json!({}));
                    Ok((
                        id, agent_type, source, name, enabled, protected, desc, icon, avatar, cfg,
                    ))
                })
                .map_err(|e| e.to_string())?;
            let mut agents = Vec::new();
            for (id, agent_type, source, name, enabled, protected, desc, icon, avatar, cfg) in
                rows.flatten()
            {
                if let Some(ft) = filter_type
                    && agent_type != ft
                {
                    continue;
                }
                if let Some(ref fids) = filter_ids
                    && !fids.contains(&id)
                {
                    continue;
                }
                agents.push(Self::format_agent_row(
                    id, agent_type, source, name, enabled, protected, desc, icon, avatar, cfg,
                ));
            }
            Ok(json!({ "agents": agents }))
        })
    }

    fn create_deepchat_agent(&self, input: &Value) -> Result<Value, String> {
        let id = format!("agent-{}", uuid::Uuid::new_v4());
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Custom Agent")
            .to_string();
        let enabled = input
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let desc = input
            .get("description")
            .and_then(Value::as_str)
            .map(String::from);
        let icon = input.get("icon").and_then(Value::as_str).map(String::from);
        let avatar = input.get("avatar").cloned().filter(|v| !v.is_null());
        let cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO agents (id, agent_type, source, name, enabled, protected, description, icon, avatar_json, config_json, created_at, updated_at)
                 VALUES (?1, 'deepchat', 'manual', ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![
                    id,
                    name,
                    if enabled { 1 } else { 0 },
                    desc,
                    icon,
                    avatar.as_ref().map(|v| v.to_string()),
                    cfg.to_string(),
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        self.ctx
            .emit("config.agents.changed", json!({ "agentId": id }));
        Ok(json!({
            "agent": Self::format_agent_row(id, "deepchat".into(), "manual".into(), name, enabled, false, desc, icon, avatar, cfg)
        }))
    }

    fn update_deepchat_agent(&self, input: &Value) -> Result<Value, String> {
        let agent_id = input
            .get("agentId")
            .or_else(|| input.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let updates = input.get("updates").unwrap_or(input);
        let now = now_ms();
        let updated = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            type AgentRow = (
                String,
                i64,
                i64,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                String,
            );
            let existing: Option<AgentRow> = conn
                .query_row(
                    "SELECT name, enabled, protected, description, icon, avatar_json, config_json, COALESCE(source, 'manual') FROM agents WHERE id = ?1",
                    params![agent_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((cur_name, cur_en, cur_prot, cur_desc, cur_icon, cur_av, cur_cfg, source)) =
                existing
            else {
                return Ok(Value::Null);
            };
            let name = updates
                .get("name")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or(cur_name);
            let enabled = updates
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(cur_en != 0);
            let desc = if updates.get("description").is_some() {
                updates
                    .get("description")
                    .and_then(Value::as_str)
                    .map(String::from)
            } else {
                cur_desc
            };
            let icon = if updates.get("icon").is_some() {
                updates
                    .get("icon")
                    .and_then(Value::as_str)
                    .map(String::from)
            } else {
                cur_icon
            };
            let avatar = if updates.get("avatar").is_some() {
                updates.get("avatar").cloned().filter(|v| !v.is_null())
            } else {
                cur_av.and_then(|s| serde_json::from_str(&s).ok())
            };
            let mut cfg = cur_cfg
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or_else(|| json!({}));
            if let Some(patch) = updates.get("config") {
                // Agent settings pages only submit the fields they own.
                if let (Some(current), Some(fields)) = (cfg.as_object_mut(), patch.as_object()) {
                    current.extend(fields.clone());
                } else {
                    cfg = patch.clone();
                }
            }
            conn.execute(
                "UPDATE agents SET name = ?1, enabled = ?2, description = ?3, icon = ?4, avatar_json = ?5, config_json = ?6, updated_at = ?7 WHERE id = ?8",
                params![
                    name,
                    if enabled { 1 } else { 0 },
                    desc,
                    icon,
                    avatar.as_ref().map(|v| v.to_string()),
                    cfg.to_string(),
                    now,
                    agent_id,
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(Self::format_agent_row(
                agent_id.to_string(),
                "deepchat".into(),
                source,
                name,
                enabled,
                cur_prot != 0,
                desc,
                icon,
                avatar,
                cfg,
            ))
        })?;
        self.ctx
            .emit("config.agents.changed", json!({ "agentId": agent_id }));
        Ok(json!({ "agent": updated }))
    }

    fn delete_deepchat_agent(&self, input: &Value) -> Result<Value, String> {
        let id = input
            .get("agentId")
            .or_else(|| input.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let changes = conn
                .execute(
                    "DELETE FROM agents WHERE id = ?1 AND protected = 0",
                    params![id],
                )
                .map_err(|e| e.to_string())?;
            if changes > 0 {
                self.ctx
                    .emit("config.agents.changed", json!({ "agentId": id }));
            }
            Ok(json!({ "removed": changes > 0, "cleanupPendingRestart": false }))
        })
    }

    fn resolve_deepchat_agent_config(&self, input: &Value) -> Result<Value, String> {
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("deepchat");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(json!({ "config": resolved_agent_config(conn, agent_id)? }))
        })
    }

    fn handle_system_prompts(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut prompts: Vec<Value> = get_app_setting(conn, "systemPrompts")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_else(|| {
                    vec![json!({
                        "id": "default",
                        "name": "Default",
                        "content": "",
                        "isDefault": true,
                        "createdAt": now_ms(),
                        "updatedAt": now_ms(),
                    })]
                });
            let mut default_id = get_app_setting(conn, "defaultSystemPromptId")
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "default".into());
            let mut default_prompt_text = get_app_setting(conn, "default_system_prompt")
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| {
                    prompts
                        .iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some(default_id.as_str()))
                        .and_then(|p| p.get("content").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string()
                });

            match route {
                "config.getSystemPrompts" => {
                    return Ok(json!({ "prompts": prompts, "defaultPromptId": default_id }));
                }
                "config.setSystemPrompts" => {
                    prompts = input
                        .get("prompts")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    set_app_setting(conn, "systemPrompts", &Value::Array(prompts.clone()), false)?;
                }
                "config.addSystemPrompt" => {
                    if let Some(p) = input.get("prompt").cloned() {
                        prompts.push(p);
                        set_app_setting(
                            conn,
                            "systemPrompts",
                            &Value::Array(prompts.clone()),
                            false,
                        )?;
                    }
                }
                "config.updateSystemPrompt" => {
                    let pid = input.get("promptId").and_then(Value::as_str).unwrap_or("");
                    if let Some(updates) = input.get("updates").and_then(Value::as_object) {
                        for p in &mut prompts {
                            if p.get("id").and_then(Value::as_str) == Some(pid)
                                && let Some(m) = p.as_object_mut()
                            {
                                for (k, v) in updates {
                                    m.insert(k.clone(), v.clone());
                                }
                                m.insert("updatedAt".into(), json!(now_ms()));
                            }
                        }
                        set_app_setting(
                            conn,
                            "systemPrompts",
                            &Value::Array(prompts.clone()),
                            false,
                        )?;
                    }
                }
                "config.deleteSystemPrompt" => {
                    let pid = input.get("promptId").and_then(Value::as_str).unwrap_or("");
                    prompts.retain(|p| p.get("id").and_then(Value::as_str) != Some(pid));
                    set_app_setting(conn, "systemPrompts", &Value::Array(prompts.clone()), false)?;
                }
                "config.getDefaultSystemPrompt" => {
                    return Ok(
                        json!({ "prompt": default_prompt_text, "defaultPromptId": default_id }),
                    );
                }
                "config.setDefaultSystemPrompt" => {
                    default_prompt_text = input
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    set_app_setting(
                        conn,
                        "default_system_prompt",
                        &json!(default_prompt_text),
                        false,
                    )?;
                    self.ctx.emit(
                        "config.systemPrompts.changed",
                        json!({ "prompts": prompts, "defaultPromptId": default_id }),
                    );
                    return Ok(
                        json!({ "prompt": default_prompt_text, "defaultPromptId": default_id }),
                    );
                }
                "config.clearDefaultSystemPrompt" => {
                    set_app_setting(conn, "default_system_prompt", &json!(""), false)?;
                    set_app_setting(conn, "defaultSystemPromptId", &json!(""), false)?;
                    self.ctx.emit(
                        "config.systemPrompts.changed",
                        json!({ "prompts": prompts, "defaultPromptId": "" }),
                    );
                    return Ok(json!({ "prompt": "", "defaultPromptId": "" }));
                }
                "config.resetDefaultSystemPrompt" => {
                    default_id = "default".into();
                    default_prompt_text = String::new();
                    set_app_setting(conn, "default_system_prompt", &json!(""), false)?;
                    set_app_setting(conn, "defaultSystemPromptId", &json!(default_id), false)?;
                    self.ctx.emit(
                        "config.systemPrompts.changed",
                        json!({ "prompts": prompts, "defaultPromptId": default_id }),
                    );
                    return Ok(
                        json!({ "prompts": prompts, "prompt": default_prompt_text, "defaultPromptId": default_id }),
                    );
                }
                "config.setDefaultSystemPromptId" => {
                    default_id = input
                        .get("promptId")
                        .and_then(Value::as_str)
                        .unwrap_or("default")
                        .to_string();
                    default_prompt_text = prompts
                        .iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some(default_id.as_str()))
                        .and_then(|p| p.get("content").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string();
                    set_app_setting(conn, "defaultSystemPromptId", &json!(default_id), false)?;
                    set_app_setting(
                        conn,
                        "default_system_prompt",
                        &json!(default_prompt_text),
                        false,
                    )?;
                    self.ctx.emit(
                        "config.systemPrompts.changed",
                        json!({ "prompts": prompts, "defaultPromptId": default_id }),
                    );
                    return Ok(
                        json!({ "prompts": prompts, "defaultPromptId": default_id, "prompt": default_prompt_text }),
                    );
                }
                _ => {}
            }
            self.ctx.emit(
                "config.systemPrompts.changed",
                json!({ "prompts": prompts, "defaultPromptId": default_id }),
            );
            Ok(json!({ "prompts": prompts, "defaultPromptId": default_id }))
        })
    }

    fn handle_custom_prompts(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut prompts: Vec<Value> = get_app_setting(conn, "customPrompts")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            match route {
                "config.listCustomPrompts" => return Ok(json!({ "prompts": prompts })),
                "config.setCustomPrompts" => {
                    prompts = input
                        .get("prompts")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                }
                "config.addCustomPrompt" => {
                    if let Some(p) = input.get("prompt").cloned() {
                        prompts.push(p);
                    }
                }
                "config.updateCustomPrompt" => {
                    let pid = input.get("promptId").and_then(Value::as_str).unwrap_or("");
                    if let Some(updates) = input.get("updates").and_then(Value::as_object) {
                        for p in &mut prompts {
                            if p.get("id").and_then(Value::as_str) == Some(pid)
                                && let Some(m) = p.as_object_mut()
                            {
                                for (k, v) in updates {
                                    m.insert(k.clone(), v.clone());
                                }
                                m.insert("updatedAt".into(), json!(now_ms()));
                            }
                        }
                    }
                }
                "config.deleteCustomPrompt" => {
                    let pid = input.get("promptId").and_then(Value::as_str).unwrap_or("");
                    prompts.retain(|p| p.get("id").and_then(Value::as_str) != Some(pid));
                }
                _ => {}
            }
            set_app_setting(conn, "customPrompts", &Value::Array(prompts.clone()), false)?;
            self.ctx.emit(
                "config.customPrompts.changed",
                json!({ "prompts": prompts }),
            );
            Ok(json!({ "prompts": prompts }))
        })
    }

    fn handle_shortcuts(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let shortcuts = match route {
                "config.getShortcutKeys" => {
                    get_app_setting(conn, "shortcutKey").unwrap_or_else(|| json!({}))
                }
                "config.setShortcutKeys" => {
                    let s = input.get("shortcuts").cloned().unwrap_or_else(|| json!({}));
                    set_app_setting(conn, "shortcutKey", &s, false)?;
                    self.ctx
                        .emit("config.shortcutKeys.changed", json!({ "shortcuts": s }));
                    s
                }
                "config.resetShortcutKeys" => {
                    let s = json!({});
                    set_app_setting(conn, "shortcutKey", &s, false)?;
                    self.ctx
                        .emit("config.shortcutKeys.changed", json!({ "shortcuts": s }));
                    s
                }
                _ => json!({}),
            };
            Ok(json!({ "shortcuts": shortcuts }))
        })
    }

    fn handle_hooks_config(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            if route == "config.setHooksNotifications" {
                let cfg = input
                    .get("config")
                    .cloned()
                    .unwrap_or_else(|| json!({ "hooks": [] }));
                set_app_setting(conn, "hooksNotifications", &cfg, false)?;
                Ok(json!({ "config": cfg }))
            } else {
                let cfg = get_app_setting(conn, "hooksNotifications")
                    .filter(|v| v.get("hooks").is_some_and(Value::is_array))
                    .unwrap_or_else(|| json!({ "hooks": [] }));
                Ok(json!({ "config": cfg }))
            }
        })
    }

    async fn test_hook_command(&self, input: &Value) -> Result<Value, String> {
        let hook_id = input.get("hookId").and_then(Value::as_str).unwrap_or("");
        let cmd_str: Option<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let cfg = get_app_setting(conn, "hooksNotifications")
                .unwrap_or_else(|| json!({ "hooks": [] }));
            Ok(cfg
                .get("hooks")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|h| h.get("id").and_then(Value::as_str) == Some(hook_id))
                })
                .and_then(|h| h.get("command").and_then(Value::as_str))
                .map(String::from))
        })?;
        let Some(cmd) = cmd_str.filter(|s| !s.trim().is_empty()) else {
            return Ok(json!({
                "result": {
                    "success": false,
                    "durationMs": 0,
                    "error": format!("Hook not found: {hook_id}"),
                }
            }));
        };
        let started = Instant::now();
        let output = tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            let out = Command::new("cmd").args(["/C", &cmd]).output();
            #[cfg(not(target_os = "windows"))]
            let out = Command::new("/bin/sh").args(["-c", &cmd]).output();
            out
        })
        .await
        .map_err(|e| e.to_string())?;
        let duration_ms = started.elapsed().as_millis() as u64;
        match output {
            Ok(o) => Ok(json!({
                "result": {
                    "success": o.status.success(),
                    "durationMs": duration_ms,
                    "exitCode": o.status.code(),
                    "stdout": String::from_utf8_lossy(&o.stdout).chars().take(4096).collect::<String>(),
                    "stderr": String::from_utf8_lossy(&o.stderr).chars().take(4096).collect::<String>(),
                }
            })),
            Err(e) => Ok(json!({
                "result": {
                    "success": false,
                    "durationMs": duration_ms,
                    "error": e.to_string(),
                }
            })),
        }
    }

    fn handle_voice_ai_config(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut cfg = get_app_setting(conn, "voiceAiConfig").unwrap_or_else(|| {
                json!({
                    "audioFormat": "mp3",
                    "model": "tts-1",
                    "language": "auto",
                    "temperature": 0.7,
                    "topP": 1.0,
                    "agentId": "deepchat",
                })
            });
            if route == "config.updateVoiceAiConfig" {
                if let (Some(bm), Some(um)) = (
                    cfg.as_object_mut(),
                    input.get("updates").and_then(Value::as_object),
                ) {
                    for (k, v) in um {
                        bm.insert(k.clone(), v.clone());
                    }
                }
                set_app_setting(conn, "voiceAiConfig", &cfg, false)?;
            }
            Ok(json!({ "config": cfg }))
        })
    }

    // === Project & Environments ===
    fn list_environments_grouped(
        &self,
        conn: &rusqlite::Connection,
    ) -> Result<GroupedEnvironments, String> {
        let mut prefs: HashMap<String, (String, i64, Option<i64>, Option<i64>)> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT path, status, sort_order, archived_at, removed_at FROM new_environment_preferences",
        )
            && let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            }) {
                for (p, st, so, ar, rm) in rows.flatten() {
                    prefs.insert(p, (st, so, ar, rm));
                }
            }

        let mut env_stats: HashMap<String, (i64, i64)> = HashMap::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT path, session_count, last_used_at FROM new_environments")
            && let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
        {
            for (p, sc, lu) in rows.flatten() {
                env_stats.insert(p, (sc, lu));
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT project_dir, COUNT(*), MAX(updated_at) FROM new_sessions WHERE project_dir IS NOT NULL AND project_dir != '' GROUP BY project_dir",
        )
            && let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            }) {
                for (p, sc, lu) in rows.flatten() {
                    let entry = env_stats.entry(p).or_insert((0, 0));
                    entry.0 = entry.0.max(sc);
                    entry.1 = entry.1.max(lu);
                }
            }
        for p in prefs.keys() {
            env_stats.entry(p.clone()).or_insert((0, now_ms()));
        }

        let default_ws = self.default_chat_workspace_path();
        let mut active = Vec::new();
        let mut archived = Vec::new();
        let mut removed = Vec::new();

        for (p, (sc, lu)) in env_stats {
            let (status, sort_order, archived_at, removed_at) = prefs
                .get(&p)
                .cloned()
                .unwrap_or_else(|| ("active".into(), 2_147_483_647, None, None));
            let name = Path::new(&p)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&p)
                .to_string();
            let item = json!({
                "path": p,
                "name": name,
                "sessionCount": sc.max(0),
                "lastUsedAt": lu.max(0),
                "isTemp": Path::new(&p) == default_ws,
                "exists": Path::new(&p).exists(),
                "status": status,
                "sortOrder": sort_order,
                "archivedAt": archived_at,
                "removedAt": removed_at,
            });
            match status.as_str() {
                "archived" => archived.push((sort_order, lu, item)),
                "removed" => removed.push((sort_order, lu, item)),
                _ => active.push((sort_order, lu, item)),
            }
        }

        active.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        archived.sort_by_key(|a| std::cmp::Reverse(a.1));
        removed.sort_by_key(|a| std::cmp::Reverse(a.1));

        Ok((
            active.into_iter().map(|x| x.2).collect(),
            archived.into_iter().map(|x| x.2).collect(),
            removed.into_iter().map(|x| x.2).collect(),
        ))
    }

    fn handle_project_route(&self, route: &str, input: &Value) -> Result<Value, String> {
        let now = now_ms();
        match route {
            "project.pathExists" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                Ok(json!({ "exists": !p.is_empty() && Path::new(p).exists() }))
            }
            "project.ensureChatWorkspace" => {
                let ws = self.default_chat_workspace_path();
                let _ = fs::create_dir_all(&ws);
                let ws_str = ws.display().to_string();
                let _ = self.ws_register(&json!({ "workspacePath": ws_str }));
                Ok(json!({ "path": ws_str, "version": now }))
            }
            "project.getSnapshot" => with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT path, name, icon, last_accessed_at FROM new_projects ORDER BY last_accessed_at DESC LIMIT 50")
                    .map_err(|e| e.to_string())?;
                let projects: Vec<Value> = stmt
                    .query_map([], |r| {
                        let p: String = r.get(0)?;
                        Ok(json!({
                            "path": p,
                            "name": r.get::<_, String>(1)?,
                            "icon": r.get::<_, Option<String>>(2)?,
                            "lastAccessedAt": r.get::<_, i64>(3)?,
                            "exists": Path::new(&p).exists(),
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                let (envs, arch, rem) = self.list_environments_grouped(conn)?;
                let default_path = get_app_setting(conn, "defaultProjectPath")
                    .and_then(|v| v.as_str().map(String::from));
                let default_ws = self.default_chat_workspace_path().display().to_string();
                Ok(json!({
                    "version": now,
                    "projects": projects,
                    "environments": envs,
                    "archivedEnvironments": arch,
                    "removedEnvironments": rem,
                    "defaultProjectPath": default_path,
                    "defaultChatWorkspacePath": default_ws,
                }))
            }),
            "project.listRecent" => {
                let limit = input
                    .get("limit")
                    .and_then(Value::as_i64)
                    .unwrap_or(20)
                    .clamp(1, 200);
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT path, name, icon, last_accessed_at FROM new_projects ORDER BY last_accessed_at DESC LIMIT ?1")
                        .map_err(|e| e.to_string())?;
                    let projects: Vec<Value> = stmt
                        .query_map(params![limit], |r| {
                            let p: String = r.get(0)?;
                            Ok(json!({
                                "path": p,
                                "name": r.get::<_, String>(1)?,
                                "icon": r.get::<_, Option<String>>(2)?,
                                "lastAccessedAt": r.get::<_, i64>(3)?,
                                "exists": Path::new(&p).exists(),
                            }))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "projects": projects }))
                })
            }
            "project.listEnvironments" => {
                let status = input.get("status").and_then(Value::as_str);
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let (active, arch, rem) = self.list_environments_grouped(conn)?;
                    let envs = match status {
                        Some("archived") => arch,
                        Some("removed") => rem,
                        _ => active,
                    };
                    Ok(json!({ "environments": envs }))
                })
            }
            "project.reorderEnvironments" => {
                let paths: Vec<String> = input
                    .get("paths")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    for (idx, p) in paths.iter().enumerate() {
                        let _ = conn.execute(
                            "INSERT INTO new_environment_preferences (path, status, sort_order, updated_at)
                             VALUES (?1, 'active', ?2, ?3)
                             ON CONFLICT(path) DO UPDATE SET sort_order = excluded.sort_order, updated_at = excluded.updated_at",
                            params![p, idx as i64, now],
                        );
                    }
                    Ok(())
                })?;
                self.ctx
                    .emit("project:environments-changed", json!({ "version": now }));
                Ok(json!({ "updated": true }))
            }
            "project.archiveEnvironment" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO new_environment_preferences (path, status, archived_at, updated_at)
                         VALUES (?1, 'archived', ?2, ?2)
                         ON CONFLICT(path) DO UPDATE SET status='archived', archived_at=excluded.archived_at, updated_at=excluded.updated_at",
                        params![p, now],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })?;
                self.ctx
                    .emit("project:environments-changed", json!({ "version": now }));
                Ok(json!({ "updated": true, "version": now }))
            }
            "project.restoreEnvironment" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO new_environment_preferences (path, status, archived_at, removed_at, updated_at)
                         VALUES (?1, 'active', NULL, NULL, ?2)
                         ON CONFLICT(path) DO UPDATE SET status='active', archived_at=NULL, removed_at=NULL, updated_at=excluded.updated_at",
                        params![p, now],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })?;
                self.ctx
                    .emit("project:environments-changed", json!({ "version": now }));
                Ok(json!({ "updated": true }))
            }
            "project.removeEnvironment" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                let cleared = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    let ids = tx
                        .prepare("SELECT id FROM new_sessions WHERE project_dir = ?1")
                        .and_then(|mut stmt| {
                            stmt.query_map([p], |r| r.get::<_, String>(0))?
                                .collect::<rusqlite::Result<Vec<_>>>()
                        })
                        .map_err(|e| e.to_string())?;
                    for sid in &ids {
                        crate::sessions::set_session_project_dir(&tx, sid, None, now)?;
                    }
                    tx.execute("DELETE FROM new_projects WHERE path = ?1", params![p])
                        .map_err(|e| e.to_string())?;
                    tx.execute(
                        "INSERT INTO new_environment_preferences (path, status, removed_at, updated_at)
                         VALUES (?1, 'removed', ?2, ?2)
                         ON CONFLICT(path) DO UPDATE SET status='removed', removed_at=excluded.removed_at, updated_at=excluded.updated_at",
                        params![p, now],
                    ).map_err(|e| e.to_string())?;
                    tx.commit().map_err(|e| e.to_string())?;
                    Ok(ids)
                })?;
                self.ctx
                    .emit("project:environments-changed", json!({ "version": now }));
                Ok(json!({ "clearedSessionIds": cleared }))
            }
            "project.openDirectory" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                let opened = !p.is_empty() && self.ctx.host.open_path(p).is_ok();
                Ok(json!({ "opened": opened }))
            }
            "project.selectDirectory" => {
                let res = self.ctx.host.show_open_dialog(&json!({
                    "properties": ["openDirectory", "createDirectory"],
                }))?;
                let canceled = res.get("canceled").and_then(Value::as_bool).unwrap_or(true);
                let picked = if canceled {
                    None
                } else {
                    res.get("filePaths")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                        .map(String::from)
                };
                if let Some(ref dir) = picked {
                    let _ = self.ws_register(&json!({ "workspacePath": dir }));
                    let name = Path::new(dir)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(dir);
                    let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let _ = conn.execute(
                            "INSERT INTO new_projects (path, name, icon, last_accessed_at) VALUES (?1, ?2, NULL, ?3)
                             ON CONFLICT(path) DO UPDATE SET name = excluded.name, last_accessed_at = excluded.last_accessed_at",
                            params![dir, name, now],
                        );
                        let _ = conn.execute(
                            "INSERT INTO new_environments (path, session_count, last_used_at) VALUES (?1, 0, ?2)
                             ON CONFLICT(path) DO UPDATE SET last_used_at = excluded.last_used_at",
                            params![dir, now],
                        );
                        Ok(())
                    });
                    self.ctx
                        .emit("project:environments-changed", json!({ "version": now }));
                }
                Ok(json!({ "path": picked, "version": now }))
            }
            _ => Err(format!("unhandled project route: {route}")),
        }
    }

    // === Workspace ===
    fn ws_register(&self, input: &Value) -> Result<Value, String> {
        let p = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("");
        if p.is_empty() {
            return Ok(json!({ "registered": false }));
        }
        let canon = canonicalize_allowing_missing_leaf(Path::new(p))?;
        if let Ok(mut guard) = self.registered_workspaces.lock() {
            guard.insert(canon);
        }
        let name = Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p);
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = conn.execute(
                "INSERT INTO new_projects (path, name, icon, last_accessed_at) VALUES (?1, ?2, NULL, ?3)
                 ON CONFLICT(path) DO UPDATE SET last_accessed_at = excluded.last_accessed_at",
                params![p, name, now_ms()],
            );
            Ok(())
        });
        Ok(json!({ "registered": true }))
    }

    fn ws_unregister(&self, input: &Value) -> Result<Value, String> {
        let p = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Ok(canon) = canonicalize_allowing_missing_leaf(Path::new(p)) else {
            return Ok(json!({ "unregistered": false }));
        };
        let removed = self
            .registered_workspaces
            .lock()
            .map(|mut g| g.remove(&canon))
            .unwrap_or(false);
        Ok(json!({ "unregistered": removed }))
    }

    fn ws_watch(&self, input: &Value) -> Result<Value, String> {
        let p = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("");
        if p.is_empty() || !Path::new(p).exists() {
            return Ok(json!({ "watching": false }));
        }
        let _ = self.ws_register(input);
        let canon = fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let should_start = {
            let mut guard = self
                .active_watches
                .lock()
                .map_err(|_| "watch lock poisoned")?;
            let entry = guard
                .entry(canon.clone())
                .or_insert_with(|| (p.to_string(), 0));
            entry.0 = p.to_string();
            entry.1 += 1;
            entry.1 == 1
        };
        if should_start {
            let fs_id = format!("ws:fs:{}", canon.display());
            let _ = self.infra.watcher.watch(WatchRequest {
                id: fs_id,
                root_path: canon.display().to_string(),
                purpose: "workspace-content".into(),
                host_kind: "content".into(),
                recursive: true,
                includes: Vec::new(),
                excludes: WATCH_IGNORED_DIRS.iter().map(|s| s.to_string()).collect(),
                fallback_mode: None,
            });
            let git_dir = canon.join(".git");
            if git_dir.is_dir() {
                let git_id = format!("ws:git:{}", canon.display());
                let _ = self.infra.watcher.watch(WatchRequest {
                    id: git_id,
                    root_path: git_dir.display().to_string(),
                    purpose: "workspace-git".into(),
                    host_kind: "git".into(),
                    recursive: true,
                    includes: Vec::new(),
                    excludes: vec!["objects".into()],
                    fallback_mode: None,
                });
            }
        }
        Ok(json!({ "watching": true }))
    }

    fn ws_unwatch(&self, input: &Value) -> Result<Value, String> {
        let p = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("");
        let canon = fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let should_stop = {
            let mut guard = self
                .active_watches
                .lock()
                .map_err(|_| "watch lock poisoned")?;
            if let Some((_, count)) = guard.get_mut(&canon) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.remove(&canon);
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
                .unwatch(&format!("ws:fs:{}", canon.display()));
            self.infra
                .watcher
                .unwatch(&format!("ws:git:{}", canon.display()));
        }
        Ok(json!({ "watching": false }))
    }

    fn ws_read_dir(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        if p.is_empty() {
            return Ok(json!({ "nodes": [] }));
        }
        let target = Path::new(p);
        let _ = self.require_workspace_access(target)?;
        let entries = fs::read_dir(target).map_err(|e| format!("read_dir failed: {e}"))?;
        let mut nodes: Vec<(bool, String, Value)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if DIR_EXCLUDED_NAMES.contains(&name.as_str()) {
                continue;
            }
            let full = entry.path();
            let is_dir = full.is_dir();
            nodes.push((
                !is_dir,
                name.to_ascii_lowercase(),
                json!({
                    "name": name,
                    "path": full.display().to_string(),
                    "isDirectory": is_dir,
                }),
            ));
        }
        nodes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        Ok(json!({ "nodes": nodes.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>() }))
    }

    fn ws_read_preview(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        let path = Path::new(p);
        let resolved = self.require_workspace_access(path)?;
        if !resolved.is_file() {
            return Ok(json!({ "preview": Value::Null }));
        }
        let name = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let rel_path = self
            .relative_to_registered_root(&resolved)
            .unwrap_or_else(|| name.clone());
        if is_sensitive_workspace_path(&rel_path) {
            return Err(format!("Sensitive file access blocked: {rel_path}"));
        }
        let meta = fs::metadata(&resolved).map_err(|e| e.to_string())?;
        let size = meta.len();
        let mime = detect_mime_type(&resolved);
        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let created_iso = system_time_to_iso(meta.created().ok());
        let modified_iso = system_time_to_iso(meta.modified().ok());

        let kind = if mime == "image/svg+xml" || ext == "svg" {
            "svg"
        } else if mime.starts_with("image/") {
            "image"
        } else if mime == "application/pdf" || ext == "pdf" {
            "pdf"
        } else if mime == "text/html" || ext == "html" || ext == "htm" {
            "html"
        } else if mime == "text/markdown" || ext == "md" || ext == "mdx" {
            "markdown"
        } else if size > MAX_PREVIEW_BYTES {
            "binary"
        } else {
            "text"
        };

        let (final_kind, content) = if matches!(kind, "image" | "pdf" | "binary") {
            (kind, String::new())
        } else {
            let bytes = fs::read(&resolved).map_err(|e| e.to_string())?;
            if bytes.iter().take(4096).any(|&b| b == 0) {
                ("binary", String::new())
            } else {
                ("text_ok", String::from_utf8_lossy(&bytes).to_string())
            }
        };
        let resolved_kind = if final_kind == "text_ok" {
            kind
        } else {
            final_kind
        };
        let language = if resolved_kind == "text" && !ext.is_empty() {
            Some(ext)
        } else {
            None
        };

        Ok(json!({
            "preview": {
                "path": resolved.display().to_string(),
                "relativePath": rel_path,
                "name": name,
                "mimeType": mime,
                "kind": resolved_kind,
                "content": content,
                "language": language,
                "metadata": {
                    "fileName": name,
                    "fileSize": size,
                    "fileCreated": created_iso,
                    "fileModified": modified_iso,
                }
            }
        }))
    }

    fn ws_write_file(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        let content = input.get("content").and_then(Value::as_str).unwrap_or("");
        if p.is_empty() {
            return Err("workspace.writeFile requires path".into());
        }
        let target = Path::new(p);
        let resolved = self.require_workspace_access(target)?;
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        crate::tools::write_file_nofollow(&resolved, content.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(json!({ "written": true }))
    }

    fn ws_read_base64(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        let max_bytes = input
            .get("maxBytes")
            .and_then(Value::as_u64)
            .unwrap_or(25 * 1024 * 1024)
            .min(25 * 1024 * 1024);
        let resolved = self.require_workspace_access(Path::new(p))?;
        let rel_path = self
            .relative_to_registered_root(&resolved)
            .unwrap_or_else(|| {
                resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string()
            });
        if is_sensitive_workspace_path(&rel_path) {
            return Err(format!("Sensitive file access blocked: {rel_path}"));
        }
        let meta = fs::metadata(&resolved).map_err(|e| e.to_string())?;
        if meta.len() > max_bytes {
            return Err("file exceeds maxBytes limit".into());
        }
        let bytes = fs::read(&resolved).map_err(|e| e.to_string())?;
        Ok(json!({ "base64": BASE64.encode(&bytes), "size": bytes.len() }))
    }

    fn ws_resolve_markdown_link(&self, input: &Value) -> Result<Value, String> {
        let ws = input.get("workspacePath").and_then(Value::as_str);
        let source_file = input.get("sourceFilePath").and_then(Value::as_str);
        let raw_href = input.get("href").and_then(Value::as_str).unwrap_or("");
        let stripped = raw_href.split(['#', '?']).next().unwrap_or("").trim();
        let cleaned = stripped.strip_prefix("file://").unwrap_or(stripped);
        if cleaned.is_empty() {
            return Ok(json!({ "resolution": Value::Null }));
        }
        let candidate = if Path::new(cleaned).is_absolute() {
            PathBuf::from(cleaned)
        } else if let Some(sf) = source_file {
            Path::new(sf)
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(cleaned)
        } else if let Some(root) = ws {
            Path::new(root).join(cleaned)
        } else {
            return Ok(json!({ "resolution": Value::Null }));
        };
        if !candidate.exists() {
            return Ok(json!({ "resolution": Value::Null }));
        }
        let Ok(resolved) = self.require_workspace_access(&candidate) else {
            return Ok(json!({ "resolution": Value::Null }));
        };
        let name = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let rel = ws
            .and_then(|r| {
                let canon_r = canonicalize_allowing_missing_leaf(Path::new(r)).ok()?;
                resolved.strip_prefix(&canon_r).ok()
            })
            .map(|r| r.display().to_string())
            .unwrap_or_else(|| name.clone());
        Ok(json!({
            "resolution": {
                "path": resolved.display().to_string(),
                "name": name,
                "relativePath": rel,
                "workspaceRoot": ws,
            }
        }))
    }

    fn resolve_update_channel(&self, saved: Option<&str>) -> String {
        match saved.map(str::trim) {
            Some("stable") => "stable".to_string(),
            Some("beta") => "beta".to_string(),
            _ => default_update_channel_for_version(&self.ctx.app_version).to_string(),
        }
    }

    async fn ws_git_status(&self, input: &Value) -> Result<Value, String> {
        let ws = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if ws.is_empty() || !Path::new(&ws).exists() {
            return Ok(json!({ "state": Value::Null }));
        }
        let ws_canon = self.require_workspace_access(Path::new(&ws))?;
        tokio::task::spawn_blocking(move || {
            let Some(repo_root) = resolve_safe_git_repo_root(&ws_canon) else {
                return Ok(json!({ "state": Value::Null }));
            };
            let canon_repo_root = canonicalize_existing_or_missing_dir(&repo_root)
                .unwrap_or_else(|_| repo_root.clone());
            let ws_rel_prefix = ws_canon
                .strip_prefix(&canon_repo_root)
                .map(Path::to_path_buf)
                .unwrap_or_default();

            let status_out = run_hardened_git_command(
                &ws_canon,
                &[
                    "status",
                    "--ignore-submodules=all",
                    "--porcelain=v2",
                    "--branch",
                    "-z",
                    "-uall",
                ],
            );
            let Ok(out) = status_out else {
                return Ok(json!({ "state": Value::Null }));
            };
            if !out.status.success() {
                return Ok(json!({ "state": Value::Null }));
            }

            let tokens: Vec<&[u8]> = out.stdout.split(|&b| b == 0).collect();
            let mut branch: Option<String> = None;
            let mut detached = false;
            let mut unborn = false;
            let mut upstream: Option<String> = None;
            let mut has_ab = false;
            let mut ahead: i64 = 0;
            let mut behind: i64 = 0;
            let mut changes = Vec::new();

            let logical_ws_root = Path::new(&ws);
            let mut i = 0usize;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok.is_empty() {
                    i += 1;
                    continue;
                }
                let s = String::from_utf8_lossy(tok);
                if let Some(oid) = s.strip_prefix("# branch.oid ") {
                    unborn = oid.trim() == "(initial)";
                    i += 1;
                    continue;
                }
                if let Some(head) = s.strip_prefix("# branch.head ") {
                    let head = head.trim();
                    if head == "(detached)" {
                        detached = true;
                        branch = None;
                    } else if !head.is_empty() {
                        detached = false;
                        branch = Some(head.to_string());
                    }
                    i += 1;
                    continue;
                }
                if let Some(up) = s.strip_prefix("# branch.upstream ") {
                    let up = up.trim();
                    if !up.is_empty() {
                        upstream = Some(up.to_string());
                    }
                    i += 1;
                    continue;
                }
                if let Some(ab) = s.strip_prefix("# branch.ab ") {
                    has_ab = true;
                    for part in ab.split_whitespace() {
                        if let Some(a) = part.strip_prefix('+') {
                            ahead = a.parse::<i64>().unwrap_or(0).abs();
                        } else if let Some(b) = part.strip_prefix('-') {
                            behind = b.parse::<i64>().unwrap_or(0).abs();
                        }
                    }
                    i += 1;
                    continue;
                }
                if s.starts_with("# ") {
                    i += 1;
                    continue;
                }

                let parsed_entry: Option<(String, String, String, Option<String>)> =
                    if s.starts_with("1 ") {
                        let parts: Vec<&str> = s.splitn(9, ' ').collect();
                        if parts.len() == 9 && parts[1].len() >= 2 {
                            let x = parts[1][0..1].to_string();
                            let y = parts[1][1..2].to_string();
                            Some((x, y, parts[8].to_string(), None))
                        } else {
                            None
                        }
                    } else if s.starts_with("2 ") {
                        let parts: Vec<&str> = s.splitn(10, ' ').collect();
                        if parts.len() == 10 && parts[1].len() >= 2 {
                            let x = parts[1][0..1].to_string();
                            let y = parts[1][1..2].to_string();
                            let prev = if i + 1 < tokens.len() {
                                i += 1;
                                Some(String::from_utf8_lossy(tokens[i]).to_string())
                            } else {
                                None
                            };
                            Some((x, y, parts[9].to_string(), prev))
                        } else {
                            None
                        }
                    } else if s.starts_with("u ") {
                        let parts: Vec<&str> = s.splitn(11, ' ').collect();
                        if parts.len() == 11 && parts[1].len() >= 2 {
                            let x = parts[1][0..1].to_string();
                            let y = parts[1][1..2].to_string();
                            Some((x, y, parts[10].to_string(), None))
                        } else {
                            None
                        }
                    } else {
                        s.strip_prefix("? ").map(|untracked| {
                            (
                                "?".to_string(),
                                "?".to_string(),
                                untracked.to_string(),
                                None,
                            )
                        })
                    };

                if let Some((x_raw, y_raw, rel_raw, prev_path)) = parsed_entry {
                    let rel = rel_raw.trim_end_matches('/').replace('\\', "/");
                    if rel.is_empty() {
                        i += 1;
                        continue;
                    }
                    // Map repo-relative entries inside the opened workspace back onto the logical
                    // workspace alias root, and scope out entries outside a selected subdirectory
                    // workspace so counts, changes list, and file tree badges stay consistent.
                    let rel_to_ws = if ws_rel_prefix.as_os_str().is_empty() {
                        PathBuf::from(&rel)
                    } else {
                        match Path::new(&rel).strip_prefix(&ws_rel_prefix) {
                            Ok(sub_rel) => sub_rel.to_path_buf(),
                            Err(_) => {
                                i += 1;
                                continue;
                            }
                        }
                    };
                    let mut display_path = logical_ws_root.to_path_buf();
                    for comp in rel_to_ws.components() {
                        if let std::path::Component::Normal(seg) = comp {
                            display_path.push(seg);
                        }
                    }

                    let x_norm = if x_raw == "." { " " } else { x_raw.as_str() };
                    let y_norm = if y_raw == "." { " " } else { y_raw.as_str() };
                    let change_type = classify_git_change(x_norm, y_norm);
                    let staged_status = if x_norm == " " || x_norm == "?" {
                        Value::Null
                    } else {
                        json!(x_norm)
                    };
                    let unstaged_status = if y_norm == " " {
                        Value::Null
                    } else {
                        json!(y_norm)
                    };
                    changes.push(json!({
                        "path": display_path.display().to_string(),
                        "relativePath": rel,
                        "previousPath": prev_path.map(|p| p.replace('\\', "/")),
                        "stagedStatus": staged_status,
                        "unstagedStatus": unstaged_status,
                        "type": change_type,
                    }));
                }
                i += 1;
            }

            let upstream_gone = upstream.is_some() && !has_ab && !unborn;
            Ok(json!({
                "state": {
                    "workspacePath": ws,
                    "branch": branch,
                    "detached": detached,
                    "upstream": upstream,
                    "upstreamGone": upstream_gone,
                    "ahead": ahead,
                    "behind": behind,
                    "changes": changes,
                }
            }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn ws_git_diff(&self, input: &Value) -> Result<Value, String> {
        let ws = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let file_path = input
            .get("filePath")
            .and_then(Value::as_str)
            .map(String::from);
        if ws.is_empty() || !Path::new(&ws).exists() {
            return Ok(json!({ "diff": Value::Null }));
        }
        let ws_canon = self.require_workspace_access(Path::new(&ws))?;
        tokio::task::spawn_blocking(move || {
            let Some(repo_root) = resolve_safe_git_repo_root(&ws_canon) else {
                return Ok(json!({ "diff": Value::Null }));
            };
            let canon_repo_root = canonicalize_existing_or_missing_dir(&repo_root)
                .unwrap_or_else(|_| repo_root.clone());
            let rel_path = match file_path.as_ref() {
                Some(fp) => {
                    let candidate = if Path::new(fp).is_absolute() {
                        PathBuf::from(fp)
                    } else {
                        Path::new(&ws).join(fp)
                    };
                    // Separate workspace boundary validation from Git path calculation:
                    // resolve only ancestor directories so the leaf symlink entry name (`120000`)
                    // is preserved, then separately verify that any symlink target stays within
                    // the authorized workspace.
                    let canonical_entry_path = resolve_path_preserving_leaf(&candidate)?;
                    if !canonical_entry_path.starts_with(&ws_canon) {
                        return Err(format!(
                            "workspace access denied: path is outside workspace ({fp})"
                        ));
                    }
                    let access_target = resolve_symlink_target_for_access(&canonical_entry_path)?;
                    if !access_target.starts_with(&ws_canon) {
                        return Err(format!(
                            "workspace access denied: symlink target escapes workspace ({fp})"
                        ));
                    }
                    let stripped = canonical_entry_path
                        .strip_prefix(&canon_repo_root)
                        .map_err(|_| {
                            format!(
                                "cannot resolve repo-relative path for `{fp}` under repository root"
                            )
                        })?;
                    let rel = stripped.to_string_lossy().replace('\\', "/");
                    if rel.is_empty() || Path::new(&rel).is_absolute() {
                        return Err(format!("invalid repo-relative path resolved for `{fp}`"));
                    }
                    Some(rel)
                }
                None => None,
            };
            // `rel_path` is relative to `canon_repo_root`, so Git must run there when a file is
            // selected even if `ws` is a subfolder or symlink alias of the repository (#2785).
            let cwd = if rel_path.is_some() {
                canon_repo_root.as_path()
            } else {
                ws_canon.as_path()
            };
            let run_git_stdout = |args: &[&str]| -> String {
                run_hardened_git_command(cwd, args)
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string())
                    .unwrap_or_default()
            };
            let (staged, mut unstaged) = if let Some(ref rel) = rel_path {
                let literal = format!(":(literal){rel}");
                let s = run_git_stdout(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--ignore-submodules=all",
                    "--cached",
                    "--find-renames",
                    "--",
                    &literal,
                ]);
                let u = run_git_stdout(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--ignore-submodules=all",
                    "--find-renames",
                    "--",
                    &literal,
                ]);
                (s, u)
            } else {
                (
                    run_git_stdout(&[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--ignore-submodules=all",
                        "--cached",
                        "--find-renames",
                    ]),
                    run_git_stdout(&[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--ignore-submodules=all",
                        "--find-renames",
                    ]),
                )
            };
            // Verify the file is untracked via `git ls-files --others --exclude-standard` before
            // building a `--no-index` diff against `/dev/null`.
            if unstaged.is_empty()
                && staged.is_empty()
                && let Some(ref rel) = rel_path
            {
                let literal = format!(":(literal){rel}");
                let untracked =
                    run_git_stdout(&["ls-files", "--others", "--exclude-standard", "--", &literal]);
                if !untracked.trim().is_empty() {
                    let null_dev = if cfg!(target_os = "windows") {
                        "NUL"
                    } else {
                        "/dev/null"
                    };
                    if let Ok(out) = run_hardened_git_command(
                        cwd,
                        &[
                            "diff",
                            "--no-index",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--",
                            null_dev,
                            rel,
                        ],
                    ) && (out.status.success() || out.status.code() == Some(1))
                    {
                        unstaged = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
                    }
                }
            }
            Ok(json!({
                "diff": {
                    "workspacePath": ws,
                    "filePath": file_path,
                    "relativePath": rel_path,
                    "staged": staged,
                    "unstaged": unstaged,
                }
            }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn ws_search_files(&self, input: &Value) -> Result<Value, String> {
        let ws = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let query = input
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if ws.is_empty() || !Path::new(&ws).exists() {
            return Ok(json!({ "nodes": [] }));
        }
        let _ = self.require_workspace_access(Path::new(&ws))?;
        let nodes = tokio::task::spawn_blocking(move || search_workspace_nodes(&ws, &query))
            .await
            .map_err(|e| e.to_string())??;
        Ok(json!({ "nodes": nodes }))
    }

    fn ws_open_native(&self, route: &str, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        if p.is_empty() {
            return Ok(json!({ "opened": false, "revealed": false }));
        }
        let _ = self.require_workspace_access(Path::new(p))?;
        if route == "workspace.revealFileInFolder" {
            let ok = self.ctx.host.reveal_in_folder(p).is_ok();
            return Ok(json!({ "revealed": ok }));
        }
        if route == "workspace.openFileWithApp"
            && let Some(app_id) = input
                .get("appId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            #[cfg(target_os = "macos")]
            {
                let ok = Command::new("/usr/bin/open")
                    .args(["-a", app_id, p])
                    .status()
                    .is_ok_and(|s| s.success());
                return Ok(json!({ "opened": ok }));
            }
            #[cfg(not(target_os = "macos"))]
            {
                let ok = Command::new(app_id).arg(p).spawn().is_ok();
                return Ok(json!({ "opened": ok }));
            }
        }
        let ok = self.ctx.host.open_path(p).is_ok();
        Ok(json!({ "opened": ok }))
    }

    fn ws_list_open_apps(&self, _input: &Value) -> Result<Value, String> {
        #[allow(unused_mut)]
        let mut apps: Vec<Value> = Vec::new();
        #[cfg(target_os = "macos")]
        {
            for (id, name, kind, bundle) in [
                (
                    "Visual Studio Code",
                    "VS Code",
                    "editor",
                    "/Applications/Visual Studio Code.app",
                ),
                ("Cursor", "Cursor", "editor", "/Applications/Cursor.app"),
                ("Zed", "Zed", "editor", "/Applications/Zed.app"),
                (
                    "Terminal",
                    "Terminal",
                    "terminal",
                    "/System/Applications/Utilities/Terminal.app",
                ),
            ] {
                if Path::new(bundle).exists() {
                    apps.push(json!({ "id": id, "name": name, "kind": kind }));
                }
            }
        }
        Ok(json!({ "apps": apps }))
    }

    fn relative_to_registered_root(&self, target: &Path) -> Option<String> {
        let resolved = canonicalize_allowing_missing_leaf(target).ok()?;
        let guard = self.registered_workspaces.lock().ok()?;
        let closest = guard
            .iter()
            .filter(|root| resolved.starts_with(root))
            .max_by_key(|root| root.as_os_str().len())?;
        let rel = resolved.strip_prefix(closest).ok()?;
        Some(rel.to_string_lossy().replace('\\', "/"))
    }
}

fn default_update_channel_for_version(version: &str) -> &'static str {
    let core_and_pre = version.trim().split('+').next().unwrap_or("");
    if core_and_pre
        .split_once('-')
        .is_some_and(|(_, pre)| !pre.trim().is_empty())
    {
        "beta"
    } else {
        "stable"
    }
}

fn canonicalize_existing_or_missing_dir(dir: &Path) -> Result<PathBuf, String> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = dir.to_path_buf();
    loop {
        match fs::symlink_metadata(&cur) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cur.file_name() else {
                    return Err(format!("cannot resolve ancestor for {}", dir.display()));
                };
                if name == ".." {
                    return Err("parent traversal not allowed in non-existent path".into());
                }
                tail.push(name.to_os_string());
                let Some(parent) = cur.parent() else {
                    return Err(format!("cannot resolve ancestor for {}", dir.display()));
                };
                if parent == cur {
                    return Err(format!("cannot resolve ancestor for {}", dir.display()));
                }
                cur = parent.to_path_buf();
            }
            Err(e) => {
                return Err(format!(
                    "failed inspecting ancestor `{}`: {e}",
                    cur.display()
                ));
            }
        }
    }
    let mut resolved = fs::canonicalize(&cur)
        .map_err(|e| format!("failed resolving ancestor `{}`: {e}", cur.display()))?;
    for part in tail.into_iter().rev() {
        for comp in Path::new(&part).components() {
            match comp {
                std::path::Component::Normal(c) => resolved.push(c),
                _ => return Err("invalid path component".into()),
            }
        }
    }
    Ok(resolved)
}

/// Resolves ancestor directory symlinks (e.g. `/tmp` -> `/private/tmp` or custom workspace alias)
/// while preserving the final path entry name so tracked symlinks are diffed as `120000` entries
/// rather than dereferenced to their target file.
fn resolve_path_preserving_leaf(path: &Path) -> Result<PathBuf, String> {
    let last_normal = match path.components().next_back() {
        Some(std::path::Component::Normal(seg)) => seg,
        _ => return Err(format!("invalid file path leaf: {}", path.display())),
    };
    let Some(parent) = path.parent() else {
        return Err(format!("path has no parent directory: {}", path.display()));
    };
    if parent == path || parent.as_os_str().is_empty() {
        return Err(format!(
            "path has no resolvable parent directory: {}",
            path.display()
        ));
    }
    let canon_parent = canonicalize_existing_or_missing_dir(parent)?;
    Ok(canon_parent.join(last_normal))
}

fn resolve_target_with_missing_tail(base_dir: &Path, raw_target: &Path) -> Result<PathBuf, String> {
    let mut cur = if raw_target.is_absolute() {
        PathBuf::new()
    } else {
        base_dir.to_path_buf()
    };
    for comp in raw_target.components() {
        match comp {
            std::path::Component::Prefix(p) => cur.push(p.as_os_str()),
            std::path::Component::RootDir => cur.push(std::path::MAIN_SEPARATOR_STR),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if let Ok(canon) = fs::canonicalize(&cur) {
                    cur = canon;
                }
                cur.pop();
            }
            std::path::Component::Normal(seg) => {
                cur.push(seg);
                if fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink())
                    && let Ok(canon) = fs::canonicalize(&cur)
                {
                    cur = canon;
                }
            }
        }
    }
    canonicalize_existing_or_missing_dir(&cur)
}

/// Resolves a canonical entry path's ultimate symlink target (handling both existing and dangling
/// symlinks) for workspace boundary verification. Deleted non-symlink entries return themselves.
fn resolve_symlink_target_for_access(canonical_entry_path: &Path) -> Result<PathBuf, String> {
    match fs::symlink_metadata(canonical_entry_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(canonical_entry_path.to_path_buf());
        }
        Err(e) => {
            return Err(format!(
                "failed inspecting `{}`: {e}",
                canonical_entry_path.display()
            ));
        }
        Ok(meta) if !meta.file_type().is_symlink() => {
            return Ok(canonical_entry_path.to_path_buf());
        }
        Ok(_) => {}
    }

    let mut probe = canonical_entry_path.to_path_buf();
    let mut seen = HashSet::new();
    for _ in 0..8 {
        if let Ok(real) = fs::canonicalize(&probe) {
            return Ok(real);
        }
        if !seen.insert(probe.clone()) {
            return Err(format!("symlink cycle detected at {}", probe.display()));
        }
        match fs::symlink_metadata(&probe) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let raw_target = fs::read_link(&probe)
                    .map_err(|e| format!("failed reading symlink `{}`: {e}", probe.display()))?;
                let base_dir = probe
                    .parent()
                    .ok_or_else(|| format!("symlink has no parent: {}", probe.display()))?;
                probe = resolve_target_with_missing_tail(base_dir, &raw_target)?;
            }
            Ok(_) => return canonicalize_existing_or_missing_dir(&probe),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return canonicalize_existing_or_missing_dir(&probe);
            }
            Err(e) => {
                return Err(format!(
                    "failed inspecting symlink target `{}`: {e}",
                    probe.display()
                ));
            }
        }
    }
    Err(format!(
        "too many symlink hops while resolving {}",
        canonical_entry_path.display()
    ))
}

fn canonicalize_allowing_missing_leaf(path: &Path) -> Result<PathBuf, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return fs::canonicalize(path)
                .map_err(|e| format!("failed resolving path `{}`: {e}", path.display()));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!("failed inspecting path `{}`: {e}", path.display()));
        }
    }

    let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        match fs::symlink_metadata(&cur) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cur.file_name() else {
                    return Err(format!("cannot resolve ancestor for {}", path.display()));
                };
                if name == ".." {
                    return Err("parent traversal not allowed in non-existent target".into());
                }
                tail_parts.push(name.to_os_string());
                let Some(parent) = cur.parent() else {
                    return Err(format!("cannot resolve ancestor for {}", path.display()));
                };
                if parent == cur {
                    return Err(format!("cannot resolve ancestor for {}", path.display()));
                }
                cur = parent.to_path_buf();
            }
            Err(e) => {
                return Err(format!(
                    "failed inspecting ancestor `{}`: {e}",
                    cur.display()
                ));
            }
        }
    }

    let mut resolved = fs::canonicalize(&cur)
        .map_err(|e| format!("failed resolving ancestor `{}`: {e}", cur.display()))?;
    for part in tail_parts.into_iter().rev() {
        for comp in Path::new(&part).components() {
            match comp {
                std::path::Component::Normal(c) => resolved.push(c),
                _ => return Err("invalid path component".into()),
            }
        }
    }
    Ok(resolved)
}

fn run_hardened_git_command(cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    #[cfg(windows)]
    let git_bin = crate::tools::resolve_windows_program("git.exe")
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::NotFound, e))?;
    #[cfg(not(windows))]
    let git_bin = PathBuf::from("git");

    let dev_null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let hooks_cfg = format!("core.hooksPath={dev_null}");

    Command::new(git_bin)
        .current_dir(cwd)
        .args([
            "--no-pager",
            "-c",
            "safe.bareRepository=explicit",
            "-c",
            "core.quotePath=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            &hooks_cfg,
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_EXTERNAL_DIFF")
        .output()
}

fn has_untrusted_git_filter_config(raw: &[u8]) -> bool {
    let tokens: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
    let mut i = 0usize;
    while i + 1 < tokens.len() {
        let scope = String::from_utf8_lossy(tokens[i]).to_ascii_lowercase();
        let key = String::from_utf8_lossy(tokens[i + 1]).to_ascii_lowercase();
        if matches!(scope.as_str(), "local" | "worktree")
            && key.starts_with("filter.")
            && (key.ends_with(".clean") || key.ends_with(".process"))
        {
            return true;
        }
        i += 2;
    }
    false
}

fn resolve_safe_git_repo_root(ws: &Path) -> Option<PathBuf> {
    let top = run_hardened_git_command(ws, &["rev-parse", "--show-toplevel"]).ok()?;
    if !top.status.success() {
        return None;
    }
    let repo_root_str = String::from_utf8_lossy(&top.stdout)
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    // Git can execute configured local/worktree `filter.*.clean` or `filter.*.process`
    // commands even during read-only `status`/`diff`. Reject repos with untrusted filters.
    let cfg = run_hardened_git_command(
        ws,
        &["config", "--null", "--show-scope", "--name-only", "--list"],
    )
    .ok()?;
    if !cfg.status.success() || has_untrusted_git_filter_config(&cfg.stdout) {
        return None;
    }
    Some(PathBuf::from(repo_root_str))
}

fn classify_git_change(x: &str, y: &str) -> &'static str {
    if x == "?" && y == "?" {
        return "untracked";
    }
    if x == "!" && y == "!" {
        return "ignored";
    }
    if x == "U" || y == "U" || (x == "A" && y == "A") || (x == "D" && y == "D") {
        return "unmerged";
    }
    match (x, y) {
        ("R", _) | (_, "R") => "renamed",
        ("C", _) | (_, "C") => "copied",
        ("A", _) | (_, "A") => "added",
        ("D", _) | (_, "D") => "deleted",
        _ => "modified",
    }
}

fn format_language_response(requested: &str) -> Value {
    let locale = if requested == "system" || requested.is_empty() {
        "zh-CN"
    } else {
        requested
    };
    let lower = locale.to_ascii_lowercase();
    let direction = if lower.starts_with("ar") || lower.starts_with("he") || lower.starts_with("fa")
    {
        "rtl"
    } else {
        "ltr"
    };
    json!({
        "requestedLanguage": requested,
        "locale": locale,
        "direction": direction,
    })
}

fn normalize_command_shell_config(raw: Value) -> Value {
    let pref = raw
        .get("preference")
        .or_else(|| raw.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("auto");
    let valid = match pref {
        "auto" | "bash" | "zsh" | "fish" | "windows-powershell" | "powershell-core" | "cmd"
        | "git-bash" | "wsl" => pref,
        _ => "auto",
    };
    let mut out = json!({ "preference": valid });
    if let Some(ov) = raw
        .get("gitBashExecutableOverride")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out["gitBashExecutableOverride"] = json!(ov);
    }
    out
}

fn check_command_shell_availability() -> Value {
    #[cfg(target_os = "windows")]
    {
        let git_bash = [
            "C:\\Program Files\\Git\\bin\\bash.exe",
            "C:\\Program Files (x86)\\Git\\bin\\bash.exe",
        ]
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .map(|exe| json!({ "supported": true, "available": true, "executable": exe, "source": "common-path" }))
        .unwrap_or_else(|| json!({ "supported": true, "available": false, "error": "not-found" }));
        let wsl = if Path::new("C:\\Windows\\System32\\wsl.exe").is_file() {
            json!({ "supported": true, "available": true, "distribution": "default" })
        } else {
            json!({ "supported": true, "available": false, "error": "not-installed" })
        };
        json!({ "gitBash": git_bash, "wsl": wsl })
    }
    #[cfg(not(target_os = "windows"))]
    {
        json!({
            "gitBash": { "supported": false, "available": false, "error": "unsupported-platform" },
            "wsl": { "supported": false, "available": false, "error": "unsupported-platform" },
        })
    }
}

fn enumerate_system_fonts() -> Vec<String> {
    let mut fonts: Vec<String> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        for dir in ["/System/Library/Fonts", "/Library/Fonts"] {
            if let Ok(entries) = fs::read_dir(dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if matches!(
                        p.extension().and_then(|s| s.to_str()),
                        Some("ttf" | "otf" | "ttc")
                    ) && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                        && !stem.starts_with('.')
                    {
                        fonts.push(stem.to_string());
                    }
                }
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(out) = Command::new("fc-list").args([":", "family"]).output() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(first) = line.split(',').next() {
                    let t = first.trim();
                    if !t.is_empty() {
                        fonts.push(t.to_string());
                    }
                }
            }
        }
    }
    for fallback in [
        "SF Pro Text",
        "Inter",
        "JetBrains Mono",
        "PingFang SC",
        "Noto Sans SC",
        "Consolas",
        "Menlo",
    ] {
        fonts.push(fallback.to_string());
    }
    fonts.sort();
    fonts.dedup();
    fonts
}

fn detect_total_memory_bytes() -> u64 {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("sysctl").args(["-n", "hw.memsize"]).output()
            && let Ok(v) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>()
        {
            return v;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(txt) = fs::read_to_string("/proc/meminfo") {
            for line in txt.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb) = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        return kb * 1024;
                    }
                }
            }
        }
    }
    0
}

fn system_time_to_iso(t: Option<std::time::SystemTime>) -> String {
    let ms = t
        .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(now_ms);
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

pub(crate) fn resolved_agent_config(
    conn: &rusqlite::Connection,
    agent_id: &str,
) -> Result<Value, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT config_json FROM agents WHERE id = ?1",
            params![agent_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let mut cfg = raw
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(m) = cfg.as_object_mut() {
        // Match DEFAULT_DISABLED_AGENT_TOOLS, including the legacy schedule alias.
        if !m.get("disabledAgentTools").is_some_and(Value::is_array) {
            m.insert(
                "disabledAgentTools".into(),
                json!(["schedule", "html_render", "html_render_section"]),
            );
        }
        for key in [
            "autoCompactionEnabled",
            "autoCompactionTriggerThreshold",
            "autoCompactionRetainRecentPairs",
        ] {
            if !m.contains_key(key)
                && let Some(value) = get_app_setting(conn, key)
            {
                m.insert(key.into(), value);
            }
        }
        if !m.contains_key("defaultModel")
            && let Some(dm) = get_app_setting(conn, "defaultModel")
                .or_else(|| get_app_setting(conn, "preferredModel"))
        {
            m.insert("defaultModel".into(), dm);
        }
        if !m.contains_key("defaultProjectPath")
            && let Some(dp) = get_app_setting(conn, "defaultProjectPath")
        {
            m.insert("defaultProjectPath".into(), dp);
        }
        if !m.contains_key("systemPrompt")
            && let Some(sp) = get_app_setting(conn, "default_system_prompt")
        {
            m.insert("systemPrompt".into(), sp);
        }
    }
    Ok(cfg)
}

pub(crate) fn normalize_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn normalize_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::OAuthManager;
    use crate::runtime_ctx::{CoreRuntimeContext, StandaloneHostBridge};
    use crate::schema::open_main_db_handle;

    fn make_test_config_service_with_version(
        tmp: &Path,
        app_version: &str,
    ) -> ConfigWorkspaceService {
        let storage = Arc::new(
            StorageRuntime::start_in_process(tmp.to_path_buf()).expect("start test storage"),
        );
        let handle = open_main_db_handle(&storage, None, None).expect("open main db");
        let infra = Arc::new(InfraServices::new(
            tmp.to_path_buf(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        ));
        let ctx = Arc::new(CoreRuntimeContext::new(
            tmp.to_path_buf(),
            tmp.to_path_buf(),
            tmp.to_path_buf(),
            app_version.into(),
            None,
            Arc::new(|_, _| {}),
            Arc::new(StandaloneHostBridge),
        ));
        let oauth = Arc::new(OAuthManager::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
        ));
        let providers = Arc::new(ProviderCatalogService::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
            oauth,
        ));
        ConfigWorkspaceService::new(storage, handle, infra, ctx, providers)
    }

    fn make_test_config_service(tmp: &Path) -> ConfigWorkspaceService {
        make_test_config_service_with_version(tmp, "0.0.0-test")
    }

    #[tokio::test]
    async fn saved_custom_proxy_routes_through_the_selected_listener() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_config_service(tmp.path());
        let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/models", origin.local_addr().unwrap());
        let address = format!("http://{}", proxy.local_addr().unwrap());
        let load = |saved: &str| {
            with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
                set_app_setting(conn, "proxyMode", &json!("custom"), false)?;
                set_app_setting(conn, "customProxyUrl", &json!(saved), false)
            })
            .unwrap();
            svc.hydrate_proxy_from_db();
        };
        load(&format!("  {address} "));
        let request = svc.ctx.http_client(3).unwrap().get(url);
        tokio::select! {
            result = proxy.accept() => { result.unwrap(); },
            _ = origin.accept() => panic!("Bypassed the saved custom proxy"),
            _ = request.send() => panic!("Expected a proxy connection"),
        }
        for invalid in ["", "http://user:secret@localhost:99999"] {
            load(invalid);
            assert_eq!(
                svc.ctx.http_client(3).unwrap_err(),
                "Invalid custom proxy URL"
            );
        }
        svc.handle_route("config.setProxyMode", &json!({"mode":"none"}))
            .await
            .unwrap()
            .unwrap();
        assert!(svc.ctx.http_client(3).is_ok());
    }

    #[tokio::test]
    async fn custom_proxy_accepts_local_authorities_and_rejects_invalid_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_config_service(tmp.path());
        let set = |url: &str| json!({"url":url});
        let route = "config.setCustomProxyUrl";
        let local = "https://user:pass@[::1]:8443/";
        for url in ["http://localhost", "http://proxy:7890", local] {
            svc.handle_route(route, &set(url)).await.unwrap().unwrap();
            assert_eq!(svc.ctx.proxy_settings().custom_proxy_url, url);
        }
        for bad in [
            "http:localhost",
            " http://localhost:7890 ",
            "http://[::1]:",
            "http://-bad:80",
            "http://proxy:0",
            "http://user:pass@localhost:99999",
            "http://[::1]/path",
        ] {
            assert!(svc.handle_route(route, &set(bad)).await.unwrap().is_err());
        }
        let saved = svc
            .handle_route("config.getProxySettings", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved["customProxyUrl"], local);
        assert_eq!(svc.ctx.proxy_settings().custom_proxy_url, local);
        svc.handle_route(route, &set("")).await.unwrap().unwrap();
        assert!(svc.ctx.proxy_settings().custom_proxy_url.is_empty());
    }

    #[test]
    fn sensitive_workspace_path_blocks_secrets_and_allows_env_example() {
        assert!(is_sensitive_workspace_path(".env"));
        assert!(is_sensitive_workspace_path("config/.env.local"));
        assert!(is_sensitive_workspace_path("certs/server.pem"));
        assert!(is_sensitive_workspace_path("tls/private.key"));
        assert!(is_sensitive_workspace_path("aws/credentials"));
        assert!(is_sensitive_workspace_path("config/secret.yaml"));
        assert!(is_sensitive_workspace_path("db_password.txt"));
        assert!(is_sensitive_workspace_path("secret/.env.example"));

        assert!(!is_sensitive_workspace_path(".env.example"));
        assert!(!is_sensitive_workspace_path("config/.env.example"));
        assert!(!is_sensitive_workspace_path("README.md"));
        assert!(!is_sensitive_workspace_path("src/keyboard.ts"));
    }

    #[cfg(unix)]
    #[test]
    fn canonicalize_allowing_missing_leaf_rejects_dangling_symlink() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let dangling = tmp.path().join("dangling.txt");
        symlink(tmp.path().join("missing-target.txt"), &dangling).unwrap();
        assert!(canonicalize_allowing_missing_leaf(&dangling).is_err());

        let valid_new = tmp.path().join("nested/new-file.txt");
        let resolved = canonicalize_allowing_missing_leaf(&valid_new).unwrap();
        assert!(resolved.ends_with("nested/new-file.txt"));
    }

    #[test]
    fn relative_to_registered_root_prefers_longest_matching_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let outer = tmp.path().join("repo");
        let inner = outer.join("packages/app");
        fs::create_dir_all(&inner).unwrap();
        let file = inner.join("src/index.ts");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "export {}\n").unwrap();

        let svc = make_test_config_service(tmp.path());
        svc.ws_register(&json!({ "workspacePath": outer.to_str().unwrap() }))
            .unwrap();
        svc.ws_register(&json!({ "workspacePath": inner.to_str().unwrap() }))
            .unwrap();

        assert_eq!(
            svc.relative_to_registered_root(&file).as_deref(),
            Some("src/index.ts")
        );
    }

    #[test]
    fn preview_and_base64_block_sensitive_files_including_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let env_file = ws.join(".env");
        let example_file = ws.join(".env.example");
        fs::write(&env_file, "API_KEY=supersecret\n").unwrap();
        fs::write(&example_file, "API_KEY=changeme\n").unwrap();

        let svc = make_test_config_service(tmp.path());
        svc.ws_register(&json!({ "workspacePath": ws.to_str().unwrap() }))
            .unwrap();

        assert!(
            svc.ws_read_preview(&json!({ "path": env_file.to_str().unwrap() }))
                .is_err()
        );
        assert!(
            svc.ws_read_base64(&json!({ "path": env_file.to_str().unwrap() }))
                .is_err()
        );

        let ok_prev = svc
            .ws_read_preview(&json!({ "path": example_file.to_str().unwrap() }))
            .unwrap();
        assert_eq!(ok_prev["preview"]["content"], json!("API_KEY=changeme\n"));
        assert!(
            svc.ws_read_base64(&json!({ "path": example_file.to_str().unwrap() }))
                .is_ok()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let disguise = ws.join("notes.txt");
            symlink(&env_file, &disguise).unwrap();
            assert!(
                svc.ws_read_preview(&json!({ "path": disguise.to_str().unwrap() }))
                    .is_err(),
                "symlink pointing to .env must be blocked after canonicalization"
            );
            assert!(
                svc.ws_read_base64(&json!({ "path": disguise.to_str().unwrap() }))
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn git_status_and_diff_support_repo_subfolders_literal_brackets_and_filter_guard() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let sub = repo.join("packages/app");
        fs::create_dir_all(&sub).unwrap();

        let run_git = |args: &[&str]| {
            let st = Command::new("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .expect("git must be available");
            assert!(st.success(), "git {:?} failed", args);
        };
        run_git(&["init", "-q"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);

        let tracked = sub.join("tracked.txt");
        let untracked = sub.join("untracked.txt");
        let bracketed = sub.join("[id].txt");
        let sibling = sub.join("i.txt");
        fs::write(&tracked, "staged\n").unwrap();
        fs::write(&bracketed, "selected\n").unwrap();
        fs::write(&sibling, "sibling\n").unwrap();
        run_git(&["add", "--all"]);
        fs::write(&tracked, "unstaged\n").unwrap();
        fs::write(&untracked, "untracked\n").unwrap();

        let svc = make_test_config_service(tmp.path());
        svc.ws_register(&json!({ "workspacePath": sub.to_str().unwrap() }))
            .unwrap();

        // 1. Subfolder status maps paths back onto the logical workspace root (`sub`)
        let status = svc
            .ws_git_status(&json!({ "workspacePath": sub.to_str().unwrap() }))
            .await
            .unwrap();
        let changes = status["state"]["changes"].as_array().unwrap();
        let paths: Vec<PathBuf> = changes
            .iter()
            .filter_map(|c| c["path"].as_str().map(PathBuf::from))
            .collect();
        assert!(
            paths.contains(&tracked),
            "expected {tracked:?} in {paths:?}"
        );
        assert!(
            paths.contains(&untracked),
            "expected {untracked:?} in {paths:?}"
        );

        // 2. Subfolder tracked & untracked diffs work cleanly (#2785)
        let tracked_diff = svc
            .ws_git_diff(&json!({
                "workspacePath": sub.to_str().unwrap(),
                "filePath": tracked.to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert!(
            tracked_diff["diff"]["staged"]
                .as_str()
                .unwrap()
                .contains("+staged")
        );
        assert!(
            tracked_diff["diff"]["unstaged"]
                .as_str()
                .unwrap()
                .contains("+unstaged")
        );

        let untracked_diff = svc
            .ws_git_diff(&json!({
                "workspacePath": sub.to_str().unwrap(),
                "filePath": untracked.to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert!(
            untracked_diff["diff"]["unstaged"]
                .as_str()
                .unwrap()
                .contains("+untracked")
        );

        // 3. Literal pathspec prevents `[id].txt` from matching sibling `i.txt`
        let bracket_diff = svc
            .ws_git_diff(&json!({
                "workspacePath": sub.to_str().unwrap(),
                "filePath": bracketed.to_str().unwrap(),
            }))
            .await
            .unwrap();
        let b_staged = bracket_diff["diff"]["staged"].as_str().unwrap();
        assert!(b_staged.contains("+selected"));
        assert!(!b_staged.contains("+sibling"));

        // 4. Local filter.*.clean config causes resolve_safe_git_repo_root to fail closed (#2760)
        run_git(&["config", "filter.evil.clean", "touch pwned"]);
        assert!(resolve_safe_git_repo_root(&sub).is_none());
        let blocked_status = svc
            .ws_git_status(&json!({ "workspacePath": sub.to_str().unwrap() }))
            .await
            .unwrap();
        assert!(blocked_status["state"].is_null());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn g01_git_diff_preserves_symlink_120000_under_real_system_and_custom_aliases() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let real_repo = fs::canonicalize(tmp.path()).unwrap().join("real-repo");
        let outside = fs::canonicalize(tmp.path()).unwrap().join("outside");
        let alias_dir = tmp.path().join("alias-dir");
        fs::create_dir_all(&real_repo).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&alias_dir).unwrap();

        let git = |args: &[&str]| {
            let st = Command::new("git")
                .current_dir(&real_repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "QA")
                .env("GIT_AUTHOR_EMAIL", "qa@example.com")
                .env("GIT_COMMITTER_NAME", "QA")
                .env("GIT_COMMITTER_EMAIL", "qa@example.com")
                .status()
                .expect("git must run");
            assert!(st.success(), "git {:?} failed", args);
        };

        git(&["init", "-b", "main"]);
        fs::write(real_repo.join("first.txt"), "FIRST\n").unwrap();
        fs::write(real_repo.join("second.txt"), "SECOND\n").unwrap();
        fs::write(real_repo.join("removed.txt"), "DELETED_MARKER\n").unwrap();
        fs::create_dir_all(real_repo.join("gone-dir")).unwrap();
        fs::write(real_repo.join("gone-dir/child.txt"), "GONE_DIR_MARKER\n").unwrap();
        symlink("first.txt", real_repo.join("active.txt")).unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        // Create system-style alias (via uncanonicalized tempdir /var/... or /tmp) & custom symlink
        let custom_root_link = alias_dir.join("repo-alias");
        symlink(&real_repo, &custom_root_link).unwrap();
        let system_alias_root = tmp.path().join("real-repo");

        // Outside files & escaping symlinks for security boundary checks
        let outside_secret = outside.join("secret.txt");
        fs::write(&outside_secret, "SECRET\n").unwrap();
        symlink(&outside_secret, real_repo.join("escape-existing.txt")).unwrap();
        symlink(
            outside.join("missing.txt"),
            real_repo.join("escape-dangling.txt"),
        )
        .unwrap();

        let svc = make_test_config_service(tmp.path());
        svc.ws_register(&json!({ "workspacePath": real_repo.to_str().unwrap() }))
            .unwrap();
        svc.ws_register(&json!({ "workspacePath": custom_root_link.to_str().unwrap() }))
            .unwrap();

        // 1. Retarget active.txt -> second.txt; verify real path, system alias, and custom symlink
        fs::remove_file(real_repo.join("active.txt")).unwrap();
        symlink("second.txt", real_repo.join("active.txt")).unwrap();

        for root in [&real_repo, &system_alias_root, &custom_root_link] {
            let res = svc
                .ws_git_diff(&json!({
                    "workspacePath": root.to_str().unwrap(),
                    "filePath": root.join("active.txt").to_str().unwrap(),
                }))
                .await
                .expect("diff through alias must succeed");
            assert_eq!(res["diff"]["relativePath"], "active.txt");
            let patch = res["diff"]["unstaged"].as_str().unwrap();
            assert!(
                patch.contains("120000"),
                "expected 120000 symlink mode in patch: {patch}"
            );
            assert!(patch.contains("-first.txt"), "expected -first.txt: {patch}");
            assert!(
                patch.contains("+second.txt"),
                "expected +second.txt: {patch}"
            );
        }

        // 2. Simultaneously modify target second.txt -> active.txt diff must NOT bleed OTHER_FILE_CONTENT
        fs::write(real_repo.join("second.txt"), "SECOND\nOTHER_FILE_CONTENT\n").unwrap();
        let dirty_target = svc
            .ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("active.txt").to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert_eq!(dirty_target["diff"]["relativePath"], "active.txt");
        let dirty_patch = dirty_target["diff"]["unstaged"].as_str().unwrap();
        assert!(dirty_patch.contains("120000"));
        assert!(dirty_patch.contains("+second.txt"));
        assert!(!dirty_patch.contains("OTHER_FILE_CONTENT"));

        // 3. Stage both -> active.txt staged diff still shows only 120000 link change
        git(&["add", "active.txt", "second.txt"]);
        let staged_link = svc
            .ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("active.txt").to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert_eq!(staged_link["diff"]["relativePath"], "active.txt");
        let staged_patch = staged_link["diff"]["staged"].as_str().unwrap();
        assert!(staged_patch.contains("120000"));
        assert!(staged_patch.contains("+second.txt"));
        assert!(!staged_patch.contains("OTHER_FILE_CONTENT"));

        // 4. Dangling symlink inside repo -> still diffed as 120000 with repo-relative path (NEVER absolute!)
        fs::remove_file(real_repo.join("active.txt")).unwrap();
        symlink("missing-in-repo.txt", real_repo.join("active.txt")).unwrap();
        let dangling = svc
            .ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("active.txt").to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert_eq!(dangling["diff"]["relativePath"], "active.txt");
        assert!(!Path::new(dangling["diff"]["relativePath"].as_str().unwrap()).is_absolute());
        assert!(
            dangling["diff"]["unstaged"]
                .as_str()
                .unwrap()
                .contains("+missing-in-repo.txt")
        );

        // 5. Deleted file and deleted directory via symlinked workspace root
        fs::remove_file(real_repo.join("removed.txt")).unwrap();
        fs::remove_dir_all(real_repo.join("gone-dir")).unwrap();
        let del_file = svc
            .ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("removed.txt").to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert_eq!(del_file["diff"]["relativePath"], "removed.txt");
        assert!(
            del_file["diff"]["unstaged"]
                .as_str()
                .unwrap()
                .contains("-DELETED_MARKER")
        );

        let del_dir = svc
            .ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("gone-dir/child.txt").to_str().unwrap(),
            }))
            .await
            .unwrap();
        assert_eq!(del_dir["diff"]["relativePath"], "gone-dir/child.txt");
        assert!(
            del_dir["diff"]["unstaged"]
                .as_str()
                .unwrap()
                .contains("-GONE_DIR_MARKER")
        );

        // 6. Security boundaries: escaping symlinks (existing & dangling) and outside paths return Err
        assert!(
            svc.ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("escape-existing.txt").to_str().unwrap(),
            }))
            .await
            .is_err()
        );
        assert!(
            svc.ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": custom_root_link.join("escape-dangling.txt").to_str().unwrap(),
            }))
            .await
            .is_err()
        );
        assert!(
            svc.ws_git_diff(&json!({
                "workspacePath": custom_root_link.to_str().unwrap(),
                "filePath": outside_secret.to_str().unwrap(),
            }))
            .await
            .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn g02_git_status_maps_alias_paths_and_scopes_subdir_workspaces() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let real_repo = fs::canonicalize(tmp.path()).unwrap().join("repo");
        let sub = real_repo.join("sub");
        let alias_dir = tmp.path().join("aliases");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&alias_dir).unwrap();

        let git = |args: &[&str]| {
            let st = Command::new("git")
                .current_dir(&real_repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "QA")
                .env("GIT_AUTHOR_EMAIL", "qa@example.com")
                .env("GIT_COMMITTER_NAME", "QA")
                .env("GIT_COMMITTER_EMAIL", "qa@example.com")
                .status()
                .expect("git must run");
            assert!(st.success(), "git {:?} failed", args);
        };

        git(&["init", "-b", "main"]);
        fs::write(real_repo.join("root-only.txt"), "ROOT\n").unwrap();
        fs::write(sub.join("file.txt"), "BASE\n").unwrap();
        fs::write(sub.join("delete-me.txt"), "TO_DELETE\n").unwrap();
        fs::write(sub.join("old-name.txt"), "RENAME_PAYLOAD_UNIQUE_12345\n").unwrap();
        fs::write(sub.join("revert-me.txt"), "ORIGINAL\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let root_link = alias_dir.join("repo-root-link");
        let nested_link = alias_dir.join("nested");
        symlink(&real_repo, &root_link).unwrap();
        symlink(&sub, &nested_link).unwrap();

        // Create modifications across root and sub
        fs::write(real_repo.join("root-only.txt"), "ROOT_MODIFIED\n").unwrap();
        fs::write(sub.join("file.txt"), "BASE\nSTAGED_LINE\n").unwrap();
        git(&["add", "sub/file.txt"]);
        fs::write(sub.join("file.txt"), "BASE\nSTAGED_LINE\nUNSTAGED_LINE\n").unwrap();
        fs::write(sub.join("untracked.txt"), "NEW\n").unwrap();
        fs::remove_file(sub.join("delete-me.txt")).unwrap();
        git(&["mv", "sub/old-name.txt", "sub/renamed.txt"]);
        fs::write(sub.join("revert-me.txt"), "TEMP\n").unwrap();
        git(&["checkout", "--", "sub/revert-me.txt"]);

        let svc = make_test_config_service(tmp.path());
        svc.ws_register(&json!({ "workspacePath": root_link.to_str().unwrap() }))
            .unwrap();
        svc.ws_register(&json!({ "workspacePath": nested_link.to_str().unwrap() }))
            .unwrap();

        // 1. Root symlink maps ALL entries under `root_link`
        let root_status = svc
            .ws_git_status(&json!({ "workspacePath": root_link.to_str().unwrap() }))
            .await
            .unwrap();
        let root_changes = root_status["state"]["changes"].as_array().unwrap();
        let find_root = |rel: &str| {
            root_changes
                .iter()
                .find(|c| c["relativePath"].as_str() == Some(rel))
                .cloned()
        };
        assert_eq!(
            find_root("root-only.txt").unwrap()["path"],
            root_link.join("root-only.txt").display().to_string()
        );
        assert_eq!(
            find_root("sub/untracked.txt").unwrap()["path"],
            root_link.join("sub/untracked.txt").display().to_string()
        );
        assert_eq!(
            find_root("sub/untracked.txt").unwrap()["unstagedStatus"],
            "?"
        );
        assert!(find_root("sub/revert-me.txt").is_none());

        // 2. Renamed subdirectory symlink (`nested` -> `sub`) scopes to `sub` and maps paths to `nested/...`
        let nested_status = svc
            .ws_git_status(&json!({ "workspacePath": nested_link.to_str().unwrap() }))
            .await
            .unwrap();
        let nested_changes = nested_status["state"]["changes"].as_array().unwrap();
        // `root-only.txt` outside `sub` MUST be excluded so count matches tree & clickable scope
        assert!(
            nested_changes
                .iter()
                .all(|c| c["relativePath"].as_str().unwrap().starts_with("sub/")),
            "unexpected outside-workspace change in {nested_changes:?}"
        );
        assert_eq!(nested_changes.len(), 4);

        let find_nested = |rel: &str| {
            nested_changes
                .iter()
                .find(|c| c["relativePath"].as_str() == Some(rel))
                .cloned()
                .unwrap_or_else(|| panic!("missing {rel} in {nested_changes:?}"))
        };

        let mod_entry = find_nested("sub/file.txt");
        assert_eq!(
            mod_entry["path"],
            nested_link.join("file.txt").display().to_string()
        );
        assert_eq!(mod_entry["stagedStatus"], "M");
        assert_eq!(mod_entry["unstagedStatus"], "M");
        assert_eq!(mod_entry["type"], "modified");

        let untracked_entry = find_nested("sub/untracked.txt");
        assert_eq!(
            untracked_entry["path"],
            nested_link.join("untracked.txt").display().to_string()
        );
        assert_eq!(untracked_entry["unstagedStatus"], "?");
        assert_eq!(untracked_entry["type"], "untracked");

        let del_entry = find_nested("sub/delete-me.txt");
        assert_eq!(
            del_entry["path"],
            nested_link.join("delete-me.txt").display().to_string()
        );
        assert_eq!(del_entry["unstagedStatus"], "D");
        assert_eq!(del_entry["type"], "deleted");

        let ren_entry = find_nested("sub/renamed.txt");
        assert_eq!(
            ren_entry["path"],
            nested_link.join("renamed.txt").display().to_string()
        );
        assert_eq!(ren_entry["previousPath"], "sub/old-name.txt");
        assert_eq!(ren_entry["stagedStatus"], "R");
        assert_eq!(ren_entry["type"], "renamed");

        // Diff opened using the mapped `nested/file.txt` path resolves to `sub/file.txt`
        let nested_diff = svc
            .ws_git_diff(&json!({
                "workspacePath": nested_link.to_str().unwrap(),
                "filePath": mod_entry["path"].as_str().unwrap(),
            }))
            .await
            .unwrap();
        assert_eq!(nested_diff["diff"]["relativePath"], "sub/file.txt");
        assert!(
            nested_diff["diff"]["staged"]
                .as_str()
                .unwrap()
                .contains("+STAGED_LINE")
        );
        assert!(
            nested_diff["diff"]["unstaged"]
                .as_str()
                .unwrap()
                .contains("+UNSTAGED_LINE")
        );
    }

    #[tokio::test]
    async fn g03_git_status_parses_unborn_slash_branch_detached_head_and_upstream_states() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = tmp.path().join("remote.git");
        let repo = tmp.path().join("repo");
        let peer = tmp.path().join("peer");
        fs::create_dir_all(&repo).unwrap();

        let run_git = |cwd: &Path, args: &[&str]| {
            let st = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .env("GIT_AUTHOR_NAME", "QA")
                .env("GIT_AUTHOR_EMAIL", "qa@example.com")
                .env("GIT_COMMITTER_NAME", "QA")
                .env("GIT_COMMITTER_EMAIL", "qa@example.com")
                .status()
                .expect("git must run");
            assert!(st.success(), "git {:?} failed in {:?}", args, cwd);
        };

        run_git(tmp.path(), &["init", "--bare", remote.to_str().unwrap()]);
        run_git(&repo, &["init", "-b", "topic/example"]);
        fs::write(repo.join("hello.txt"), "v1\n").unwrap();

        let svc = make_test_config_service(tmp.path());
        svc.ws_register(&json!({ "workspacePath": repo.to_str().unwrap() }))
            .unwrap();

        // 1. Before first commit: unborn branch with slash must be reported cleanly
        let unborn = svc
            .ws_git_status(&json!({ "workspacePath": repo.to_str().unwrap() }))
            .await
            .unwrap();
        assert_eq!(unborn["state"]["branch"], "topic/example");
        assert_eq!(unborn["state"]["detached"], false);
        assert_eq!(unborn["state"]["ahead"], 0);
        assert_eq!(unborn["state"]["behind"], 0);

        // 2. After first commit on `topic/example`
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "initial"]);
        let committed = svc
            .ws_git_status(&json!({ "workspacePath": repo.to_str().unwrap() }))
            .await
            .unwrap();
        assert_eq!(committed["state"]["branch"], "topic/example");
        assert_eq!(committed["state"]["detached"], false);

        // 3. Push upstream, diverge with ahead=2 and behind=1
        run_git(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        run_git(&repo, &["push", "-u", "origin", "topic/example"]);

        run_git(
            tmp.path(),
            &[
                "clone",
                "-b",
                "topic/example",
                remote.to_str().unwrap(),
                peer.to_str().unwrap(),
            ],
        );
        fs::write(peer.join("remote.txt"), "from-remote\n").unwrap();
        run_git(&peer, &["add", "."]);
        run_git(&peer, &["commit", "-m", "remote commit"]);
        run_git(&peer, &["push", "origin", "topic/example"]);

        fs::write(repo.join("local1.txt"), "1\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "local 1"]);
        fs::write(repo.join("local2.txt"), "2\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "local 2"]);
        run_git(&repo, &["fetch", "origin"]);

        let diverged = svc
            .ws_git_status(&json!({ "workspacePath": repo.to_str().unwrap() }))
            .await
            .unwrap();
        assert_eq!(diverged["state"]["branch"], "topic/example");
        assert_eq!(diverged["state"]["detached"], false);
        assert_eq!(diverged["state"]["upstream"], "origin/topic/example");
        assert_eq!(diverged["state"]["upstreamGone"], false);
        assert_eq!(diverged["state"]["ahead"], 2);
        assert_eq!(diverged["state"]["behind"], 1);

        // 4. Gone upstream: delete remote branch and prune
        run_git(&peer, &["push", "origin", ":topic/example"]);
        run_git(&repo, &["fetch", "--prune"]);
        let gone = svc
            .ws_git_status(&json!({ "workspacePath": repo.to_str().unwrap() }))
            .await
            .unwrap();
        assert_eq!(gone["state"]["branch"], "topic/example");
        assert_eq!(gone["state"]["detached"], false);
        assert_eq!(gone["state"]["upstream"], "origin/topic/example");
        assert_eq!(gone["state"]["upstreamGone"], true);
        assert_eq!(gone["state"]["ahead"], 0);
        assert_eq!(gone["state"]["behind"], 0);

        // 5. Detached HEAD: detached=true and branch=null (never "HEAD (no branch)")
        run_git(&repo, &["checkout", "--detach", "HEAD"]);
        let detached = svc
            .ws_git_status(&json!({ "workspacePath": repo.to_str().unwrap() }))
            .await
            .unwrap();
        assert_eq!(detached["state"]["detached"], true);
        assert!(detached["state"]["branch"].is_null());
    }

    #[tokio::test]
    async fn u03_update_channel_defaults_from_app_version_and_honors_explicit_overrides() {
        // 1. Clean beta build (`1.2.1-beta.8`) defaults to "beta"
        {
            let tmp = tempfile::tempdir().unwrap();
            let svc = make_test_config_service_with_version(tmp.path(), "1.2.1-beta.8");
            let res = svc
                .handle_route("config.getUpdateChannel", &json!({}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(res["channel"], "beta");

            // Explicit override to "stable" on a beta build is preserved
            let set_res = svc
                .handle_route("config.setUpdateChannel", &json!({ "channel": "stable" }))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(set_res["channel"], "stable");
            let read_back = svc
                .handle_route("config.getUpdateChannel", &json!({}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(read_back["channel"], "stable");
        }

        // 2. Clean stable build (`1.2.1`) defaults to "stable"
        {
            let tmp = tempfile::tempdir().unwrap();
            let svc = make_test_config_service_with_version(tmp.path(), "1.2.1");
            let res = svc
                .handle_route("config.getUpdateChannel", &json!({}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(res["channel"], "stable");

            // Explicit override to "beta" on a stable build is preserved
            let set_res = svc
                .handle_route("config.setUpdateChannel", &json!({ "channel": "beta" }))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(set_res["channel"], "beta");
            let read_back = svc
                .handle_route("config.getUpdateChannel", &json!({}))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(read_back["channel"], "beta");
        }

        // 3. Other SemVer prerelease formats & build metadata
        assert_eq!(default_update_channel_for_version("1.3.0-alpha.1"), "beta");
        assert_eq!(
            default_update_channel_for_version("1.3.0-rc.2+build.9"),
            "beta"
        );
        assert_eq!(
            default_update_channel_for_version("1.3.0+build.9"),
            "stable"
        );
    }
}
