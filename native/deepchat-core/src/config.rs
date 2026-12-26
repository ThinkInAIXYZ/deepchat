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

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const WATCH_IGNORED_DIRS: &[&str] = &[
    "node_modules", "dist", "build", "__pycache__", ".venv", "venv",
    ".idea", ".vscode", ".cache", "coverage", ".next", ".nuxt", "out", ".turbo", ".git",
];
const DIR_EXCLUDED_NAMES: &[&str] = &[
    ".DS_Store", ".git", "node_modules", ".env", ".env.local", ".env.production",
    ".env.development", "__pycache__", ".venv", "Thumbs.db",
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
            let mode = get_app_setting(conn, "proxyMode")
                .and_then(|v| v.as_str().map(String::from));
            let custom = get_app_setting(conn, "customProxyUrl")
                .and_then(|v| v.as_str().map(String::from));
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
        if let Ok(guard) = self.active_watches.lock() {
            if let Some((orig, _)) = guard.get(&canon) {
                return orig.clone();
            }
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
        let resolved_target = canonicalize_allowing_missing_leaf(target);
        guard.iter().any(|root| resolved_target.starts_with(root))
    }

    fn require_workspace_access(&self, target: &Path) -> Result<PathBuf, String> {
        let resolved = canonicalize_allowing_missing_leaf(target);
        // Always permit active chat workspace, registered workspaces, and persisted projects/sessions.
        if self.is_path_within_registered_workspace(&resolved) {
            return Ok(resolved);
        }
        let default_ws = self.default_chat_workspace_path();
        if resolved.starts_with(canonicalize_allowing_missing_leaf(&default_ws)) {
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
                if let Ok(mut stmt) = conn.prepare(sql) {
                    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                        for p in rows.flatten() {
                            roots.push(canonicalize_allowing_missing_leaf(Path::new(&p)));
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
        self.storage.user_data_dir.join("workspaces").join("DeepChat")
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
                if let Some(filter) = keys {
                    if !filter.iter().any(|f| f == k) {
                        continue;
                    }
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
                    if let Some(ref filter) = keys {
                        if !filter.iter().any(|f| f == k) {
                            continue;
                        }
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
                    "customProxyUrl": get_app_setting(conn, "customProxyUrl").and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
                }))
            })),
            "config.setProxyMode" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mode = input.get("mode").and_then(Value::as_str).unwrap_or("system");
                set_app_setting(conn, "proxyMode", &json!(mode), false)?;
                let url = get_app_setting(conn, "customProxyUrl")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                self.ctx.set_proxy(Some(mode), Some(&url));
                Ok(json!({ "mode": mode, "customProxyUrl": url }))
            })),
            "config.setCustomProxyUrl" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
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
                let ch = get_app_setting(conn, "updateChannel")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "stable".into());
                Ok(json!({ "channel": ch }))
            })),
            "config.setUpdateChannel" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let ch = input.get("channel").and_then(Value::as_str).unwrap_or("stable");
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
            "config.getKnowledgeConfigs" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let configs = get_app_setting(conn, "knowledgeConfigs").unwrap_or_else(|| json!([]));
                Ok(json!({ "configs": configs }))
            })),
            "config.setKnowledgeConfigs" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let configs = input.get("configs").cloned().unwrap_or_else(|| json!([]));
                set_app_setting(conn, "knowledgeConfigs", &configs, false)?;
                Ok(json!({ "configs": configs }))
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
                        let en = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        set_app_setting(conn, "skillDraftSuggestionsEnabled", &json!(en), false)?;
                        Ok(json!({ "enabled": en }))
                    } else {
                        let en = get_app_setting(conn, "skillDraftSuggestionsEnabled")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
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
            let active_id = get_app_setting(conn, "activeSessionId")
                .and_then(|v| v.as_str().map(String::from));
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
                    let next_status = input.get("status").and_then(Value::as_str).unwrap_or("completed");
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
                    let all_req_done = state
                        .get("steps")
                        .and_then(Value::as_array)
                        .is_some_and(|steps| {
                            steps.iter().all(|s| {
                                !s.get("required").and_then(Value::as_bool).unwrap_or(false)
                                    || s.get("status").and_then(Value::as_str) == Some("completed")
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
                    let rp_raw: String = r.get::<_, Option<String>>(7)?.unwrap_or_else(|| "{}".into());
                    let sp_raw: String = r.get::<_, Option<String>>(9)?.unwrap_or_else(|| "{}".into());
                    let route_params: Value = serde_json::from_str(&rp_raw).unwrap_or_else(|_| json!({}));
                    let summary_params: Value = serde_json::from_str(&sp_raw).unwrap_or_else(|_| json!({}));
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
        let filter_ids: Option<HashSet<String>> = input.get("ids").and_then(Value::as_array).map(|a| {
            a.iter().filter_map(Value::as_str).map(String::from).collect()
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
                    Ok((id, agent_type, source, name, enabled, protected, desc, icon, avatar, cfg))
                })
                .map_err(|e| e.to_string())?;
            let mut agents = Vec::new();
            for (id, agent_type, source, name, enabled, protected, desc, icon, avatar, cfg) in rows.flatten() {
                if let Some(ft) = filter_type {
                    if agent_type != ft {
                        continue;
                    }
                }
                if let Some(ref fids) = filter_ids {
                    if !fids.contains(&id) {
                        continue;
                    }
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
        let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let desc = input.get("description").and_then(Value::as_str).map(String::from);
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
        self.ctx.emit("config.agents.changed", json!({ "agentId": id }));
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
            let existing: Option<(String, i64, i64, Option<String>, Option<String>, Option<String>, Option<String>, String)> = conn
                .query_row(
                    "SELECT name, enabled, protected, description, icon, avatar_json, config_json, COALESCE(source, 'manual') FROM agents WHERE id = ?1",
                    params![agent_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((cur_name, cur_en, cur_prot, cur_desc, cur_icon, cur_av, cur_cfg, source)) = existing else {
                return Ok(Value::Null);
            };
            let name = updates.get("name").and_then(Value::as_str).map(String::from).unwrap_or(cur_name);
            let enabled = updates.get("enabled").and_then(Value::as_bool).unwrap_or(cur_en != 0);
            let desc = if updates.get("description").is_some() {
                updates.get("description").and_then(Value::as_str).map(String::from)
            } else {
                cur_desc
            };
            let icon = if updates.get("icon").is_some() {
                updates.get("icon").and_then(Value::as_str).map(String::from)
            } else {
                cur_icon
            };
            let avatar = if updates.get("avatar").is_some() {
                updates.get("avatar").cloned().filter(|v| !v.is_null())
            } else {
                cur_av.and_then(|s| serde_json::from_str(&s).ok())
            };
            let cfg = if let Some(c) = updates.get("config") {
                c.clone()
            } else {
                cur_cfg
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| json!({}))
            };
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
        self.ctx.emit("config.agents.changed", json!({ "agentId": agent_id }));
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
                .execute("DELETE FROM agents WHERE id = ?1 AND protected = 0", params![id])
                .map_err(|e| e.to_string())?;
            if changes > 0 {
                self.ctx.emit("config.agents.changed", json!({ "agentId": id }));
            }
            Ok(json!({ "removed": changes > 0, "cleanupPendingRestart": false }))
        })
    }

    fn resolve_deepchat_agent_config(&self, input: &Value) -> Result<Value, String> {
        let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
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
                .unwrap_or_else(|| json!({}));
            if let Some(m) = cfg.as_object_mut() {
                if !m.contains_key("defaultModel") {
                    if let Some(dm) = get_app_setting(conn, "defaultModel")
                        .or_else(|| get_app_setting(conn, "preferredModel"))
                    {
                        m.insert("defaultModel".into(), dm);
                    }
                }
                if !m.contains_key("defaultProjectPath") {
                    if let Some(dp) = get_app_setting(conn, "defaultProjectPath") {
                        m.insert("defaultProjectPath".into(), dp);
                    }
                }
                if !m.contains_key("systemPrompt") {
                    if let Some(sp) = get_app_setting(conn, "default_system_prompt") {
                        m.insert("systemPrompt".into(), sp);
                    }
                }
            }
            Ok(json!({ "config": cfg }))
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
                    prompts = input.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default();
                    set_app_setting(conn, "systemPrompts", &Value::Array(prompts.clone()), false)?;
                }
                "config.addSystemPrompt" => {
                    if let Some(p) = input.get("prompt").cloned() {
                        prompts.push(p);
                        set_app_setting(conn, "systemPrompts", &Value::Array(prompts.clone()), false)?;
                    }
                }
                "config.updateSystemPrompt" => {
                    let pid = input.get("promptId").and_then(Value::as_str).unwrap_or("");
                    if let Some(updates) = input.get("updates").and_then(Value::as_object) {
                        for p in &mut prompts {
                            if p.get("id").and_then(Value::as_str) == Some(pid) {
                                if let Some(m) = p.as_object_mut() {
                                    for (k, v) in updates {
                                        m.insert(k.clone(), v.clone());
                                    }
                                    m.insert("updatedAt".into(), json!(now_ms()));
                                }
                            }
                        }
                        set_app_setting(conn, "systemPrompts", &Value::Array(prompts.clone()), false)?;
                    }
                }
                "config.deleteSystemPrompt" => {
                    let pid = input.get("promptId").and_then(Value::as_str).unwrap_or("");
                    prompts.retain(|p| p.get("id").and_then(Value::as_str) != Some(pid));
                    set_app_setting(conn, "systemPrompts", &Value::Array(prompts.clone()), false)?;
                }
                "config.getDefaultSystemPrompt" => {
                    return Ok(json!({ "prompt": default_prompt_text, "defaultPromptId": default_id }));
                }
                "config.setDefaultSystemPrompt" => {
                    default_prompt_text = input.get("prompt").and_then(Value::as_str).unwrap_or("").to_string();
                    set_app_setting(conn, "default_system_prompt", &json!(default_prompt_text), false)?;
                    self.ctx.emit("config.systemPrompts.changed", json!({ "prompts": prompts, "defaultPromptId": default_id }));
                    return Ok(json!({ "prompt": default_prompt_text, "defaultPromptId": default_id }));
                }
                "config.clearDefaultSystemPrompt" => {
                    set_app_setting(conn, "default_system_prompt", &json!(""), false)?;
                    set_app_setting(conn, "defaultSystemPromptId", &json!(""), false)?;
                    self.ctx.emit("config.systemPrompts.changed", json!({ "prompts": prompts, "defaultPromptId": "" }));
                    return Ok(json!({ "prompt": "", "defaultPromptId": "" }));
                }
                "config.resetDefaultSystemPrompt" => {
                    default_id = "default".into();
                    default_prompt_text = String::new();
                    set_app_setting(conn, "default_system_prompt", &json!(""), false)?;
                    set_app_setting(conn, "defaultSystemPromptId", &json!(default_id), false)?;
                    self.ctx.emit("config.systemPrompts.changed", json!({ "prompts": prompts, "defaultPromptId": default_id }));
                    return Ok(json!({ "prompts": prompts, "prompt": default_prompt_text, "defaultPromptId": default_id }));
                }
                "config.setDefaultSystemPromptId" => {
                    default_id = input.get("promptId").and_then(Value::as_str).unwrap_or("default").to_string();
                    default_prompt_text = prompts
                        .iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some(default_id.as_str()))
                        .and_then(|p| p.get("content").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string();
                    set_app_setting(conn, "defaultSystemPromptId", &json!(default_id), false)?;
                    set_app_setting(conn, "default_system_prompt", &json!(default_prompt_text), false)?;
                    self.ctx.emit("config.systemPrompts.changed", json!({ "prompts": prompts, "defaultPromptId": default_id }));
                    return Ok(json!({ "prompts": prompts, "defaultPromptId": default_id, "prompt": default_prompt_text }));
                }
                _ => {}
            }
            self.ctx.emit("config.systemPrompts.changed", json!({ "prompts": prompts, "defaultPromptId": default_id }));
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
                    prompts = input.get("prompts").and_then(Value::as_array).cloned().unwrap_or_default();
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
                            if p.get("id").and_then(Value::as_str) == Some(pid) {
                                if let Some(m) = p.as_object_mut() {
                                    for (k, v) in updates {
                                        m.insert(k.clone(), v.clone());
                                    }
                                    m.insert("updatedAt".into(), json!(now_ms()));
                                }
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
            self.ctx.emit("config.customPrompts.changed", json!({ "prompts": prompts }));
            Ok(json!({ "prompts": prompts }))
        })
    }

    fn handle_shortcuts(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let shortcuts = match route {
                "config.getShortcutKeys" => get_app_setting(conn, "shortcutKey").unwrap_or_else(|| json!({})),
                "config.setShortcutKeys" => {
                    let s = input.get("shortcuts").cloned().unwrap_or_else(|| json!({}));
                    set_app_setting(conn, "shortcutKey", &s, false)?;
                    self.ctx.emit("config.shortcutKeys.changed", json!({ "shortcuts": s }));
                    s
                }
                "config.resetShortcutKeys" => {
                    let s = json!({});
                    set_app_setting(conn, "shortcutKey", &s, false)?;
                    self.ctx.emit("config.shortcutKeys.changed", json!({ "shortcuts": s }));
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
                let cfg = input.get("config").cloned().unwrap_or_else(|| json!({ "hooks": [] }));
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
            let cfg = get_app_setting(conn, "hooksNotifications").unwrap_or_else(|| json!({ "hooks": [] }));
            Ok(cfg
                .get("hooks")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|h| h.get("id").and_then(Value::as_str) == Some(hook_id))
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
    ) -> Result<(Vec<Value>, Vec<Value>, Vec<Value>), String> {
        let mut prefs: HashMap<String, (String, i64, Option<i64>, Option<i64>)> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT path, status, sort_order, archived_at, removed_at FROM new_environment_preferences",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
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
        }

        let mut env_stats: HashMap<String, (i64, i64)> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT path, session_count, last_used_at FROM new_environments") {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            }) {
                for (p, sc, lu) in rows.flatten() {
                    env_stats.insert(p, (sc, lu));
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT project_dir, COUNT(*), MAX(updated_at) FROM new_sessions WHERE project_dir IS NOT NULL AND project_dir != '' GROUP BY project_dir",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            }) {
                for (p, sc, lu) in rows.flatten() {
                    let entry = env_stats.entry(p).or_insert((0, 0));
                    entry.0 = entry.0.max(sc);
                    entry.1 = entry.1.max(lu);
                }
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
        archived.sort_by(|a, b| b.1.cmp(&a.1));
        removed.sort_by(|a, b| b.1.cmp(&a.1));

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
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(20).clamp(1, 200);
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
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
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
                self.ctx.emit("project:environments-changed", json!({ "version": now }));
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
                self.ctx.emit("project:environments-changed", json!({ "version": now }));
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
                self.ctx.emit("project:environments-changed", json!({ "version": now }));
                Ok(json!({ "updated": true }))
            }
            "project.removeEnvironment" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                let cleared: Vec<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT id FROM new_sessions WHERE project_dir = ?1")
                        .map_err(|e| e.to_string())?;
                    let ids: Vec<String> = stmt
                        .query_map(params![p], |r| r.get(0))
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    let _ = conn.execute(
                        "UPDATE new_sessions SET project_dir = NULL, updated_at = ?1 WHERE project_dir = ?2",
                        params![now, p],
                    );
                    let _ = conn.execute("DELETE FROM new_projects WHERE path = ?1", params![p]);
                    let _ = conn.execute(
                        "INSERT INTO new_environment_preferences (path, status, removed_at, updated_at)
                         VALUES (?1, 'removed', ?2, ?2)
                         ON CONFLICT(path) DO UPDATE SET status='removed', removed_at=excluded.removed_at, updated_at=excluded.updated_at",
                        params![p, now],
                    );
                    Ok(ids)
                })?;
                self.ctx.emit("project:environments-changed", json!({ "version": now }));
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
                    self.ctx.emit("project:environments-changed", json!({ "version": now }));
                }
                Ok(json!({ "path": picked, "version": now }))
            }
            _ => Err(format!("unhandled project route: {route}")),
        }
    }

    // === Workspace ===
    fn ws_register(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        if p.is_empty() {
            return Ok(json!({ "registered": false }));
        }
        let canon = canonicalize_allowing_missing_leaf(Path::new(p));
        if let Ok(mut guard) = self.registered_workspaces.lock() {
            guard.insert(canon);
        }
        let name = Path::new(p).file_name().and_then(|n| n.to_str()).unwrap_or(p);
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
        let p = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        let canon = canonicalize_allowing_missing_leaf(Path::new(p));
        let removed = self
            .registered_workspaces
            .lock()
            .map(|mut g| g.remove(&canon))
            .unwrap_or(false);
        Ok(json!({ "unregistered": removed }))
    }

    fn ws_watch(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        if p.is_empty() || !Path::new(p).exists() {
            return Ok(json!({ "watching": false }));
        }
        let _ = self.ws_register(input);
        let canon = fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let should_start = {
            let mut guard = self.active_watches.lock().map_err(|_| "watch lock poisoned")?;
            let entry = guard.entry(canon.clone()).or_insert_with(|| (p.to_string(), 0));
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
        let p = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        let canon = fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let should_stop = {
            let mut guard = self.active_watches.lock().map_err(|_| "watch lock poisoned")?;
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
            self.infra.watcher.unwatch(&format!("ws:fs:{}", canon.display()));
            self.infra.watcher.unwatch(&format!("ws:git:{}", canon.display()));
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
        let _ = self.require_workspace_access(path)?;
        if !path.is_file() {
            return Ok(json!({ "preview": Value::Null }));
        }
        let meta = fs::metadata(path).map_err(|e| e.to_string())?;
        let size = meta.len();
        let mime = detect_mime_type(path);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let created_iso = system_time_to_iso(meta.created().ok());
        let modified_iso = system_time_to_iso(meta.modified().ok());
        let rel_path = self.relative_to_registered_root(path).unwrap_or_else(|| name.clone());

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
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            if bytes.iter().take(4096).any(|&b| b == 0) {
                ("binary", String::new())
            } else {
                ("text_ok", String::from_utf8_lossy(&bytes).to_string())
            }
        };
        let resolved_kind = if final_kind == "text_ok" { kind } else { final_kind };
        let language = if resolved_kind == "text" && !ext.is_empty() {
            Some(ext)
        } else {
            None
        };

        Ok(json!({
            "preview": {
                "path": p,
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
        fs::write(&resolved, content.as_bytes()).map_err(|e| e.to_string())?;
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
        let stripped = raw_href
            .split(['#', '?'])
            .next()
            .unwrap_or("")
            .trim();
        let cleaned = stripped.strip_prefix("file://").unwrap_or(stripped);
        if cleaned.is_empty() {
            return Ok(json!({ "resolution": Value::Null }));
        }
        let candidate = if Path::new(cleaned).is_absolute() {
            PathBuf::from(cleaned)
        } else if let Some(sf) = source_file {
            Path::new(sf).parent().unwrap_or_else(|| Path::new(".")).join(cleaned)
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
                let canon_r = canonicalize_allowing_missing_leaf(Path::new(r));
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

    async fn ws_git_status(&self, input: &Value) -> Result<Value, String> {
        let ws = input.get("workspacePath").and_then(Value::as_str).unwrap_or("").to_string();
        if ws.is_empty() || !Path::new(&ws).exists() {
            return Ok(json!({ "state": Value::Null }));
        }
        let _ = self.require_workspace_access(Path::new(&ws))?;
        tokio::task::spawn_blocking(move || {
            let status_out = Command::new("git")
                .args(["-C", &ws, "-c", "core.quotePath=false", "status", "--porcelain=v1", "-b", "-z"])
                .output();
            let Ok(out) = status_out else {
                return Ok(json!({ "state": Value::Null }));
            };
            if !out.status.success() {
                return Ok(json!({ "state": Value::Null }));
            }
            let tokens: Vec<&[u8]> = out.stdout.split(|&b| b == 0).collect();
            let mut branch: Option<String> = None;
            let mut ahead: i64 = 0;
            let mut behind: i64 = 0;
            let mut changes = Vec::new();
            let mut i = 0usize;
            while i < tokens.len() {
                let tok = tokens[i];
                if tok.is_empty() {
                    i += 1;
                    continue;
                }
                let s = String::from_utf8_lossy(tok);
                if let Some(rest) = s.strip_prefix("## ") {
                    let b_part = rest.split("...").next().unwrap_or(rest).trim();
                    if !b_part.is_empty() && !b_part.starts_with("No commits") {
                        branch = Some(b_part.to_string());
                    }
                    if let Some(br) = rest.find('[') {
                        let inner = &rest[br + 1..rest.len().saturating_sub(1)];
                        for seg in inner.split(',') {
                            let seg = seg.trim();
                            if let Some(a) = seg.strip_prefix("ahead ") {
                                ahead = a.trim().parse().unwrap_or(0);
                            } else if let Some(b) = seg.strip_prefix("behind ") {
                                behind = b.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    i += 1;
                    continue;
                }
                if s.len() >= 4 {
                    let x = &s[0..1];
                    let y = &s[1..2];
                    let rel = s[3..].to_string();
                    let mut prev_path: Option<String> = None;
                    if matches!(x, "R" | "C") || matches!(y, "R" | "C") {
                        if i + 1 < tokens.len() {
                            prev_path = Some(String::from_utf8_lossy(tokens[i + 1]).to_string());
                            i += 1;
                        }
                    }
                    let change_type = classify_git_change(x, y);
                    let staged_status = if x == " " || x == "?" { Value::Null } else { json!(x) };
                    let unstaged_status = if y == " " { Value::Null } else { json!(y) };
                    changes.push(json!({
                        "path": Path::new(&ws).join(&rel).display().to_string(),
                        "relativePath": rel,
                        "previousPath": prev_path,
                        "stagedStatus": staged_status,
                        "unstagedStatus": unstaged_status,
                        "type": change_type,
                    }));
                }
                i += 1;
            }
            Ok(json!({
                "state": {
                    "workspacePath": ws,
                    "branch": branch,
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
        let ws = input.get("workspacePath").and_then(Value::as_str).unwrap_or("").to_string();
        let file_path = input.get("filePath").and_then(Value::as_str).map(String::from);
        if ws.is_empty() || !Path::new(&ws).exists() {
            return Ok(json!({ "diff": Value::Null }));
        }
        let _ = self.require_workspace_access(Path::new(&ws))?;
        tokio::task::spawn_blocking(move || {
            let rel_path = file_path.as_ref().map(|fp| {
                let p = Path::new(fp);
                p.strip_prefix(&ws)
                    .map(Path::to_path_buf)
                    .or_else(|_| {
                        let c_ws = canonicalize_allowing_missing_leaf(Path::new(&ws));
                        let c_fp = canonicalize_allowing_missing_leaf(p);
                        c_fp.strip_prefix(&c_ws).map(Path::to_path_buf)
                    })
                    .map(|r| r.display().to_string())
                    .unwrap_or_else(|_| fp.clone())
            });
            let run_git = |args: &[&str]| -> String {
                Command::new("git")
                    .arg("-C")
                    .arg(&ws)
                    .args(["-c", "core.quotePath=false"])
                    .args(args)
                    .output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default()
            };
            let (staged, mut unstaged) = if let Some(ref rel) = rel_path {
                let s = run_git(&["diff", "--cached", "--", rel]);
                let u = run_git(&["diff", "--", rel]);
                (s, u)
            } else {
                (run_git(&["diff", "--cached"]), run_git(&["diff"]))
            };
            // Support untracked file diff via `git diff --no-index /dev/null <file>`
            if unstaged.is_empty() && staged.is_empty() {
                if let Some(ref rel) = rel_path {
                    let full = Path::new(&ws).join(rel);
                    if full.is_file() {
                        let null_dev = if cfg!(target_os = "windows") { "NUL" } else { "/dev/null" };
                        unstaged = run_git(&["diff", "--no-index", "--", null_dev, &full.display().to_string()]);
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
        let ws = input.get("workspacePath").and_then(Value::as_str).unwrap_or("").to_string();
        let query = input.get("query").and_then(Value::as_str).unwrap_or("").to_string();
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
        if route == "workspace.openFileWithApp" {
            if let Some(app_id) = input.get("appId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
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
                    let ok = Command::new(app_id)
                        .arg(p)
                        .spawn()
                        .is_ok();
                    return Ok(json!({ "opened": ok }));
                }
            }
        }
        let ok = self.ctx.host.open_path(p).is_ok();
        Ok(json!({ "opened": ok }))
    }

    fn ws_list_open_apps(&self, _input: &Value) -> Result<Value, String> {
        let mut apps = Vec::new();
        #[cfg(target_os = "macos")]
        {
            for (id, name, kind, bundle) in [
                ("Visual Studio Code", "VS Code", "editor", "/Applications/Visual Studio Code.app"),
                ("Cursor", "Cursor", "editor", "/Applications/Cursor.app"),
                ("Zed", "Zed", "editor", "/Applications/Zed.app"),
                ("Terminal", "Terminal", "terminal", "/System/Applications/Utilities/Terminal.app"),
            ] {
                if Path::new(bundle).exists() {
                    apps.push(json!({ "id": id, "name": name, "kind": kind }));
                }
            }
        }
        Ok(json!({ "apps": apps }))
    }

    fn relative_to_registered_root(&self, target: &Path) -> Option<String> {
        let resolved = canonicalize_allowing_missing_leaf(target);
        let guard = self.registered_workspaces.lock().ok()?;
        for root in guard.iter() {
            if let Ok(rel) = resolved.strip_prefix(root) {
                return Some(rel.display().to_string());
            }
        }
        None
    }
}

fn canonicalize_allowing_missing_leaf(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        return canonicalize_allowing_missing_leaf(parent).join(name);
    }
    path.to_path_buf()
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
    let direction = if lower.starts_with("ar") || lower.starts_with("he") || lower.starts_with("fa") {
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
                    ) {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            if !stem.starts_with('.') {
                                fonts.push(stem.to_string());
                            }
                        }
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
        if let Ok(out) = Command::new("sysctl").args(["-n", "hw.memsize"]).output() {
            if let Ok(v) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
                return v;
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(txt) = fs::read_to_string("/proc/meminfo") {
            for line in txt.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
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

fn normalize_platform() -> &'static str {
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
