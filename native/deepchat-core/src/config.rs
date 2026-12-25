use crate::files::{detect_mime_type, sanitize_svg};
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use deepchat_infra::InfraServices;
use deepchat_infra::search::search_workspace_nodes;
use deepchat_infra::watcher::WatchRequest;
use deepchat_storage::StorageRuntime;
use rusqlite::params;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const WATCH_IGNORED_DIRS: &[&str] = &[
    "node_modules", "dist", "build", "__pycache__", ".venv", "venv",
    ".idea", ".vscode", ".cache", "coverage", ".next", ".nuxt", "out", ".turbo", ".git",
];

pub struct ConfigWorkspaceService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    infra: Arc<InfraServices>,
    app_version: String,
    registered_workspaces: Mutex<HashSet<PathBuf>>,
    active_watches: Mutex<HashMap<String, usize>>,
}

impl ConfigWorkspaceService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        infra: Arc<InfraServices>,
        app_version: String,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            infra,
            app_version,
            registered_workspaces: Mutex::new(HashSet::new()),
            active_watches: Mutex::new(HashMap::new()),
        }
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
            "startup.getBootstrap" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let language = get_app_setting(conn, "language")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                let theme = get_app_setting(conn, "theme")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                let init_complete = get_app_setting(conn, "init_complete")
                    .as_ref()
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                Ok(json!({
                    "bootstrap": {
                        "language": language,
                        "theme": theme,
                        "isDark": false,
                        "initComplete": init_complete,
                        "appVersion": self.app_version,
                    }
                }))
            })),
            "onboarding.getState" | "onboarding.start" | "onboarding.setStepStatus"
            | "onboarding.complete" | "onboarding.reset" => {
                Some(self.handle_onboarding(route, input))
            }

            // === Device ===
            "device.getAppVersion" => Some(Ok(json!({ "version": self.app_version }))),
            "device.getInfo" => Some(Ok(json!({
                "info": {
                    "platform": normalize_platform(),
                    "arch": normalize_arch(),
                    "cpuModel": std::env::consts::ARCH,
                    "totalMemory": 0,
                    "osVersion": std::env::consts::OS,
                    "osVersionMetadata": [],
                }
            }))),
            "device.sanitizeSvg" => {
                let svg = input.get("svgContent").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({ "content": sanitize_svg(svg) })))
            }
            "device.restartApp" => Some(Ok(json!({ "restarted": false }))),
            "device.resetDataByType" => {
                let reset_type = input.get("resetType").and_then(Value::as_str).unwrap_or("chat");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    if matches!(reset_type, "chat" | "all") {
                        let _ = conn.execute_batch(
                            "DELETE FROM new_sessions; DELETE FROM deepchat_sessions; DELETE FROM deepchat_messages; DELETE FROM deepchat_assistant_blocks;",
                        );
                    }
                    if matches!(reset_type, "config" | "all") {
                        let _ = conn.execute("DELETE FROM app_settings", []);
                    }
                    Ok(json!({ "reset": true }))
                }))
            }

            // === Settings ===
            "settings.getSnapshot" => {
                let keys: Option<Vec<String>> = input
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
                Some(self.settings_snapshot(keys.as_deref()))
            }
            "settings.update" | "settings.updatePublic" => Some(with_main_db(
                &self.storage,
                &self.main_db_handle,
                |conn| {
                    let changes = input
                        .get("changes")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut changed_keys = Vec::new();
                    for ch in changes {
                        if let (Some(k), Some(v)) = (ch.get("key").and_then(Value::as_str), ch.get("value")) {
                            set_app_setting(conn, k, v, false)?;
                            changed_keys.push(k.to_string());
                        }
                    }
                    Ok(json!({ "version": now_ms(), "changedKeys": changed_keys }))
                },
            )),
            "settings.getPublic" => Some(self.settings_snapshot(None)),
            "settings.listSystemFonts" => Some(Ok(json!({
                "fonts": ["SF Pro Text", "Inter", "JetBrains Mono", "PingFang SC", "Noto Sans SC", "Consolas", "Menlo"]
            }))),
            "settings.activity.list" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT id, category, action, summary, details_json, created_at FROM settings_activity ORDER BY created_at DESC LIMIT 100")
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([], |r| {
                        let details: Value = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_else(|_| json!({}));
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "category": r.get::<_, String>(1)?,
                            "action": r.get::<_, String>(2)?,
                            "summary": r.get::<_, String>(3)?,
                            "details": details,
                            "createdAt": r.get::<_, i64>(5)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?;
                let items: Vec<Value> = rows.flatten().collect();
                Ok(json!({ "items": items }))
            })),
            "settings.commandShell.get" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let cfg = get_app_setting(conn, "commandShell").unwrap_or_else(|| json!({ "mode": "auto" }));
                Ok(json!({ "config": cfg }))
            })),
            "settings.commandShell.update" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let cfg = input.get("config").cloned().unwrap_or_else(|| json!({ "mode": "auto" }));
                set_app_setting(conn, "commandShell", &cfg, false)?;
                Ok(json!({ "config": cfg }))
            })),
            "settings.commandShell.check" => Some(Ok(json!({
                "wsl": { "available": false, "distros": [] },
                "gitBash": { "available": cfg!(not(target_os = "windows")), "path": "/bin/sh" },
            }))),

            // === Config ===
            "config.getEntries" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let keys: Vec<String> = input
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                let mut entries = Map::new();
                for k in keys {
                    if let Some(v) = get_app_setting(conn, &k) {
                        entries.insert(k, v);
                    }
                }
                Ok(json!({ "entries": Value::Object(entries) }))
            })),
            "config.updateEntries" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                if let Some(entries) = input.get("entries").and_then(Value::as_object) {
                    for (k, v) in entries {
                        set_app_setting(conn, k, v, false)?;
                    }
                }
                Ok(json!({ "updated": true }))
            })),
            "config.getLanguage" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let lang = get_app_setting(conn, "language")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                Ok(json!({ "language": lang }))
            })),
            "config.setLanguage" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let lang = input.get("language").and_then(Value::as_str).unwrap_or("system");
                set_app_setting(conn, "language", &json!(lang), false)?;
                Ok(json!({ "language": lang }))
            })),
            "config.getTheme" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let theme = get_app_setting(conn, "theme")
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "system".into());
                Ok(json!({ "theme": theme }))
            })),
            "config.setTheme" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let theme = input.get("theme").and_then(Value::as_str).unwrap_or("system");
                set_app_setting(conn, "theme", &json!(theme), false)?;
                Ok(json!({ "theme": theme }))
            })),
            // Floating button retired in NSH — always gracefully returns disabled without error!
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
                    .unwrap_or_else(|| self.storage.user_data_dir.join("backups").display().to_string());
                Ok(json!({ "enabled": enabled, "folderPath": folder }))
            })),
            "config.updateSyncSettings" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                if let Some(en) = input.get("enabled") {
                    set_app_setting(conn, "syncEnabled", en, false)?;
                }
                if let Some(fp) = input.get("folderPath") {
                    set_app_setting(conn, "syncFolderPath", fp, false)?;
                }
                Ok(json!({
                    "enabled": get_app_setting(conn, "syncEnabled").as_ref().and_then(Value::as_bool).unwrap_or(false),
                    "folderPath": get_app_setting(conn, "syncFolderPath").and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
                }))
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
                Ok(json!({ "mode": mode }))
            })),
            "config.setCustomProxyUrl" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
                set_app_setting(conn, "customProxyUrl", &json!(url), false)?;
                Ok(json!({ "url": url }))
            })),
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
            "config.listAgents" => Some(self.list_agents()),
            "config.createDeepChatAgent" => Some(self.upsert_agent(input, true)),
            "config.updateDeepChatAgent" => Some(self.upsert_agent(input, false)),
            "config.deleteDeepChatAgent" => {
                let id = input.get("id").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM agents WHERE id = ?1 AND protected = 0", params![id])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "deleted": changes > 0 }))
                }))
            }
            "config.getSystemPrompts" | "config.setSystemPrompts" | "config.listCustomPrompts"
            | "config.setCustomPrompts" | "config.getShortcutKeys" | "config.setShortcutKeys"
            | "config.resetShortcutKeys" | "config.getHooksNotifications" | "config.setHooksNotifications"
            | "config.getVoiceAiConfig" | "config.updateVoiceAiConfig"
            | "config.getDefaultSystemPrompt" | "config.setDefaultSystemPrompt"
            | "config.resetDefaultSystemPrompt" | "config.clearDefaultSystemPrompt"
            | "config.setDefaultSystemPromptId" | "config.getSkillDraftSuggestions"
            | "config.setSkillDraftSuggestions" | "config.getGeminiSafety" | "config.setGeminiSafety"
            | "config.getAzureApiVersion" | "config.setAzureApiVersion"
            | "config.getAwsBedrockCredential" | "config.setAwsBedrockCredential" => {
                Some(self.handle_misc_config(route, input))
            }

            // === Project ===
            "project.getSnapshot" | "project.ensureChatWorkspace" | "project.listRecent"
            | "project.listEnvironments" | "project.reorderEnvironments"
            | "project.archiveEnvironment" | "project.restoreEnvironment"
            | "project.removeEnvironment" | "project.openDirectory" | "project.pathExists"
            | "project.selectDirectory" => Some(self.handle_project_route(route, input)),

            // === Workspace (All 17 routes!) ===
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
            "workspace.listFileOpenApps" => Some(Ok(json!({ "apps": [] }))),

            _ => None,
        }
    }

    fn handle_onboarding(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let now = now_ms();
            let default_state = json!({
                "version": 1,
                "status": "completed",
                "startedAt": now,
                "completedAt": now,
                "lastActiveAt": now,
                "currentStepId": Value::Null,
                "steps": [],
            });
            let mut state = get_app_setting(conn, "guidedOnboardingState").unwrap_or(default_state);
            match route {
                "onboarding.start" => {
                    state["status"] = json!("active");
                    state["startedAt"] = json!(now);
                    state["lastActiveAt"] = json!(now);
                }
                "onboarding.complete" => {
                    state["status"] = json!("completed");
                    state["completedAt"] = json!(now);
                    state["lastActiveAt"] = json!(now);
                }
                "onboarding.reset" => {
                    state["status"] = json!("idle");
                    state["completedAt"] = Value::Null;
                    state["lastActiveAt"] = json!(now);
                }
                "onboarding.setStepStatus" => {
                    state["lastActiveAt"] = json!(now);
                    if let Some(step_id) = input.get("stepId").and_then(Value::as_str) {
                        state["currentStepId"] = json!(step_id);
                    }
                }
                _ => {}
            }
            set_app_setting(conn, "guidedOnboardingState", &state, false)?;
            Ok(json!({ "state": state }))
        })
    }

    fn list_agents(&self) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare("SELECT id, agent_type, name, enabled, protected, description, icon, avatar_json, config_json FROM agents ORDER BY protected DESC, created_at ASC")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    let avatar: Value = r.get::<_, Option<String>>(7)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                    let cfg: Value = serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_else(|_| json!({}));
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "type": r.get::<_, String>(1)?,
                        "name": r.get::<_, String>(2)?,
                        "enabled": r.get::<_, i64>(3)? != 0,
                        "protected": r.get::<_, i64>(4)? != 0,
                        "description": r.get::<_, Option<String>>(5)?,
                        "icon": r.get::<_, Option<String>>(6)?,
                        "avatar": avatar,
                        "config": cfg,
                    }))
                })
                .map_err(|e| e.to_string())?;
            let agents: Vec<Value> = rows.flatten().collect();
            Ok(json!({ "agents": agents }))
        })
    }

    fn upsert_agent(&self, input: &Value, is_create: bool) -> Result<Value, String> {
        let id = input
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("agent-{}", uuid::Uuid::new_v4()));
        let name = input
            .get("name")
            .or_else(|| input.pointer("/input/name"))
            .and_then(Value::as_str)
            .unwrap_or("Custom Agent")
            .to_string();
        let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let desc = input.get("description").and_then(Value::as_str).map(String::from);
        let icon = input.get("icon").and_then(Value::as_str).map(String::from);
        let cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            if is_create {
                conn.execute(
                    "INSERT INTO agents (id, agent_type, name, enabled, protected, description, icon, config_json, created_at, updated_at)
                     VALUES (?1, 'deepchat', ?2, ?3, 0, ?4, ?5, ?6, ?7, ?7)",
                    params![id, name, if enabled { 1 } else { 0 }, desc, icon, cfg.to_string(), now],
                )
                .map_err(|e| e.to_string())?;
            } else {
                conn.execute(
                    "UPDATE agents SET name = ?1, enabled = ?2, description = COALESCE(?3, description), icon = COALESCE(?4, icon), config_json = ?5, updated_at = ?6 WHERE id = ?7",
                    params![name, if enabled { 1 } else { 0 }, desc, icon, cfg.to_string(), now, id],
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(json!({
                "agent": {
                    "id": id,
                    "type": "deepchat",
                    "name": name,
                    "enabled": enabled,
                    "protected": false,
                    "description": desc,
                    "icon": icon,
                    "config": cfg,
                }
            }))
        })
    }

    fn handle_misc_config(&self, route: &str, input: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let key = format!("cfg:{route}");
            if route.contains(".set") || route.contains(".update") {
                set_app_setting(conn, &key, input, false)?;
                Ok(input.clone())
            } else if route.contains(".reset") || route.contains(".clear") {
                set_app_setting(conn, &key, &json!({}), false)?;
                Ok(json!({ "ok": true }))
            } else {
                let stored = get_app_setting(conn, &key);
                Ok(match route {
                    "config.getSystemPrompts" | "config.listCustomPrompts" => {
                        json!({ "prompts": stored.unwrap_or_else(|| json!([])) })
                    }
                    "config.getShortcutKeys" => {
                        json!({ "shortcuts": stored.unwrap_or_else(|| json!({})) })
                    }
                    "config.getHooksNotifications" => {
                        json!({ "config": stored.unwrap_or_else(|| json!({ "hooks": [] })) })
                    }
                    "config.getVoiceAiConfig" => {
                        json!({ "config": stored.unwrap_or_else(|| json!({})) })
                    }
                    "config.getDefaultSystemPrompt" => {
                        json!({ "prompt": stored.and_then(|v| v.as_str().map(String::from)).unwrap_or_default() })
                    }
                    "config.getSkillDraftSuggestions" => {
                        json!({ "enabled": stored.as_ref().and_then(Value::as_bool).unwrap_or(true) })
                    }
                    "config.getGeminiSafety" => {
                        json!({ "level": stored.and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "BLOCK_NONE".into()) })
                    }
                    "config.getAzureApiVersion" => {
                        json!({ "apiVersion": stored.and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "2024-10-21".into()) })
                    }
                    "config.getAwsBedrockCredential" => {
                        json!({ "credential": stored.unwrap_or_else(|| json!({})) })
                    }
                    _ => stored.unwrap_or_else(|| json!({})),
                })
            }
        })
    }

    fn handle_project_route(&self, route: &str, input: &Value) -> Result<Value, String> {
        match route {
            "project.pathExists" => {
                let p = input.get("path").and_then(Value::as_str).unwrap_or("");
                Ok(json!({ "exists": Path::new(p).exists() }))
            }
            "project.ensureChatWorkspace" => {
                let ws = self.storage.user_data_dir.join("workspace");
                let _ = std::fs::create_dir_all(&ws);
                Ok(json!({ "path": ws.display().to_string(), "version": now_ms() }))
            }
            "project.getSnapshot" => with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT path, name, icon, last_accessed_at FROM new_projects ORDER BY last_accessed_at DESC LIMIT 50")
                    .map_err(|e| e.to_string())?;
                let projects: Vec<Value> = stmt
                    .query_map([], |r| {
                        Ok(json!({
                            "path": r.get::<_, String>(0)?,
                            "name": r.get::<_, String>(1)?,
                            "icon": r.get::<_, Option<String>>(2)?,
                            "lastAccessedAt": r.get::<_, i64>(3)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                let default_ws = self.storage.user_data_dir.join("workspace").display().to_string();
                let default_proj = get_app_setting(conn, "defaultProjectPath")
                    .and_then(|v| v.as_str().map(String::from));
                Ok(json!({
                    "version": now_ms(),
                    "projects": projects,
                    "environments": [],
                    "archivedEnvironments": [],
                    "removedEnvironments": [],
                    "defaultProjectPath": default_proj,
                    "defaultChatWorkspacePath": default_ws,
                }))
            }),
            "project.listRecent" => with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(20);
                let mut stmt = conn
                    .prepare("SELECT path, name, icon, last_accessed_at FROM new_projects ORDER BY last_accessed_at DESC LIMIT ?1")
                    .map_err(|e| e.to_string())?;
                let projects: Vec<Value> = stmt
                    .query_map(params![limit], |r| {
                        Ok(json!({
                            "path": r.get::<_, String>(0)?,
                            "name": r.get::<_, String>(1)?,
                            "icon": r.get::<_, Option<String>>(2)?,
                            "lastAccessedAt": r.get::<_, i64>(3)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(json!({ "projects": projects }))
            }),
            "project.listEnvironments" => Ok(json!({ "environments": [] })),
            "project.reorderEnvironments" | "project.restoreEnvironment" => {
                Ok(json!({ "updated": true }))
            }
            "project.archiveEnvironment" => Ok(json!({ "updated": true, "version": now_ms() })),
            "project.removeEnvironment" => Ok(json!({ "clearedSessionIds": [] })),
            "project.openDirectory" => Ok(json!({ "opened": true })),
            "project.selectDirectory" => Ok(json!({ "path": Value::Null, "version": now_ms() })),
            _ => Err(format!("unhandled project route: {route}")),
        }
    }

    fn ws_register(&self, input: &Value) -> Result<Value, String> {
        let raw = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        if raw.is_empty() {
            return Err("workspacePath required".into());
        }
        let canon = std::fs::canonicalize(raw).unwrap_or_else(|_| PathBuf::from(raw));
        if let Ok(mut g) = self.registered_workspaces.lock() {
            g.insert(canon);
        }
        Ok(json!({ "registered": true }))
    }

    fn ws_unregister(&self, input: &Value) -> Result<Value, String> {
        let raw = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        let canon = std::fs::canonicalize(raw).unwrap_or_else(|_| PathBuf::from(raw));
        let removed = self
            .registered_workspaces
            .lock()
            .map(|mut g| g.remove(&canon))
            .unwrap_or(false);
        Ok(json!({ "unregistered": removed }))
    }

    fn ws_watch(&self, input: &Value) -> Result<Value, String> {
        let raw = input
            .get("workspacePath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "workspace.watch requires workspacePath".to_string())?;
        let normalized = std::fs::canonicalize(raw)
            .unwrap_or_else(|_| PathBuf::from(raw))
            .to_string_lossy()
            .into_owned();
        let should_start = {
            let mut guard = self.active_watches.lock().map_err(|_| "watch lock poisoned")?;
            let count = guard.entry(normalized.clone()).or_insert(0);
            *count += 1;
            *count == 1
        };
        if should_start && Path::new(&normalized).is_dir() {
            self.infra.watcher.watch(WatchRequest {
                id: format!("rs_ws_content_{normalized}"),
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
                let _ = self.infra.watcher.watch(WatchRequest {
                    id: format!("rs_ws_git_{normalized}"),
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

    fn ws_unwatch(&self, input: &Value) -> Result<Value, String> {
        let raw = input.get("workspacePath").and_then(Value::as_str).unwrap_or("");
        let normalized = std::fs::canonicalize(raw)
            .unwrap_or_else(|_| PathBuf::from(raw))
            .to_string_lossy()
            .into_owned();
        let should_stop = {
            let mut guard = self.active_watches.lock().map_err(|_| "watch lock poisoned")?;
            if let Some(c) = guard.get_mut(&normalized) {
                *c = c.saturating_sub(1);
                if *c == 0 {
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
            self.infra.watcher.unwatch(&format!("rs_ws_content_{normalized}"));
            self.infra.watcher.unwatch(&format!("rs_ws_git_{normalized}"));
        }
        Ok(json!({ "watching": false }))
    }

    fn ws_read_dir(&self, input: &Value) -> Result<Value, String> {
        let dir = input.get("path").and_then(Value::as_str).unwrap_or("");
        let mut nodes = Vec::new();
        let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir failed: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".DS_Store" {
                continue;
            }
            let is_dir = path.is_dir();
            nodes.push(json!({
                "name": name,
                "path": path.display().to_string(),
                "isDirectory": is_dir,
            }));
        }
        nodes.sort_by(|a, b| {
            let ad = a["isDirectory"].as_bool().unwrap_or(false);
            let bd = b["isDirectory"].as_bool().unwrap_or(false);
            bd.cmp(&ad).then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
            })
        });
        Ok(json!({ "nodes": nodes }))
    }

    fn ws_read_preview(&self, input: &Value) -> Result<Value, String> {
        let raw = input.get("path").and_then(Value::as_str).unwrap_or("");
        let path = Path::new(raw);
        let Ok(meta) = std::fs::metadata(path) else {
            return Ok(json!({ "preview": Value::Null }));
        };
        if !meta.is_file() {
            return Ok(json!({ "preview": Value::Null }));
        }
        let mime = detect_mime_type(path);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let size = meta.len();
        if size > MAX_PREVIEW_BYTES {
            return Ok(json!({
                "preview": {
                    "path": raw,
                    "relativePath": name,
                    "name": name,
                    "mimeType": mime,
                    "size": size,
                    "content": "",
                    "language": ext,
                    "isBinary": true,
                    "truncated": true,
                }
            }));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("read preview failed: {e}"))?;
        let is_binary = bytes.iter().take(4096).any(|&b| b == 0);
        let content = if is_binary {
            String::new()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        };
        Ok(json!({
            "preview": {
                "path": raw,
                "relativePath": name,
                "name": name,
                "mimeType": mime,
                "size": size,
                "content": content,
                "language": ext,
                "isBinary": is_binary,
                "truncated": false,
            }
        }))
    }

    fn ws_write_file(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        let content = input.get("content").and_then(Value::as_str).unwrap_or("");
        std::fs::write(p, content.as_bytes()).map_err(|e| format!("writeFile failed: {e}"))?;
        Ok(json!({ "written": true }))
    }

    fn ws_read_base64(&self, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        let max_bytes = input
            .get("maxBytes")
            .and_then(Value::as_u64)
            .unwrap_or(25 * 1024 * 1024);
        let meta = std::fs::metadata(p).map_err(|e| format!("stat failed: {e}"))?;
        if meta.len() > max_bytes {
            return Err("file exceeds maxBytes limit".into());
        }
        let bytes = std::fs::read(p).map_err(|e| format!("read failed: {e}"))?;
        Ok(json!({ "base64": BASE64.encode(&bytes), "size": bytes.len() }))
    }

    fn ws_resolve_markdown_link(&self, input: &Value) -> Result<Value, String> {
        let href = input.get("href").and_then(Value::as_str).unwrap_or("");
        let base = input
            .get("sourceFilePath")
            .and_then(Value::as_str)
            .and_then(|s| Path::new(s).parent().map(Path::to_path_buf))
            .or_else(|| input.get("workspacePath").and_then(Value::as_str).map(PathBuf::from));
        let Some(base_dir) = base else {
            return Ok(json!({ "resolution": Value::Null }));
        };
        let target = base_dir.join(href);
        let exists = target.exists();
        Ok(json!({
            "resolution": {
                "path": target.display().to_string(),
                "exists": exists,
                "isDirectory": target.is_dir(),
            }
        }))
    }

    async fn ws_git_status(&self, input: &Value) -> Result<Value, String> {
        let ws = input.get("workspacePath").and_then(Value::as_str).unwrap_or("").to_string();
        tokio::task::spawn_blocking(move || {
            let canon = std::fs::canonicalize(&ws).unwrap_or_else(|_| PathBuf::from(&ws));
            let branch_out = Command::new("git")
                .args(["-C", &canon.to_string_lossy(), "rev-parse", "--abbrev-ref", "HEAD"])
                .output();
            let Ok(b_out) = branch_out else {
                return Ok(json!({ "state": Value::Null }));
            };
            if !b_out.status.success() {
                return Ok(json!({ "state": Value::Null }));
            }
            let branch = String::from_utf8_lossy(&b_out.stdout).trim().to_string();
            let status_out = Command::new("git")
                .args(["-C", &canon.to_string_lossy(), "status", "--porcelain=v1", "-z"])
                .output()
                .map_err(|e| e.to_string())?;
            let raw = String::from_utf8_lossy(&status_out.stdout);
            let mut changes = Vec::new();
            for entry in raw.split('\0').filter(|s| s.len() >= 4) {
                let code = &entry[..2];
                let rel = entry[3..].trim();
                changes.push(json!({
                    "path": canon.join(rel).display().to_string(),
                    "relativePath": rel,
                    "status": code.trim(),
                }));
            }
            Ok(json!({
                "state": {
                    "branch": branch,
                    "ahead": 0,
                    "behind": 0,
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
        tokio::task::spawn_blocking(move || {
            let canon = std::fs::canonicalize(&ws).unwrap_or_else(|_| PathBuf::from(&ws));
            let mut cmd = Command::new("git");
            cmd.args(["-C", &canon.to_string_lossy(), "diff", "--no-color", "HEAD"]);
            if let Some(fp) = &file_path {
                let rel = Path::new(fp).strip_prefix(&canon).unwrap_or_else(|_| Path::new(fp));
                cmd.arg("--").arg(rel);
            }
            let out = cmd.output().map_err(|e| e.to_string())?;
            let diff_text = String::from_utf8_lossy(&out.stdout).into_owned();
            Ok(json!({
                "diff": {
                    "filePath": file_path,
                    "diff": diff_text,
                    "unstaged": diff_text,
                    "staged": "",
                }
            }))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn ws_search_files(&self, input: &Value) -> Result<Value, String> {
        let ws = input.get("workspacePath").and_then(Value::as_str).unwrap_or("").to_string();
        let query = input.get("query").and_then(Value::as_str).unwrap_or("").to_string();
        let nodes = tokio::task::spawn_blocking(move || search_workspace_nodes(&ws, &query))
            .await
            .map_err(|e| format!("search join error: {e}"))??;
        Ok(json!({ "nodes": nodes }))
    }

    fn ws_open_native(&self, route: &str, input: &Value) -> Result<Value, String> {
        let p = input.get("path").and_then(Value::as_str).unwrap_or("");
        if p.is_empty() {
            return Ok(json!({ "opened": false, "revealed": false }));
        }
        #[cfg(target_os = "macos")]
        {
            let mut cmd = Command::new("open");
            if route == "workspace.revealFileInFolder" {
                cmd.arg("-R");
            }
            let ok = cmd.arg(p).status().map(|s| s.success()).unwrap_or(false);
            return Ok(if route == "workspace.revealFileInFolder" {
                json!({ "revealed": ok })
            } else {
                json!({ "opened": ok })
            });
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = route;
            Ok(json!({ "opened": true, "revealed": true }))
        }
    }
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
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}
