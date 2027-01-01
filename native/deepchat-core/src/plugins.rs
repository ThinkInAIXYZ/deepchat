//! DeepChat product plugin management facade.
//!
//! DeepChat owns Codex/Claude user plugin lifecycle management (`user_package`),
//! official bundled product plugins (`bundled`: `freefall`, `cua`, `feishu`,
//! `nowledge-mem`, `memcode`), and Computer Use contract validation (`cua_adapter`),
//! feeding authorized hooks, MCP bindings, and skills cleanly into Dim through
//! narrow read methods on [`PluginSupervisor`].

pub mod bundled;
pub mod cua_adapter;
pub mod user_package;

use crate::mcp::{ManagedPluginMcpServer, McpService};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use bundled::{
    FEISHU_PLUGIN_ID, MEMCODE_PLUGIN_ID, NOWLEDGE_PLUGIN_ID, load_plugin_tool_catalog,
    normalize_arch, normalize_os, official_mcp_tool_prefix, seed_official_plugins,
    sync_feishu_config_file,
};
use deepchat_storage::StorageRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::process::Command;
use user_package::{
    compute_dir_digests, copy_dir_recursive, expand_plugin_template, extract_zip_safely,
    parse_plugin_hooks, parse_user_plugin_package, plugin_manifest, resolve_subdir,
    sanitize_plugin_id, valid_plugin_id,
};

const MAX_CRASHES_BEFORE_QUARANTINE: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub official: bool,
    pub enabled: bool,
    pub quarantined: bool,
    pub quarantine_reason: Option<String>,
    pub supported_platforms: Vec<String>,
    pub root_dir: Option<String>,
    /// Expected SHA-256 digest map (`relative_path -> hex_sha256`) checked before every activation.
    #[serde(default)]
    pub integrity_digests: HashMap<String, String>,
}

/// Verified command hook source contributed by an enabled, integrity-checked plugin package,
/// ready for Dim's `ReadHookSources` / `DimContextHost` adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnabledPluginHookSource {
    pub plugin_id: String,
    pub root_dir: PathBuf,
    pub hooks: Vec<Value>,
}

/// Active MCP server binding contributed by an enabled plugin, ready for Dim's
/// `DimToolSurface` / `McpService` scoping.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnabledPluginMcpBinding {
    pub plugin_id: String,
    pub server_id: String,
    pub display_name: String,
    pub transport: String,
    pub tool_prefix: Option<String>,
    pub start_mode: String,
    pub official: bool,
    pub tool_policies: Option<HashMap<String, String>>,
}

/// Skill entry contributed by an enabled, intact plugin package, ready for Dim's
/// `DimContextHost` / `SkillService`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnabledPluginSkillEntry {
    pub plugin_id: String,
    pub skill_id: String,
    pub name: String,
    pub skill_md_path: PathBuf,
    pub scope: String,
    pub official: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginExtendedMeta {
    pub(crate) publisher: String,
    pub(crate) trusted: bool,
    pub(crate) trust_state: String,
    pub(crate) capabilities: Vec<String>,
    pub(crate) activation_error: Option<String>,
    pub(crate) runtime_manifest: Option<Value>,
    pub(crate) mcp_servers: Vec<Value>,
    #[serde(default)]
    pub(crate) skills: Vec<Value>,
    #[serde(default)]
    pub(crate) tool_policies: HashMap<String, HashMap<String, String>>,
    pub(crate) settings_contribution: Option<Value>,
    pub(crate) user_plugin: Option<Value>,
}

#[derive(Debug, Clone)]
struct PreparedStagingEntry {
    staging_dir: PathBuf,
    digest: String,
    source: Value,
    package: Value,
}

/// Single Lifecycle Supervisor for all official (`freefall`, `cua`, `feishu`, `nowledge-mem`,
/// `memcode`) and user (Codex / Claude) plugins.
pub struct PluginSupervisor {
    pub(crate) storage: Arc<StorageRuntime>,
    pub(crate) main_db_handle: String,
    pub(crate) ctx: OnceLock<Arc<CoreRuntimeContext>>,
    pub(crate) mcp: OnceLock<Arc<McpService>>,
    on_plugins_changed: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) plugins: Mutex<HashMap<String, PluginRecord>>,
    pub(crate) plugin_meta: Mutex<HashMap<String, PluginExtendedMeta>>,
    crash_counts: Mutex<HashMap<String, u32>>,
    prepared_installs: Mutex<HashMap<String, PreparedStagingEntry>>,
}

impl PluginSupervisor {
    pub fn new(storage: Arc<StorageRuntime>, main_db_handle: String) -> Self {
        let enabled_ids: HashSet<String> = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.enabledIds")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .unwrap_or_default()
                .into_iter()
                .collect())
        })
        .unwrap_or_default();

        let (mut map, mut meta_map) = seed_official_plugins(&enabled_ids);

        // Load persisted user plugins and their extended metadata
        if let Ok(Some(saved)) = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.userPlugins"))
        }) && let Ok(user_list) = serde_json::from_value::<Vec<PluginRecord>>(saved)
        {
            for rec in user_list {
                map.insert(rec.id.clone(), rec);
            }
        }
        if let Ok(Some(saved_meta)) = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.extendedMeta"))
        }) && let Ok(loaded_meta) =
            serde_json::from_value::<HashMap<String, PluginExtendedMeta>>(saved_meta)
        {
            for (k, v) in loaded_meta {
                meta_map.insert(k, v);
            }
        }

        let sup = Self {
            storage,
            main_db_handle,
            ctx: OnceLock::new(),
            mcp: OnceLock::new(),
            on_plugins_changed: OnceLock::new(),
            plugins: Mutex::new(map),
            plugin_meta: Mutex::new(meta_map),
            crash_counts: Mutex::new(HashMap::new()),
            prepared_installs: Mutex::new(HashMap::new()),
        };
        sup.discover_bundled_plugins();
        sup
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
        self.discover_bundled_plugins();
    }

    pub fn set_mcp(&self, mcp: Arc<McpService>) {
        McpService::set_self_weak(&mcp);
        let _ = self.mcp.set(mcp);
        self.sync_enabled_plugins_to_mcp();
    }

    pub fn set_on_plugins_changed(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.on_plugins_changed.set(cb);
    }

    pub fn get_plugin_record(&self, plugin_id: &str) -> Option<PluginRecord> {
        self.plugins.lock().ok()?.get(plugin_id).cloned()
    }

    pub fn enabled_plugin_ids(&self) -> HashSet<String> {
        self.plugins
            .lock()
            .map(|g| {
                g.values()
                    .filter(|p| p.enabled && !p.quarantined)
                    .map(|p| p.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Only explicitly selected hooks from enabled, intact packages can
    /// contribute to a Dim session. Do not discover commands in a workspace.
    #[cfg(test)]
    pub(crate) fn hook_sources(&self) -> Vec<(String, PathBuf, Vec<Value>)> {
        self.enabled_hook_sources()
            .into_iter()
            .map(|src| (src.plugin_id, src.root_dir, src.hooks))
            .collect()
    }

    /// Trait-ready read API returning verified command hook sources from enabled,
    /// integrity-checked user plugin packages for Dim's `ReadHookSources` adapter.
    pub fn enabled_hook_sources(&self) -> Vec<EnabledPluginHookSource> {
        let mut candidates = Vec::new();
        if let (Ok(records), Ok(meta)) = (self.plugins.lock(), self.plugin_meta.lock()) {
            for rec in records.values() {
                if !rec.enabled
                    || rec.quarantined
                    || rec.official
                    || rec.integrity_digests.is_empty()
                {
                    continue;
                }
                let Some(details) = meta.get(&rec.id).and_then(|m| m.user_plugin.as_ref()) else {
                    continue;
                };
                if details["selection"]["hooks"] != true {
                    continue;
                }
                let Some(hooks) = details["package"]["hooks"]
                    .as_array()
                    .filter(|v| !v.is_empty())
                else {
                    continue;
                };
                candidates.push((rec.clone(), hooks.clone()));
            }
        }
        candidates.sort_by(|a, b| a.0.id.cmp(&b.0.id));
        candidates
            .into_iter()
            .filter_map(|(record, hooks)| {
                let root = PathBuf::from(record.root_dir?);
                if !valid_plugin_id(&record.id)
                    || root != self.storage.user_data_dir.join("plugins").join(&record.id)
                    || root.is_symlink()
                    || compute_dir_digests(&root).ok()?.0 != record.integrity_digests
                    || !self
                        .plugins
                        .lock()
                        .ok()?
                        .get(&record.id)
                        .is_some_and(|live| {
                            live.enabled
                                && !live.quarantined
                                && live.integrity_digests == record.integrity_digests
                        })
                {
                    return None;
                }
                // The serialized metadata drives the settings screen. Execute only
                // the commands declared by the verified package itself.
                let manifest = plugin_manifest(&root);
                let verified =
                    parse_plugin_hooks(&root, manifest.get("hooks"), &mut Vec::new()).ok()?;
                (verified == hooks).then_some(EnabledPluginHookSource {
                    plugin_id: record.id,
                    root_dir: root,
                    hooks: verified,
                })
            })
            .collect()
    }

    /// Trait-ready read API returning all active MCP server bindings contributed by enabled,
    /// non-quarantined official and user plugins (respecting per-server disable toggles and
    /// user plugin capability selection).
    pub fn enabled_mcp_bindings(&self) -> Vec<EnabledPluginMcpBinding> {
        let disabled_servers = self.load_disabled_mcp_servers();
        let current_os = normalize_os();
        let mut records: Vec<PluginRecord> = self
            .plugins
            .lock()
            .map(|g| {
                g.values()
                    .filter(|p| {
                        p.enabled
                            && !p.quarantined
                            && p.supported_platforms.iter().any(|s| s == current_os)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        records.sort_by(|a, b| a.id.cmp(&b.id));

        let meta_snapshot = self
            .plugin_meta
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut out = Vec::new();
        for rec in records {
            let Some(meta) = meta_snapshot.get(&rec.id) else {
                continue;
            };
            if meta.mcp_servers.is_empty() {
                continue;
            }
            if !rec.official {
                let mcp_selected = meta
                    .user_plugin
                    .as_ref()
                    .and_then(|u| u.pointer("/selection/mcp").and_then(Value::as_bool))
                    .unwrap_or(false);
                if !mcp_selected {
                    continue;
                }
            }
            let tool_prefix = official_mcp_tool_prefix(&rec.id);
            for srv in &meta.mcp_servers {
                let Some(server_id) = srv
                    .get("id")
                    .or_else(|| srv.get("name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if disabled_servers.contains(&format!("{}::{server_id}", rec.id)) {
                    continue;
                }
                let transport = srv
                    .get("transport")
                    .or_else(|| srv.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("stdio")
                    .to_string();
                let start_mode = srv
                    .get("startMode")
                    .and_then(Value::as_str)
                    .unwrap_or("onDemand")
                    .to_string();
                let display_name = srv
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(server_id)
                    .to_string();
                out.push(EnabledPluginMcpBinding {
                    plugin_id: rec.id.clone(),
                    server_id: server_id.to_string(),
                    display_name,
                    transport,
                    tool_prefix: tool_prefix.clone(),
                    start_mode,
                    official: rec.official,
                    tool_policies: meta.tool_policies.get(server_id).cloned(),
                });
            }
        }
        out
    }

    /// Trait-ready read API returning all skill entries contributed by enabled, intact plugins
    /// on the current platform (respecting user plugin `selection.skills == true` and SHA-256
    /// integrity digests).
    pub fn enabled_plugin_skills(&self) -> Vec<EnabledPluginSkillEntry> {
        let current_os = normalize_os();
        let mut records: Vec<PluginRecord> = self
            .plugins
            .lock()
            .map(|g| {
                g.values()
                    .filter(|p| {
                        p.enabled
                            && !p.quarantined
                            && p.supported_platforms.iter().any(|s| s == current_os)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        records.sort_by(|a, b| a.id.cmp(&b.id));

        let meta_snapshot = self
            .plugin_meta
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut out = Vec::new();
        for rec in records {
            let Some(root_str) = rec.root_dir.as_deref() else {
                continue;
            };
            let root = Path::new(root_str);
            if !root.is_dir() {
                continue;
            }
            if !rec.official && Self::verify_plugin_integrity(&rec).is_err() {
                continue;
            }
            let Some(meta) = meta_snapshot.get(&rec.id) else {
                continue;
            };

            if rec.official {
                for sk in &meta.skills {
                    let Some(rel_path) = sk.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    if rel_path.contains("..") || Path::new(rel_path).is_absolute() {
                        continue;
                    }
                    let full = root.join(rel_path);
                    if !full.is_file() {
                        continue;
                    }
                    let skill_id = sk
                        .get("id")
                        .or_else(|| sk.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("skill")
                        .to_string();
                    let name = sk
                        .get("name")
                        .or_else(|| sk.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or(&skill_id)
                        .to_string();
                    let scope = sk
                        .get("scope")
                        .and_then(Value::as_str)
                        .unwrap_or("agent")
                        .to_string();
                    out.push(EnabledPluginSkillEntry {
                        plugin_id: rec.id.clone(),
                        skill_id,
                        name,
                        skill_md_path: full,
                        scope,
                        official: true,
                    });
                }
            } else {
                let Some(details) = meta.user_plugin.as_ref() else {
                    continue;
                };
                if details
                    .pointer("/selection/skills")
                    .and_then(Value::as_bool)
                    != Some(true)
                {
                    continue;
                }
                let Some(skills) = details.pointer("/package/skills").and_then(Value::as_array)
                else {
                    continue;
                };
                for sk in skills {
                    let Some(rel_path) = sk.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    if rel_path.contains("..") || Path::new(rel_path).is_absolute() {
                        continue;
                    }
                    let full = root.join(rel_path);
                    if !full.is_file() {
                        continue;
                    }
                    let name = sk
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("skill")
                        .to_string();
                    out.push(EnabledPluginSkillEntry {
                        plugin_id: rec.id.clone(),
                        skill_id: name.clone(),
                        name,
                        skill_md_path: full,
                        scope: "agent".to_string(),
                        official: false,
                    });
                }
            }
        }
        out
    }

    fn notify_plugins_changed(&self) {
        if let Some(cb) = self.on_plugins_changed.get() {
            cb();
        }
    }

    pub fn sync_enabled_plugins_to_mcp(&self) {
        let enabled = self.enabled_plugin_ids();
        for pid in enabled {
            self.register_plugin_mcp_servers(&pid);
        }
    }

    fn load_disabled_mcp_servers(&self) -> HashSet<String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.disabledMcpServers")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .unwrap_or_default()
                .into_iter()
                .collect())
        })
        .unwrap_or_default()
    }

    fn save_disabled_mcp_servers(&self, set: &HashSet<String>) -> Result<(), String> {
        let mut list: Vec<&String> = set.iter().collect();
        list.sort();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "plugins.disabledMcpServers", &json!(list), false)
        })
    }

    pub async fn set_plugin_mcp_server_enabled(
        &self,
        plugin_id: &str,
        server_id: &str,
        enabled: bool,
    ) -> Result<Value, String> {
        let has_server = self
            .plugin_meta
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
            .is_some_and(|m| {
                m.mcp_servers.iter().any(|srv| {
                    srv.get("id")
                        .or_else(|| srv.get("name"))
                        .and_then(Value::as_str)
                        == Some(server_id)
                })
            });
        if !has_server {
            return Err(format!(
                "MCP server `{server_id}` does not belong to plugin `{plugin_id}`"
            ));
        }

        let key = format!("{plugin_id}::{server_id}");
        let mut disabled = self.load_disabled_mcp_servers();
        if enabled {
            disabled.remove(&key);
        } else {
            disabled.insert(key);
        }
        self.save_disabled_mcp_servers(&disabled)?;

        if !enabled {
            if let Some(mcp) = self.mcp.get() {
                mcp.unregister_plugin_mcp_server_by_id(plugin_id, server_id);
                mcp.stop_managed_plugin_servers(vec![server_id.to_string()])
                    .await;
            }
        } else {
            self.register_plugin_mcp_servers(plugin_id);
        }

        let status = self.build_plugin_list_item(plugin_id);
        Ok(json!({ "ok": true, "status": status }))
    }

    fn load_user_plugin_mcp_vars(
        &self,
        plugin_id: &str,
        server_name: &str,
    ) -> HashMap<String, String> {
        let base_name = server_name
            .strip_prefix(&format!("{plugin_id}."))
            .unwrap_or(server_name);
        let keys = [
            format!("plugin.mcpVars.{plugin_id}.{base_name}"),
            format!("plugin.mcpVars.{plugin_id}.{plugin_id}.{base_name}"),
        ];
        let mut out = HashMap::new();
        for key in keys {
            if let Ok(Some(Value::Object(map))) =
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    Ok(get_app_setting(conn, &key))
                })
            {
                for (k, v) in map {
                    if let Some(enc) = v.as_str() {
                        let plain = decrypt_secret(self.master_key().as_ref(), enc);
                        if !plain.is_empty() {
                            out.entry(k).or_insert(plain);
                        }
                    }
                }
            }
        }
        out
    }

    pub(crate) fn register_plugin_mcp_servers(&self, plugin_id: &str) {
        let Some(mcp) = self.mcp.get() else {
            return;
        };
        let Some(rec) = self
            .plugins
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
        else {
            return;
        };
        if !rec.enabled || rec.quarantined {
            return;
        }
        let meta = self
            .plugin_meta
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
            .unwrap_or_default();
        if meta.mcp_servers.is_empty() {
            return;
        }
        if !rec.official {
            let mcp_selected = meta
                .user_plugin
                .as_ref()
                .and_then(|u| u.pointer("/selection/mcp").and_then(Value::as_bool))
                .unwrap_or(false);
            if !mcp_selected {
                return;
            }
        }

        let arch = normalize_arch();
        let target_plat = normalize_os();
        let disabled_servers = self.load_disabled_mcp_servers();
        let helper_cmd = self
            .detect_helper_binary(&rec, &meta)
            .map(|p| p.display().to_string());
        let runtime_id = meta
            .runtime_manifest
            .as_ref()
            .and_then(|r| r.get("id").and_then(Value::as_str))
            .unwrap_or("");
        let runtime_proto = meta
            .runtime_manifest
            .as_ref()
            .and_then(|r| {
                r.pointer("/adapterContract/mcpProtocolVersion")
                    .and_then(Value::as_str)
            })
            .unwrap_or("2025-06-18");

        let tool_prefix = official_mcp_tool_prefix(plugin_id);

        for srv in &meta.mcp_servers {
            let Some(server_id) = srv
                .get("id")
                .or_else(|| srv.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if disabled_servers.contains(&format!("{plugin_id}::{server_id}")) {
                mcp.unregister_plugin_mcp_server_by_id(plugin_id, server_id);
                continue;
            }
            let transport = srv
                .get("transport")
                .or_else(|| srv.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("stdio");
            let start_mode = srv
                .get("startMode")
                .and_then(Value::as_str)
                .unwrap_or("onDemand")
                .to_string();
            let display_name = srv
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(server_id);
            let catalog_tools = srv
                .get("toolCatalog")
                .and_then(Value::as_str)
                .and_then(|rel| {
                    let root = rec.root_dir.as_deref()?;
                    load_plugin_tool_catalog(plugin_id, Path::new(root), rel, target_plat, arch)
                })
                .unwrap_or_default();
            let policies = meta.tool_policies.get(server_id).cloned();
            let extra_vars = self.load_user_plugin_mcp_vars(plugin_id, server_id);

            if transport == "http" || transport == "sse" {
                let mut headers_map = serde_json::Map::new();
                let mut authorization: Option<Value> = srv.get("authorization").cloned();
                let base_url = if plugin_id == NOWLEDGE_PLUGIN_ID {
                    let state = self.load_nowledge_state();
                    let url = state
                        .pointer("/connection/mcpUrl")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or_else(|| "http://127.0.0.1:14242/mcp".to_string());
                    if let Some(key) = self.load_nowledge_api_key() {
                        headers_map.insert("Authorization".into(), json!(format!("Bearer {key}")));
                    }
                    url
                } else if plugin_id == MEMCODE_PLUGIN_ID {
                    authorization = Some(json!({ "mode": "interactive" }));
                    self.load_memcode_base_url()
                } else {
                    let raw_url = srv
                        .get("url")
                        .or_else(|| srv.get("baseUrl"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    expand_plugin_template(
                        raw_url,
                        rec.root_dir.as_deref(),
                        arch,
                        target_plat,
                        &extra_vars,
                    )
                };
                if base_url.trim().is_empty() {
                    continue;
                }
                for hkey in ["customHeaders", "headers"] {
                    if let Some(hdrs) = srv.get(hkey).and_then(Value::as_object) {
                        for (k, v) in hdrs {
                            if let Some(s) = v.as_str() {
                                let expanded = expand_plugin_template(
                                    s,
                                    rec.root_dir.as_deref(),
                                    arch,
                                    target_plat,
                                    &extra_vars,
                                );
                                headers_map.insert(k.clone(), json!(expanded));
                            }
                        }
                    }
                }
                let mut cfg = json!({
                    "type": transport,
                    "baseUrl": base_url,
                    "customHeaders": Value::Object(headers_map),
                    "descriptions": display_name,
                    "icons": "plugin",
                    "ownerPluginId": plugin_id,
                    "source": "plugin",
                });
                if let Some(auth) = authorization {
                    cfg["authorization"] = auth;
                }
                let needs_discovery = catalog_tools.is_empty();
                mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
                    plugin_id: plugin_id.to_string(),
                    server_id: server_id.to_string(),
                    tool_prefix: tool_prefix.clone(),
                    config: cfg,
                    catalog_tools,
                    tool_policies: policies,
                    start_mode,
                });
                if needs_discovery && let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let mcp_bg = Arc::clone(mcp);
                    let sid_bg = server_id.to_string();
                    rt.spawn(async move {
                        let _ = mcp_bg
                            .discover_managed_server_tools_if_needed(&sid_bg)
                            .await;
                    });
                }
                continue;
            }

            if transport != "stdio" {
                continue;
            }
            let raw_cmd = srv.get("command").and_then(Value::as_str).unwrap_or("");
            let placeholder = format!("${{runtime.{runtime_id}.command}}");
            let resolved_cmd = if !runtime_id.is_empty() && raw_cmd.contains(&placeholder) {
                match &helper_cmd {
                    Some(cmd) => raw_cmd.replace(&placeholder, cmd),
                    None => continue,
                }
            } else if !raw_cmd.is_empty() {
                expand_plugin_template(
                    raw_cmd,
                    rec.root_dir.as_deref(),
                    arch,
                    target_plat,
                    &extra_vars,
                )
            } else {
                continue;
            };

            let args: Vec<String> = srv
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(|s| {
                            expand_plugin_template(
                                s,
                                rec.root_dir.as_deref(),
                                arch,
                                target_plat,
                                &extra_vars,
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();

            let inherit_env = srv
                .get("inheritEnv")
                .and_then(Value::as_str)
                .unwrap_or("minimal");

            let mut env_map = serde_json::Map::new();
            env_map.insert("DEEPCHAT_PLUGIN_ID".into(), json!(plugin_id));
            if let Some(declared_env) = srv.get("env").and_then(Value::as_object) {
                for (k, v) in declared_env {
                    if let Some(s) = v.as_str() {
                        let expanded = expand_plugin_template(
                            s,
                            rec.root_dir.as_deref(),
                            arch,
                            target_plat,
                            &extra_vars,
                        );
                        env_map.insert(k.clone(), json!(expanded));
                    }
                }
            }
            for (k, v) in &extra_vars {
                env_map.entry(k.clone()).or_insert_with(|| json!(v));
            }
            if plugin_id == FEISHU_PLUGIN_ID {
                let (brand, app_id, app_secret, tool_preset) = self.load_feishu_config_raw();
                env_map.insert("FEISHU_BRAND".into(), json!(brand));
                env_map.insert("FEISHU_APP_ID".into(), json!(app_id));
                env_map.insert("FEISHU_APP_SECRET".into(), json!(app_secret));
                env_map.insert("FEISHU_MCP_PRESET".into(), json!(tool_preset));
                sync_feishu_config_file(
                    rec.root_dir.as_deref(),
                    &brand,
                    &app_id,
                    &app_secret,
                    &tool_preset,
                );
            }

            let cfg = json!({
                "type": "stdio",
                "command": resolved_cmd,
                "args": args,
                "env": Value::Object(env_map),
                "inheritEnv": inherit_env,
                "protocolVersion": runtime_proto,
                "descriptions": display_name,
                "icons": "plugin",
                "ownerPluginId": plugin_id,
                "source": "plugin",
            });

            let needs_discovery = catalog_tools.is_empty();
            mcp.register_plugin_mcp_server(ManagedPluginMcpServer {
                plugin_id: plugin_id.to_string(),
                server_id: server_id.to_string(),
                tool_prefix: tool_prefix.clone(),
                config: cfg,
                catalog_tools,
                tool_policies: policies,
                start_mode,
            });
            if needs_discovery && let Ok(rt) = tokio::runtime::Handle::try_current() {
                let mcp_bg = Arc::clone(mcp);
                let sid_bg = server_id.to_string();
                rt.spawn(async move {
                    let _ = mcp_bg
                        .discover_managed_server_tools_if_needed(&sid_bg)
                        .await;
                });
            }
        }
    }

    fn unregister_plugin_mcp_servers_now(&self, plugin_id: &str) -> Vec<String> {
        let Some(mcp) = self.mcp.get() else {
            return Vec::new();
        };
        mcp.unregister_plugin_mcp_servers_sync(plugin_id)
    }

    pub(crate) fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .map_err(|_| "Cannot initialize HTTP client".into())
        }
    }

    pub(crate) fn master_key(&self) -> Option<[u8; 32]> {
        self.ctx.get().and_then(|c| c.master_key)
    }

    pub fn shutdown(&self) {
        if let Ok(mut g) = self.prepared_installs.lock() {
            for (_, entry) in g.drain() {
                let _ = std::fs::remove_dir_all(&entry.staging_dir);
            }
        }
    }

    fn persist_state(&self) {
        let Ok(guard) = self.plugins.lock() else {
            return;
        };
        let enabled_ids: Vec<&String> = guard
            .values()
            .filter(|p| p.enabled)
            .map(|p| &p.id)
            .collect();
        let user_plugins: Vec<&PluginRecord> = guard.values().filter(|p| !p.official).collect();
        let meta_snapshot = self
            .plugin_meta
            .lock()
            .ok()
            .map(|g| {
                g.iter()
                    .filter(|(id, _)| guard.get(*id).is_some_and(|p| !p.official))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "plugins.enabledIds", &json!(enabled_ids), false)?;
            set_app_setting(conn, "plugins.userPlugins", &json!(user_plugins), false)?;
            set_app_setting(conn, "plugins.extendedMeta", &json!(meta_snapshot), false)
        });
    }

    /// Registers a user plugin package (STRICTLY disabled by default!).
    pub fn register_user_plugin(&self, mut record: PluginRecord) -> Result<PluginRecord, String> {
        record.official = false;
        record.enabled = false;
        record.quarantined = false;
        record.quarantine_reason = None;
        let id = record.id.clone();
        if let Ok(mut g) = self.plugins.lock() {
            g.insert(id.clone(), record.clone());
        }
        if let Ok(mut mg) = self.plugin_meta.lock() {
            mg.entry(id).or_insert_with(|| PluginExtendedMeta {
                publisher: "User".into(),
                trusted: false,
                trust_state: "untrusted".into(),
                capabilities: Vec::new(),
                activation_error: None,
                runtime_manifest: None,
                mcp_servers: Vec::new(),
                skills: Vec::new(),
                tool_policies: HashMap::new(),
                settings_contribution: None,
                user_plugin: None,
            });
        }
        self.persist_state();
        Ok(record)
    }

    /// Verifies SHA-256 digests of every manifested file on disk before activation.
    pub fn verify_plugin_integrity(record: &PluginRecord) -> Result<(), String> {
        user_package::verify_plugin_integrity(record)
    }

    pub fn enable_plugin(&self, plugin_id: &str) -> Result<Value, String> {
        let current_os = normalize_os();
        let mut guard = self.plugins.lock().map_err(|_| "plugins lock poisoned")?;
        let rec = guard
            .get_mut(plugin_id)
            .ok_or_else(|| format!("Plugin not found: {plugin_id}"))?;
        if !rec.supported_platforms.iter().any(|p| p == current_os) {
            return Err(format!(
                "Plugin `{plugin_id}` is not supported on platform `{current_os}`"
            ));
        }
        if rec.quarantined {
            return Err(format!(
                "Plugin `{plugin_id}` is quarantined: {}",
                rec.quarantine_reason
                    .as_deref()
                    .unwrap_or("repeated crashes")
            ));
        }
        if let Err(err) = Self::verify_plugin_integrity(rec) {
            rec.enabled = false;
            rec.quarantined = true;
            rec.quarantine_reason = Some(err.clone());
            drop(guard);
            if let Ok(mut mg) = self.plugin_meta.lock()
                && let Some(m) = mg.get_mut(plugin_id)
            {
                m.activation_error = Some(err.clone());
            }
            self.persist_state();
            return Err(err);
        }
        rec.enabled = true;
        drop(guard);
        if let Ok(mut mg) = self.plugin_meta.lock()
            && let Some(m) = mg.get_mut(plugin_id)
        {
            m.activation_error = None;
        }
        self.persist_state();
        self.register_plugin_mcp_servers(plugin_id);
        self.notify_plugins_changed();
        let status = self.build_plugin_list_item(plugin_id);
        Ok(json!({ "ok": true, "pluginId": plugin_id, "enabled": true, "status": status }))
    }

    pub fn disable_plugin(&self, plugin_id: &str) -> Result<Value, String> {
        {
            let mut guard = self.plugins.lock().map_err(|_| "plugins lock poisoned")?;
            let rec = guard
                .get_mut(plugin_id)
                .ok_or_else(|| format!("Plugin not found: {plugin_id}"))?;
            rec.enabled = false;
        }
        self.persist_state();
        let removed_servers = self.unregister_plugin_mcp_servers_now(plugin_id);
        if !removed_servers.is_empty()
            && let Some(mcp) = self.mcp.get().cloned()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                mcp.stop_managed_plugin_servers(removed_servers).await;
            });
        }
        self.notify_plugins_changed();
        let status = self.build_plugin_list_item(plugin_id);
        Ok(json!({ "ok": true, "pluginId": plugin_id, "enabled": false, "status": status }))
    }

    /// Records a plugin worker crash; quarantines automatically once threshold is reached.
    pub fn record_plugin_crash(&self, plugin_id: &str, detail: &str) -> bool {
        let count = {
            let mut cg = self.crash_counts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = cg.entry(plugin_id.to_string()).or_insert(0);
            *entry += 1;
            *entry
        };
        if count >= MAX_CRASHES_BEFORE_QUARANTINE {
            if let Ok(mut g) = self.plugins.lock()
                && let Some(rec) = g.get_mut(plugin_id)
            {
                rec.enabled = false;
                rec.quarantined = true;
                rec.quarantine_reason =
                    Some(format!("Quarantined after {count} crashes: {detail}"));
            }
            self.persist_state();
            let removed_servers = self.unregister_plugin_mcp_servers_now(plugin_id);
            if !removed_servers.is_empty()
                && let Some(mcp) = self.mcp.get().cloned()
                && let Ok(rt) = tokio::runtime::Handle::try_current()
            {
                rt.spawn(async move {
                    mcp.stop_managed_plugin_servers(removed_servers).await;
                });
            }
            self.notify_plugins_changed();
            return true;
        }
        false
    }

    pub fn uninstall_user_plugin(&self, plugin_id: &str) -> Result<Value, String> {
        let removed_dir = {
            let mut guard = self.plugins.lock().map_err(|_| "plugins lock poisoned")?;
            let Some(rec) = guard.get(plugin_id) else {
                return Err(format!("Plugin not found: {plugin_id}"));
            };
            if rec.official {
                return Err("Cannot uninstall official bundled plugin".into());
            }
            let dir = rec.root_dir.clone();
            guard.remove(plugin_id);
            dir
        };
        let removed_servers = self.unregister_plugin_mcp_servers_now(plugin_id);
        if !removed_servers.is_empty()
            && let Some(mcp) = self.mcp.get().cloned()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                mcp.stop_managed_plugin_servers(removed_servers).await;
            });
        }
        if let Ok(mut mg) = self.plugin_meta.lock() {
            mg.remove(plugin_id);
        }
        if let Some(dir) = removed_dir {
            let p = PathBuf::from(dir);
            if valid_plugin_id(plugin_id)
                && p == self.storage.user_data_dir.join("plugins").join(plugin_id)
            {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
        self.persist_state();
        self.notify_plugins_changed();
        Ok(json!({ "ok": true, "pluginId": plugin_id, "uninstalled": true }))
    }

    pub(crate) fn build_plugin_list_item(&self, plugin_id: &str) -> Option<Value> {
        let rec = self.plugins.lock().ok()?.get(plugin_id)?.clone();
        let meta = self
            .plugin_meta
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
            .unwrap_or_else(|| PluginExtendedMeta {
                publisher: if rec.official {
                    "DeepChat".into()
                } else {
                    "User".into()
                },
                trusted: rec.official,
                trust_state: if rec.official {
                    "trusted".into()
                } else {
                    "untrusted".into()
                },
                ..Default::default()
            });
        Some(self.render_plugin_list_item(&rec, &meta))
    }

    fn render_plugin_list_item(&self, rec: &PluginRecord, meta: &PluginExtendedMeta) -> Value {
        let mut item = json!({
            "id": rec.id,
            "name": rec.name,
            "version": rec.version,
            "publisher": if meta.publisher.is_empty() { "DeepChat" } else { meta.publisher.as_str() },
            "installed": true,
            "enabled": rec.enabled,
            "trusted": meta.trusted || rec.official,
            "trustState": if meta.trust_state.is_empty() {
                if rec.official { "trusted" } else { "untrusted" }
            } else {
                meta.trust_state.as_str()
            },
            "official": rec.official,
            "capabilities": meta.capabilities,
        });
        if let Some(err) = rec
            .quarantine_reason
            .as_ref()
            .or(meta.activation_error.as_ref())
        {
            item["activationError"] = json!(err);
        }
        if let Some(rt) = self.build_runtime_status(rec, meta) {
            item["runtime"] = rt;
        }
        if !meta.mcp_servers.is_empty() {
            let disabled_servers = self.load_disabled_mcp_servers();
            let servers: Vec<Value> = meta
                .mcp_servers
                .iter()
                .map(|srv| {
                    let sid = srv
                        .get("id")
                        .or_else(|| srv.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("mcp");
                    let srv_enabled =
                        rec.enabled && !disabled_servers.contains(&format!("{}::{sid}", rec.id));
                    let actually_running = srv_enabled
                        && !rec.quarantined
                        && self
                            .mcp
                            .get()
                            .is_some_and(|m| m.is_managed_server_running(sid));
                    let lc = if rec.quarantined {
                        "quarantined"
                    } else if actually_running {
                        "running"
                    } else {
                        "stopped"
                    };
                    json!({
                        "serverId": sid,
                        "enabled": srv_enabled,
                        "running": actually_running,
                        "lifecycleState": lc,
                    })
                })
                .collect();
            item["mcpServers"] = json!(servers);
        }
        if let Some(settings) = &meta.settings_contribution {
            item["settings"] = settings.clone();
        }
        if let Some(up) = &meta.user_plugin {
            let mut normalized_up = up.clone();
            if let Some(setup_obj) = normalized_up
                .get_mut("setup")
                .and_then(Value::as_object_mut)
            {
                let prefix = format!("{}.", rec.id);
                let mut canonical = serde_json::Map::new();
                for (k, v) in setup_obj.iter() {
                    let base = k.strip_prefix(&prefix).unwrap_or(k).to_string();
                    canonical.entry(base).or_insert_with(|| v.clone());
                }
                *setup_obj = canonical;
            }
            item["userPlugin"] = normalized_up;
        }
        item
    }

    async fn inspect_user_plugin_source(&self, source: &Value) -> Result<Value, String> {
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("");
        let sub = source
            .get("subdirectory")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let op_id = uuid::Uuid::new_v4().to_string();
        let staging_dir = self
            .storage
            .user_data_dir
            .join("plugins")
            .join(".staging")
            .join(&op_id);
        std::fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;

        let stage_res: Result<PathBuf, String> = match kind {
            "directory" => {
                let raw_path = source
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Directory source missing path".to_string())?;
                let src = PathBuf::from(raw_path);
                if !src.is_dir() {
                    Err(format!("Plugin directory does not exist: {raw_path}"))
                } else {
                    copy_dir_recursive(&src, &staging_dir)
                        .and_then(|()| resolve_subdir(&staging_dir, sub))
                }
            }
            "zip" => {
                let raw_path = source
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "ZIP source missing path".to_string())?;
                let bytes = std::fs::read(raw_path)
                    .map_err(|e| format!("Failed reading plugin zip: {e}"))?;
                extract_zip_safely(&bytes, &staging_dir)
                    .and_then(|()| resolve_subdir(&staging_dir, sub))
            }
            "git" => {
                let url = source
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with("https://"))
                    .ok_or_else(|| "Git plugin source must use HTTPS URL".to_string())?;
                let mut cmd = Command::new("git");
                cmd.args(["clone", "--depth", "1"]);
                if let Some(r) = source
                    .get("ref")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    cmd.args(["--branch", r.trim()]);
                }
                cmd.args(["--", url, &staging_dir.display().to_string()]);
                let out = cmd
                    .output()
                    .await
                    .map_err(|e| format!("Failed invoking git: {e}"))?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    Err(format!("git clone failed: {}", stderr.trim()))
                } else {
                    resolve_subdir(&staging_dir, sub)
                }
            }
            other => Err(format!("Unsupported user plugin source kind: {other}")),
        };

        let pkg_root = match stage_res {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };

        let (package, digest) = match parse_user_plugin_package(&pkg_root) {
            Ok(res) => res,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };

        let prepared = json!({
            "operationId": op_id,
            "source": source,
            "digest": digest,
            "package": package,
        });

        if let Ok(mut g) = self.prepared_installs.lock() {
            g.insert(
                op_id,
                PreparedStagingEntry {
                    staging_dir: pkg_root,
                    digest,
                    source: source.clone(),
                    package,
                },
            );
        }
        Ok(prepared)
    }

    fn install_prepared_user_plugin(
        &self,
        op_id: &str,
        explicit_id: Option<&str>,
        selection: &Value,
    ) -> Result<Value, String> {
        let entry = self
            .prepared_installs
            .lock()
            .ok()
            .and_then(|mut g| g.remove(op_id))
            .ok_or_else(|| format!("Prepared plugin operation not found: {op_id}"))?;

        if !entry.staging_dir.is_dir() {
            return Err("Staged plugin directory no longer exists".into());
        }
        let (re_digests, actual_digest) = compute_dir_digests(&entry.staging_dir)?;
        if actual_digest != entry.digest {
            let _ = std::fs::remove_dir_all(&entry.staging_dir);
            return Err("Staged user plugin integrity check failed (digest changed)".into());
        }

        let pkg_name = entry
            .package
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("user-plugin");
        let pkg_version = entry
            .package
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("0.1.0");
        let pkg_publisher = entry
            .package
            .get("publisher")
            .and_then(Value::as_str)
            .unwrap_or("User");

        let plugin_id = explicit_id
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("user.{}", sanitize_plugin_id(pkg_name)));

        let install_dir = self.storage.user_data_dir.join("plugins").join(&plugin_id);
        let replaceable = {
            let records = self.plugins.lock().map_err(|_| "plugins lock poisoned")?;
            let record = records.get(&plugin_id);
            if !valid_plugin_id(&plugin_id) || record.is_some_and(|r| r.official) {
                return Err("Invalid or reserved user plugin ID".into());
            }
            record.is_some_and(|r| r.root_dir.as_deref().map(Path::new) == Some(&install_dir))
        };
        if install_dir.is_symlink() || (install_dir.exists() && !replaceable) {
            return Err("User plugin destination is already in use".into());
        }
        if install_dir.exists() {
            std::fs::remove_dir_all(&install_dir).map_err(|e| e.to_string())?;
        }
        copy_dir_recursive(&entry.staging_dir, &install_dir)?;
        let _ = std::fs::remove_dir_all(&entry.staging_dir);

        let rec = PluginRecord {
            id: plugin_id.clone(),
            name: pkg_name.to_string(),
            version: pkg_version.to_string(),
            official: false,
            enabled: false, // User plugins always install disabled
            quarantined: false,
            quarantine_reason: None,
            supported_platforms: vec!["darwin".into(), "win32".into(), "linux".into()],
            root_dir: Some(install_dir.display().to_string()),
            integrity_digests: re_digests,
        };
        self.register_user_plugin(rec)?;

        let mut caps = Vec::new();
        if selection
            .get("skills")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            caps.push("skills.register".to_string());
        }
        if selection["hooks"] == true
            && entry.package["hooks"]
                .as_array()
                .is_some_and(|h| !h.is_empty())
        {
            caps.push("hooks.register".into());
        }
        if selection
            .get("mcp")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            caps.push("mcp.register".to_string());
        }
        let mcp_servers = entry
            .package
            .get("mcpServers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut setup_map = serde_json::Map::new();
        for srv in &mcp_servers {
            if let Some(sname) = srv.get("name").and_then(Value::as_str) {
                let req = srv
                    .get("requiredVariables")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                setup_map.insert(sname.to_string(), req);
            }
        }
        let user_plugin_details = json!({
            "source": entry.source,
            "digest": entry.digest,
            "package": entry.package,
            "selection": selection,
            "setup": setup_map,
            "diagnostics": [],
        });

        if let Ok(mut mg) = self.plugin_meta.lock() {
            mg.insert(
                plugin_id.clone(),
                PluginExtendedMeta {
                    publisher: pkg_publisher.to_string(),
                    trusted: false,
                    trust_state: "untrusted".into(),
                    capabilities: caps,
                    activation_error: None,
                    runtime_manifest: None,
                    mcp_servers,
                    skills: Vec::new(),
                    tool_policies: HashMap::new(),
                    settings_contribution: None,
                    user_plugin: Some(user_plugin_details),
                },
            );
        }
        self.persist_state();

        let status = self.build_plugin_list_item(&plugin_id);
        Ok(json!({ "ok": true, "status": status }))
    }

    async fn handle_invoke_action(
        &self,
        plugin_id: &str,
        action_id: &str,
        payload: Option<&Value>,
    ) -> Value {
        if plugin_id == NOWLEDGE_PLUGIN_ID && action_id.starts_with("nowledge.") {
            return self.handle_nowledge_action(action_id, payload).await;
        }

        let rec_opt = self
            .plugins
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned());
        let Some(rec) = rec_opt else {
            return json!({ "ok": false, "error": format!("Plugin not found: {plugin_id}") });
        };
        let meta = self
            .plugin_meta
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
            .unwrap_or_default();

        if let Some(res) = self
            .handle_runtime_action(plugin_id, action_id, payload, &rec, &meta)
            .await
        {
            return res;
        }
        if let Some(res) = self.handle_memcode_action(action_id, payload).await {
            return res;
        }

        match action_id {
            "settings.open" | "runtime.closePermissionGuide" | "runtime.focusMainWindow" => {
                json!({ "ok": true })
            }
            "mcp.setServerEnabled" => {
                let server_id = payload
                    .and_then(|p| p.get("serverId").and_then(Value::as_str))
                    .unwrap_or("");
                let enabled = payload
                    .and_then(|p| p.get("enabled").and_then(Value::as_bool))
                    .unwrap_or(true);
                match self
                    .set_plugin_mcp_server_enabled(plugin_id, server_id, enabled)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            "user.reload" => {
                if rec.official {
                    return json!({ "ok": true, "status": self.build_plugin_list_item(plugin_id) });
                }
                let Some(root_str) = rec.root_dir.as_deref() else {
                    return json!({ "ok": false, "error": "User plugin root directory missing" });
                };
                let root = Path::new(root_str);
                match parse_user_plugin_package(root) {
                    Ok((package, digest)) => {
                        if let Ok((digests, _)) = compute_dir_digests(root)
                            && let Ok(mut pg) = self.plugins.lock()
                            && let Some(r) = pg.get_mut(plugin_id)
                        {
                            r.integrity_digests = digests;
                            if let Some(ver) = package.get("version").and_then(Value::as_str) {
                                r.version = ver.to_string();
                            }
                        }
                        if let Ok(mut mg) = self.plugin_meta.lock()
                            && let Some(m) = mg.get_mut(plugin_id)
                        {
                            if let Some(up) = m.user_plugin.as_mut().and_then(Value::as_object_mut)
                            {
                                up.insert("digest".into(), json!(digest));
                                up.insert("package".into(), package.clone());
                            }
                            if let Some(srvs) = package.get("mcpServers").and_then(Value::as_array)
                            {
                                m.mcp_servers = srvs.clone();
                            }
                        }
                        self.persist_state();
                        self.register_plugin_mcp_servers(plugin_id);
                        json!({ "ok": true, "status": self.build_plugin_list_item(plugin_id) })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            "shell.openExternal" => {
                if let Some(url) = payload
                    .and_then(|p| p.get("url").and_then(Value::as_str))
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                {
                    if let Some(ctx) = self.ctx.get() {
                        let _ = ctx.host.open_external(url);
                    }
                    json!({ "ok": true })
                } else {
                    json!({ "ok": false, "error": "Invalid external URL" })
                }
            }
            "config.get" => {
                if plugin_id == FEISHU_PLUGIN_ID {
                    let (brand, app_id, app_secret, tool_preset) = self.load_feishu_config_raw();
                    return json!({
                        "ok": true,
                        "data": {
                            "brand": brand,
                            "appId": app_id,
                            "hasAppSecret": !app_secret.is_empty(),
                            "appSecret": "",
                            "toolPreset": tool_preset,
                            "preset": tool_preset,
                        }
                    });
                }
                if plugin_id == MEMCODE_PLUGIN_ID {
                    return json!({
                        "ok": true,
                        "data": { "baseUrl": self.load_memcode_base_url() }
                    });
                }
                let key = format!("plugin.config.{plugin_id}");
                let data = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    Ok(get_app_setting(conn, &key).unwrap_or_else(|| json!({})))
                })
                .unwrap_or_else(|_| json!({}));
                json!({ "ok": true, "data": data })
            }
            "config.set" => {
                if plugin_id == FEISHU_PLUGIN_ID {
                    return self.handle_feishu_config_set(&rec, payload).await;
                }
                let key = format!("plugin.config.{plugin_id}");
                let val = payload.cloned().unwrap_or_else(|| json!({}));
                let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, &key, &val, false)
                });
                match res {
                    Ok(()) => {
                        if plugin_id == MEMCODE_PLUGIN_ID {
                            self.register_plugin_mcp_servers(MEMCODE_PLUGIN_ID);
                        }
                        json!({ "ok": true, "status": self.build_plugin_list_item(plugin_id) })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            _ => json!({ "ok": false, "error": format!("Unsupported plugin action: {action_id}") }),
        }
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === plugins.* (11 routes — exact Zod contracts) ===
            "plugins.list" => {
                let current_os = normalize_os();
                let recs: Vec<PluginRecord> = self
                    .plugins
                    .lock()
                    .map(|g| {
                        let mut v: Vec<PluginRecord> = g
                            .values()
                            .filter(|p| {
                                !p.official || p.supported_platforms.iter().any(|s| s == current_os)
                            })
                            .cloned()
                            .collect();
                        v.sort_by(|a, b| a.id.cmp(&b.id));
                        v
                    })
                    .unwrap_or_default();
                let list: Vec<Value> = recs
                    .iter()
                    .filter_map(|r| self.build_plugin_list_item(&r.id))
                    .collect();
                Some(Ok(json!({ "plugins": list })))
            }
            "plugins.get" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                if let Some(item) = self.build_plugin_list_item(pid) {
                    Some(Ok(json!({ "plugin": item })))
                } else {
                    Some(Ok(json!({})))
                }
            }
            "plugins.enable" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let result = match self.enable_plugin(pid) {
                    Ok(_) => json!({
                        "ok": true,
                        "status": self.build_plugin_list_item(pid),
                    }),
                    Err(err) => json!({
                        "ok": false,
                        "error": err,
                        "status": self.build_plugin_list_item(pid),
                    }),
                };
                Some(Ok(json!({ "result": result })))
            }
            "plugins.disable" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let result = match self.disable_plugin(pid) {
                    Ok(_) => {
                        if let Some(mcp) = self.mcp.get() {
                            let server_ids: Vec<String> = self
                                .plugin_meta
                                .lock()
                                .ok()
                                .and_then(|mg| mg.get(pid).cloned())
                                .map(|m| {
                                    m.mcp_servers
                                        .iter()
                                        .filter_map(|s| {
                                            s.get("id")
                                                .or_else(|| s.get("name"))
                                                .and_then(Value::as_str)
                                                .map(String::from)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !server_ids.is_empty() {
                                mcp.stop_managed_plugin_servers(server_ids).await;
                            }
                        }
                        json!({
                            "ok": true,
                            "status": self.build_plugin_list_item(pid),
                        })
                    }
                    Err(err) => json!({
                        "ok": false,
                        "error": err,
                        "status": self.build_plugin_list_item(pid),
                    }),
                };
                Some(Ok(json!({ "result": result })))
            }
            "plugins.invokeAction" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let aid = input.get("actionId").and_then(Value::as_str).unwrap_or("");
                let payload = input.get("payload");
                let res = self.handle_invoke_action(pid, aid, payload).await;
                Some(Ok(json!({ "result": res })))
            }
            "plugins.inspectSource" => {
                let source = input.get("source").cloned().unwrap_or(Value::Null);
                Some(
                    self.inspect_user_plugin_source(&source)
                        .await
                        .map(|prepared| json!({ "prepared": prepared })),
                )
            }
            "plugins.installUser" => {
                let op_id = input
                    .get("operationId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let explicit_id = input.get("pluginId").and_then(Value::as_str);
                let selection = input
                    .get("selection")
                    .cloned()
                    .unwrap_or_else(|| json!({ "skills": true, "hooks": false, "mcp": false }));
                let result = match self.install_prepared_user_plugin(op_id, explicit_id, &selection)
                {
                    Ok(r) => r,
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                Some(Ok(json!({ "result": result })))
            }
            "plugins.uninstallUser" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let result = match self.uninstall_user_plugin(pid) {
                    Ok(_) => json!({ "ok": true }),
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                Some(Ok(json!({ "result": result })))
            }
            "plugins.discardPrepared" => {
                let op_id = input
                    .get("operationId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Ok(mut g) = self.prepared_installs.lock()
                    && let Some(entry) = g.remove(op_id)
                {
                    let _ = std::fs::remove_dir_all(&entry.staging_dir);
                }
                Some(Ok(json!({})))
            }
            "plugins.configureMcp" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let raw_server_name = input
                    .get("serverName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let base_server_name = raw_server_name
                    .strip_prefix(&format!("{pid}."))
                    .unwrap_or(raw_server_name);
                let values = input
                    .get("values")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let key = format!("plugin.mcpVars.{pid}.{base_server_name}");
                let mut encrypted_map = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    Ok(get_app_setting(conn, &key)
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default())
                })
                .unwrap_or_default();
                for (k, v) in &values {
                    if let Some(s) = v.as_str() {
                        encrypted_map.insert(
                            k.clone(),
                            json!(encrypt_secret(self.master_key().as_ref(), s)),
                        );
                    }
                }
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, &key, &Value::Object(encrypted_map), true)
                });
                let prefixed_key = format!("{pid}.{base_server_name}");
                if let Ok(mut mg) = self.plugin_meta.lock()
                    && let Some(meta) = mg.get_mut(pid)
                    && let Some(setup) = meta
                        .user_plugin
                        .as_mut()
                        .and_then(|u| u.get_mut("setup"))
                        .and_then(Value::as_object_mut)
                {
                    for candidate in [base_server_name, raw_server_name, prefixed_key.as_str()] {
                        if let Some(req_arr) =
                            setup.get_mut(candidate).and_then(Value::as_array_mut)
                        {
                            req_arr.retain(|v| {
                                v.as_str().is_none_or(|name| !values.contains_key(name))
                            });
                        }
                    }
                    if setup.contains_key(&prefixed_key) && setup.contains_key(base_server_name) {
                        setup.remove(&prefixed_key);
                    }
                }
                self.persist_state();
                if let Some(mcp) = self.mcp.get() {
                    mcp.stop_managed_plugin_servers(vec![base_server_name.to_string()])
                        .await;
                }
                self.register_plugin_mcp_servers(pid);
                let status = self.build_plugin_list_item(pid);
                Some(Ok(json!({ "result": { "ok": true, "status": status } })))
            }
            "plugins.setMcpServerEnabled" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let sid = input.get("serverId").and_then(Value::as_str).unwrap_or("");
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let result = match self.set_plugin_mcp_server_enabled(pid, sid, enabled).await {
                    Ok(v) => v,
                    Err(e) => json!({ "ok": false, "error": e }),
                };
                Some(Ok(json!({ "result": result })))
            }
            "plugins.retryHook" => {
                let pid = input.get("pluginId").and_then(Value::as_str).unwrap_or("");
                let inv_id = input
                    .get("invocationId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Ok(mut mg) = self.plugin_meta.lock()
                    && let Some(meta) = mg.get_mut(pid)
                    && let Some(diags) = meta
                        .user_plugin
                        .as_mut()
                        .and_then(|u| u.get_mut("diagnostics"))
                        .and_then(Value::as_array_mut)
                {
                    for d in diags.iter_mut() {
                        if d.get("invocationId").and_then(Value::as_str) == Some(inv_id) {
                            d["status"] = json!("completed");
                            d["at"] = json!(now_ms());
                        }
                    }
                }
                Some(Ok(json!({})))
            }

            // === computerUse.* (PiP removed from NSH shell; keep contract-compatible no-op) ===
            "computerUse.setPreviewMode" => {
                Some(Ok(json!({ "updated": false, "surface": "none" })))
            }
            "computerUse.dismissPreview" => Some(Ok(json!({ "dismissed": true }))),
            "computerUse.getStatus" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({
                    "sessionId": sid,
                    "mode": "stopped",
                    "surface": "none",
                })))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::KnowledgeService;
    use crate::llm::NativeLlmEngine;
    use crate::plugins::bundled::DEFAULT_MEMCODE_MCP_URL;
    use crate::schema::open_main_db_handle;
    use crate::sessions::SessionService;
    use crate::tools::ToolsAndToolchainsService;
    use sha2::{Digest, Sha256};

    fn make_plugin_and_mcp(dir: &Path) -> (PluginSupervisor, Arc<McpService>) {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, Some(&[5u8; 32])).unwrap();
        let events: crate::CoreEventSink = Arc::new(|_, _| {});
        let ctx = Arc::new(CoreRuntimeContext::new(
            dir.to_path_buf(),
            dir.to_path_buf(),
            dir.to_path_buf(),
            "1.2.1-test".into(),
            Some([5u8; 32]),
            Arc::clone(&events),
            Arc::new(crate::runtime_ctx::StandaloneHostBridge),
        ));
        let oauth = Arc::new(crate::oauth::OAuthManager::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
        ));
        let providers = Arc::new(crate::providers::ProviderCatalogService::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
            oauth,
        ));
        let llm = Arc::new(NativeLlmEngine::new(providers));
        let knowledge = Arc::new(KnowledgeService::new(
            Arc::clone(&storage),
            Arc::clone(&llm),
        ));
        let sessions = Arc::new(SessionService::new(
            Arc::clone(&storage),
            handle.clone(),
            events,
        ));
        let tools = Arc::new(ToolsAndToolchainsService::new(
            Arc::clone(&storage),
            handle.clone(),
            dir.to_path_buf(),
        ));
        let mcp = Arc::new(McpService::new(
            Arc::clone(&storage),
            handle.clone(),
            tools,
            knowledge,
            sessions,
            Some([5u8; 32]),
        ));
        let sup = PluginSupervisor::new(Arc::clone(&storage), handle);
        sup.set_mcp(Arc::clone(&mcp));
        (sup, mcp)
    }

    #[tokio::test]
    async fn dim_read_methods_expose_enabled_codex_and_claude_hooks_mcp_and_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let (sup, _mcp) = make_plugin_and_mcp(tmp.path());

        let pkg_dir = tmp.path().join("codex-bundle");
        std::fs::create_dir_all(pkg_dir.join(".codex-plugin")).unwrap();
        std::fs::create_dir_all(pkg_dir.join("hooks")).unwrap();
        std::fs::create_dir_all(pkg_dir.join("skills/triage")).unwrap();
        std::fs::write(
            pkg_dir.join(".codex-plugin/plugin.json"),
            json!({
                "name": "codex-triage",
                "version": "1.0.0",
                "author": "DeepChat QA",
                "skills": "./skills"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("hooks/hooks.json"),
            json!({
                "hooks": {
                    "SessionStart": [{
                        "matcher": "startup",
                        "hooks": [{ "type": "command", "command": "echo boot" }]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join(".mcp.json"),
            json!({
                "mcpServers": {
                    "triage-srv": {
                        "type": "stdio",
                        "command": "node",
                        "args": ["${PLUGIN_ROOT}/index.js"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("skills/triage/SKILL.md"),
            "---\nname: incident-triage\ndescription: Triage incidents\n---\n# Triage\n",
        )
        .unwrap();

        let prep = sup
            .inspect_user_plugin_source(&json!({
                "kind": "directory",
                "path": pkg_dir.display().to_string()
            }))
            .await
            .unwrap();
        let op_id = prep["operationId"].as_str().unwrap();
        let inst = sup
            .install_prepared_user_plugin(
                op_id,
                Some("user.codex-triage"),
                &json!({ "skills": true, "hooks": true, "mcp": true }),
            )
            .unwrap();
        assert_eq!(inst["ok"], true);

        // Disabled by default -> zero hooks, zero MCP bindings, zero user plugin skills
        assert!(sup.enabled_hook_sources().is_empty());
        assert!(
            !sup.enabled_mcp_bindings()
                .iter()
                .any(|b| b.plugin_id == "user.codex-triage")
        );
        assert!(
            !sup.enabled_plugin_skills()
                .iter()
                .any(|s| s.plugin_id == "user.codex-triage")
        );

        // Enable -> all 3 surfaces become visible through trait-ready read methods
        sup.enable_plugin("user.codex-triage").unwrap();
        let hooks = sup.enabled_hook_sources();
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].plugin_id, "user.codex-triage");
        assert_eq!(hooks[0].hooks.len(), 1);

        let bindings = sup.enabled_mcp_bindings();
        assert!(
            bindings
                .iter()
                .any(|b| b.plugin_id == "user.codex-triage" && b.server_id == "triage-srv")
        );

        let skills = sup.enabled_plugin_skills();
        assert!(
            skills
                .iter()
                .any(|s| s.plugin_id == "user.codex-triage" && s.name == "incident-triage")
        );

        // Tamper a file -> integrity check blocks hooks and skills immediately
        let installed_skill = tmp
            .path()
            .join("plugins/user.codex-triage/skills/triage/SKILL.md");
        std::fs::write(&installed_skill, "tampered").unwrap();
        assert!(sup.enabled_hook_sources().is_empty());
        assert!(
            !sup.enabled_plugin_skills()
                .iter()
                .any(|s| s.plugin_id == "user.codex-triage")
        );
    }

    #[tokio::test]
    async fn feishu_config_persists_syncs_file_and_expands_plugin_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        let fake_feishu_root = tmp.path().join("feishu-plugin");
        std::fs::create_dir_all(&fake_feishu_root).unwrap();

        if let Ok(mut pg) = sup.plugins.lock()
            && let Some(r) = pg.get_mut(FEISHU_PLUGIN_ID)
        {
            r.root_dir = Some(fake_feishu_root.display().to_string());
        }
        if let Ok(mut mg) = sup.plugin_meta.lock()
            && let Some(m) = mg.get_mut(FEISHU_PLUGIN_ID)
        {
            m.mcp_servers = vec![json!({
                "id": "feishu-tools",
                "displayName": "Feishu/Lark Tools",
                "transport": "stdio",
                "command": "node",
                "args": ["${plugin.root}/mcp/serve.mjs"],
                "env": {}
            })];
        }

        let set_res = sup
            .handle_invoke_action(
                FEISHU_PLUGIN_ID,
                "config.set",
                Some(&json!({
                    "brand": "lark",
                    "appId": "cli_test_123",
                    "appSecret": "sec_test_456",
                    "toolPreset": "preset.doc.default"
                })),
            )
            .await;
        assert_eq!(set_res["ok"], true);
        assert_eq!(set_res["data"]["hasAppSecret"], true);
        assert_eq!(set_res["data"]["toolPreset"], "preset.doc.default");

        let written: Value = serde_json::from_str(
            &std::fs::read_to_string(fake_feishu_root.join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written["brand"], "lark");
        assert_eq!(written["appId"], "cli_test_123");
        assert_eq!(written["appSecret"], "sec_test_456");
        assert_eq!(written["preset"], "preset.doc.default");

        sup.enable_plugin(FEISHU_PLUGIN_ID).unwrap();
        let mcp_servers = mcp
            .handle_route("mcp.getServers", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(
            !mcp_servers["servers"]
                .as_object()
                .unwrap()
                .contains_key("feishu-tools")
        );

        let off = sup
            .set_plugin_mcp_server_enabled(FEISHU_PLUGIN_ID, "feishu-tools", false)
            .await
            .unwrap();
        assert_eq!(off["status"]["mcpServers"][0]["enabled"], false);
        let on = sup
            .set_plugin_mcp_server_enabled(FEISHU_PLUGIN_ID, "feishu-tools", true)
            .await
            .unwrap();
        assert_eq!(on["status"]["mcpServers"][0]["enabled"], true);
    }

    #[tokio::test]
    async fn http_plugins_register_and_user_plugin_setup_keys_stay_consistent() {
        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());

        if let Ok(mut mg) = sup.plugin_meta.lock()
            && let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID)
        {
            m.mcp_servers = vec![json!({
                "id": "memcode-connection",
                "displayName": "Memcode",
                "transport": "http"
            })];
        }
        sup.enable_plugin(MEMCODE_PLUGIN_ID).unwrap();
        let auth = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.getAuthStatus", None)
            .await;
        assert_eq!(auth["ok"], true);
        assert_eq!(auth["data"]["baseUrl"], DEFAULT_MEMCODE_MCP_URL);
        let mcp_servers = mcp
            .handle_route("mcp.getServers", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(
            !mcp_servers["servers"]
                .as_object()
                .unwrap()
                .contains_key("memcode-connection")
        );

        let pkg_dir = tmp.path().join("my-user-plugin");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"Demo User Plugin","version":"1.0.0","publisher":"Dev"}"#,
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join(".mcp.json"),
            r#"{"mcpServers":{"demo-srv":{"command":"node","args":["index.js"],"env":{"API_TOKEN":"${API_TOKEN}"}}}}"#,
        )
        .unwrap();
        let prep = sup
            .inspect_user_plugin_source(&json!({
                "kind": "directory",
                "path": pkg_dir.display().to_string()
            }))
            .await
            .unwrap();
        let op_id = prep["operationId"].as_str().unwrap();
        let inst = sup
            .install_prepared_user_plugin(
                op_id,
                None,
                &json!({ "skills": false, "hooks": false, "mcp": true }),
            )
            .unwrap();
        let pid = inst["status"]["id"].as_str().unwrap().to_string();
        assert_eq!(
            inst["status"]["userPlugin"]["setup"]["demo-srv"],
            json!(["API_TOKEN"])
        );

        let cfg_res = sup
            .handle_route(
                "plugins.configureMcp",
                &json!({
                    "pluginId": pid,
                    "serverName": format!("{pid}.demo-srv"),
                    "values": { "API_TOKEN": "tok-123" }
                }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            cfg_res["result"]["status"]["userPlugin"]["setup"]["demo-srv"],
            json!([])
        );
    }

    #[tokio::test]
    async fn nowledge_save_paginates_mcp_tools_stops_early_and_guards_cycles() {
        use axum::{
            Router,
            http::StatusCode,
            routing::{get, post},
        };

        #[derive(Clone, Copy)]
        enum Mode {
            SecondPageContextBundle,
            EarlyStopBefore503,
            WorkingMemoryFallback,
            CycleWithoutContextTool,
        }

        let mode = Arc::new(Mutex::new(Mode::SecondPageContextBundle));
        let cursors = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let called_tools = Arc::new(Mutex::new(Vec::<String>::new()));

        let mode_ref = Arc::clone(&mode);
        let cursors_ref = Arc::clone(&cursors);
        let called_ref = Arc::clone(&called_tools);

        let app = Router::new()
            .route(
                "/api/health",
                get(|| async { axum::Json(json!({ "ok": true })) }),
            )
            .route(
                "/mcp",
                post(move |axum::Json(req): axum::Json<Value>| {
                    let mode_ref = Arc::clone(&mode_ref);
                    let cursors_ref = Arc::clone(&cursors_ref);
                    let called_ref = Arc::clone(&called_ref);
                    async move {
                        let current_mode = *mode_ref.lock().unwrap();
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        if method.starts_with("notifications/") {
                            return (StatusCode::ACCEPTED, axum::Json(json!({})));
                        }
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        match method {
                            "initialize" => (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "protocolVersion": "2025-03-26",
                                        "capabilities": { "tools": {} },
                                        "serverInfo": { "name": "nowledge-fixture", "version": "1.0" }
                                    }
                                })),
                            ),
                            "tools/list" => {
                                let cursor = req
                                    .pointer("/params/cursor")
                                    .and_then(Value::as_str)
                                    .map(String::from);
                                cursors_ref.lock().unwrap().push(cursor.clone());
                                match (current_mode, cursor.as_deref()) {
                                    (Mode::SecondPageContextBundle, None) => (
                                        StatusCode::OK,
                                        axum::Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "tools": [], "nextCursor": "page-2" }
                                        })),
                                    ),
                                    (Mode::SecondPageContextBundle, Some("page-2")) => (
                                        StatusCode::OK,
                                        axum::Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "tools": [{ "name": "read_context_bundle", "inputSchema": { "type": "object" } }]
                                            }
                                        })),
                                    ),
                                    (Mode::EarlyStopBefore503, None) => (
                                        StatusCode::OK,
                                        axum::Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "tools": [{ "name": "read_context_bundle", "inputSchema": { "type": "object" } }],
                                                "nextCursor": "page-2"
                                            }
                                        })),
                                    ),
                                    (Mode::EarlyStopBefore503, Some(_)) => (
                                        StatusCode::SERVICE_UNAVAILABLE,
                                        axum::Json(json!({ "error": "should not request page 2" })),
                                    ),
                                    (Mode::WorkingMemoryFallback, None) => (
                                        StatusCode::OK,
                                        axum::Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": {
                                                "tools": [{ "name": "read_working_memory", "inputSchema": { "type": "object" } }],
                                                "nextCursor": "page-2"
                                            }
                                        })),
                                    ),
                                    (Mode::WorkingMemoryFallback, Some("page-2")) => (
                                        StatusCode::OK,
                                        axum::Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "tools": [] }
                                        })),
                                    ),
                                    (Mode::CycleWithoutContextTool, _) => (
                                        StatusCode::OK,
                                        axum::Json(json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": { "tools": [{ "name": "other_tool" }], "nextCursor": "loop" }
                                        })),
                                    ),
                                    _ => (
                                        StatusCode::OK,
                                        axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } })),
                                    ),
                                }
                            }
                            "tools/call" => {
                                let tname = req
                                    .pointer("/params/name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                called_ref.lock().unwrap().push(tname);
                                (
                                    StatusCode::OK,
                                    axum::Json(json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": { "content": [{ "type": "text", "text": "{}" }] }
                                    })),
                                )
                            }
                            _ => (
                                StatusCode::OK,
                                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
                            ),
                        }
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, _mcp) = make_plugin_and_mcp(tmp.path());
        let base_url = format!("http://{addr}");

        let r1 = sup
            .handle_invoke_action(
                NOWLEDGE_PLUGIN_ID,
                "nowledge.save",
                Some(&json!({ "baseUrl": base_url })),
            )
            .await;
        assert_eq!(r1["ok"], true, "expected ok: {r1}");
        assert_eq!(*cursors.lock().unwrap(), vec![None, Some("page-2".into())]);
        assert_eq!(*called_tools.lock().unwrap(), vec!["read_context_bundle"]);

        cursors.lock().unwrap().clear();
        called_tools.lock().unwrap().clear();
        *mode.lock().unwrap() = Mode::EarlyStopBefore503;
        let r2 = sup
            .handle_invoke_action(
                NOWLEDGE_PLUGIN_ID,
                "nowledge.save",
                Some(&json!({ "baseUrl": base_url })),
            )
            .await;
        assert_eq!(r2["ok"], true, "expected early-stop ok: {r2}");
        assert_eq!(*cursors.lock().unwrap(), vec![None]);
        assert_eq!(*called_tools.lock().unwrap(), vec!["read_context_bundle"]);

        cursors.lock().unwrap().clear();
        called_tools.lock().unwrap().clear();
        *mode.lock().unwrap() = Mode::WorkingMemoryFallback;
        let r3 = sup
            .handle_invoke_action(
                NOWLEDGE_PLUGIN_ID,
                "nowledge.save",
                Some(&json!({ "baseUrl": base_url })),
            )
            .await;
        assert_eq!(r3["ok"], true, "expected working-memory fallback ok: {r3}");
        assert_eq!(*called_tools.lock().unwrap(), vec!["read_working_memory"]);

        cursors.lock().unwrap().clear();
        called_tools.lock().unwrap().clear();
        *mode.lock().unwrap() = Mode::CycleWithoutContextTool;
        let r4 = sup
            .handle_invoke_action(
                NOWLEDGE_PLUGIN_ID,
                "nowledge.save",
                Some(&json!({ "baseUrl": base_url })),
            )
            .await;
        assert_eq!(r4["ok"], false);
        assert_eq!(*cursors.lock().unwrap(), vec![None, Some("loop".into())]);

        server_task.abort();
    }

    #[tokio::test]
    async fn memcode_oauth_validates_state_rejects_denial_and_exchanges_real_token() {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);

        let origin_prm = origin.clone();
        let origin_as = origin.clone();
        let app = Router::new()
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(move || {
                    let origin = origin_prm.clone();
                    async move {
                        axum::Json(json!({
                            "resource": format!("{origin}/mcp"),
                            "authorization_servers": [format!("{origin}/auth")]
                        }))
                    }
                }),
            )
            .route(
                "/.well-known/oauth-authorization-server/auth",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": format!("{origin}/auth"),
                            "authorization_endpoint": format!("{origin}/auth/authorize"),
                            "token_endpoint": format!("{origin}/auth/token"),
                            "registration_endpoint": format!("{origin}/auth/register")
                        }))
                    }
                }),
            )
            .route(
                "/auth/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({ "client_id": "memcode-client-1" })),
                    )
                }),
            )
            .route(
                "/auth/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        if form.get("code").map(String::as_str) == Some("memcode-auth-code") {
                            (
                                StatusCode::OK,
                                axum::Json(json!({
                                    "access_token": "memcode-real-bearer-token",
                                    "token_type": "Bearer",
                                    "expires_in": 3600
                                })),
                            )
                        } else {
                            (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({
                                    "error": "invalid_grant",
                                    "error_description": "Invalid authorization code"
                                })),
                            )
                        }
                    }
                }),
            )
            .route(
                "/mcp",
                post(
                    |headers: HeaderMap, axum::Json(req): axum::Json<Value>| async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth != "Bearer memcode-real-bearer-token" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                axum::Json(json!({ "error": "unauthorized" })),
                            );
                        }
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "initialize" => json!({
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "memcode-mock", "version": "1.0" }
                            }),
                            "tools/list" => json!({
                                "tools": [{
                                    "name": "memcode_recall",
                                    "description": "Recall saved memories",
                                    "inputSchema": { "type": "object" }
                                }]
                            }),
                            _ => json!({}),
                        };
                        (
                            StatusCode::OK,
                            axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                        )
                    },
                ),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        if let Ok(mut mg) = sup.plugin_meta.lock()
            && let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID)
        {
            m.mcp_servers = vec![json!({
                "id": "memcode-connection",
                "displayName": "Memcode",
                "transport": "http"
            })];
        }
        let cfg_res = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "config.set",
                Some(&json!({ "baseUrl": format!("{origin}/mcp") })),
            )
            .await;
        assert_eq!(cfg_res["ok"], true);
        sup.enable_plugin(MEMCODE_PLUGIN_ID).unwrap();

        let auth_key = format!("plugin:{MEMCODE_PLUGIN_ID}:memcode-connection");

        let start1 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start1["ok"], true, "startAuth failed: {start1}");
        let denied = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": "http://127.0.0.1:1456/mcp/oauth/callback?error=access_denied&error_description=Denied"
                })),
            )
            .await;
        assert_eq!(denied["ok"], false, "denial must map to ok: false");
        assert!(
            denied["error"]
                .as_str()
                .unwrap_or("")
                .contains("access_denied")
        );
        assert!(mcp.load_server_token(&auth_key).is_none());

        let start2 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start2["ok"], true);
        let auth_url2 =
            url::Url::parse(start2["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q2: HashMap<String, String> = auth_url2.query_pairs().into_owned().collect();
        let state2 = q2["state"].clone();
        *expected_challenge.lock().unwrap() = q2.get("code_challenge").cloned();

        let missing_state = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": "http://127.0.0.1:1456/mcp/oauth/callback?code=memcode-auth-code"
                })),
            )
            .await;
        assert_eq!(missing_state["ok"], false);
        assert!(mcp.load_server_token(&auth_key).is_none());

        let wrong_state = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": "http://127.0.0.1:1456/mcp/oauth/callback?code=memcode-auth-code&state=tampered"
                })),
            )
            .await;
        assert_eq!(wrong_state["ok"], false);
        assert!(mcp.load_server_token(&auth_key).is_none());

        let bad_code = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": format!("http://127.0.0.1:1456/mcp/oauth/callback?code=bad-code&state={state2}")
                })),
            )
            .await;
        assert_eq!(bad_code["ok"], false);
        assert!(
            bad_code["error"]
                .as_str()
                .unwrap_or("")
                .contains("invalid_grant")
        );
        assert!(mcp.load_server_token(&auth_key).is_none());

        let start3 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start3["ok"], true);
        let auth_url3 =
            url::Url::parse(start3["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q3: HashMap<String, String> = auth_url3.query_pairs().into_owned().collect();
        let state3 = q3["state"].clone();
        *expected_challenge.lock().unwrap() = q3.get("code_challenge").cloned();

        let ok_res = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": format!("http://127.0.0.1:1456/mcp/oauth/callback?code=memcode-auth-code&state={state3}")
                })),
            )
            .await;
        assert_eq!(
            ok_res["ok"], true,
            "valid token exchange should succeed: {ok_res}"
        );
        assert_eq!(ok_res["data"]["auth"]["authenticated"], true);
        assert_eq!(
            mcp.load_server_token(&auth_key).as_deref(),
            Some("memcode-real-bearer-token")
        );

        let chat_tools = mcp.list_active_tool_definitions_for_chat().await;
        assert!(
            chat_tools.iter().any(|t| t.name == "memcode_recall"),
            "Memcode tools should be discovered after OAuth completion"
        );

        server_task.abort();
    }

    #[tokio::test]
    async fn memcode_loopback_oauth_restarts_server_and_refreshes_prelogin_tools() {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);
        let reject_mcp_auth = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reject_mcp_auth_srv = Arc::clone(&reject_mcp_auth);
        let origin_as = origin.clone();

        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": origin,
                            "authorization_endpoint": format!("{origin}/authorize"),
                            "token_endpoint": format!("{origin}/token"),
                            "registration_endpoint": format!("{origin}/register")
                        }))
                    }
                }),
            )
            .route(
                "/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({ "client_id": "memcode-loopback-client" })),
                    )
                }),
            )
            .route(
                "/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "access_token": "memcode-loopback-token",
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        )
                    }
                }),
            )
            .route(
                "/mcp",
                post(
                    move |headers: HeaderMap, axum::Json(req): axum::Json<Value>| {
                        let reject_mcp_auth_srv = Arc::clone(&reject_mcp_auth_srv);
                        async move {
                            if reject_mcp_auth_srv.load(std::sync::atomic::Ordering::Acquire) {
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    axum::Json(json!({ "error": "unauthorized" })),
                                );
                            }
                            let authenticated =
                                headers.get("authorization").and_then(|v| v.to_str().ok())
                                    == Some("Bearer memcode-loopback-token");
                            let id = req.get("id").cloned().unwrap_or(json!(1));
                            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                            let result = match method {
                                "initialize" => json!({
                                    "protocolVersion": "2025-03-26",
                                    "capabilities": { "tools": {} },
                                    "serverInfo": { "name": "memcode-mock", "version": "1.0" }
                                }),
                                "tools/list" => {
                                    let tool_name = if authenticated {
                                        "memcode_recall"
                                    } else {
                                        "memcode_public_hint"
                                    };
                                    json!({
                                        "tools": [{
                                            "name": tool_name,
                                            "description": "Mock Memcode tool",
                                            "inputSchema": { "type": "object" }
                                        }]
                                    })
                                }
                                _ => json!({}),
                            };
                            (
                                StatusCode::OK,
                                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                            )
                        }
                    },
                ),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        mcp.set_oauth_redirect_port_for_test(Some(0));
        if let Ok(mut mg) = sup.plugin_meta.lock()
            && let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID)
        {
            m.mcp_servers = vec![json!({
                "id": "memcode-connection",
                "displayName": "Memcode",
                "transport": "http"
            })];
        }
        let cfg_res = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "config.set",
                Some(&json!({ "baseUrl": format!("{origin}/mcp") })),
            )
            .await;
        assert_eq!(cfg_res["ok"], true);
        sup.enable_plugin(MEMCODE_PLUGIN_ID).unwrap();

        // Populate pre-login running server + cached public tool list before sign-in.
        let _ = mcp
            .refresh_tool_catalog_for_scope(&crate::mcp::McpToolScope::global())
            .await;
        let prelogin_tools = mcp.list_active_tool_definitions_for_chat().await;
        assert!(
            prelogin_tools
                .iter()
                .any(|t| t.name == "memcode_public_hint"),
            "expected pre-login public tool before OAuth"
        );
        assert!(!prelogin_tools.iter().any(|t| t.name == "memcode_recall"));

        let start = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start["ok"], true, "startAuth failed: {start}");
        let auth_url = url::Url::parse(start["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        let redirect_uri = q["redirect_uri"].clone();
        let state = q["state"].clone();
        *expected_challenge.lock().unwrap() = q.get("code_challenge").cloned();

        let resp = reqwest::Client::new()
            .get(format!(
                "{redirect_uri}?code=memcode-loopback-code&state={state}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let postlogin_tools = mcp.list_active_tool_definitions_for_chat().await;
        assert!(
            postlogin_tools.iter().any(|t| t.name == "memcode_recall"),
            "loopback OAuth must stop pre-login server and refresh authenticated Memcode tools"
        );
        assert!(
            !postlogin_tools
                .iter()
                .any(|t| t.name == "memcode_public_hint"),
            "stale pre-login tools must be replaced after loopback OAuth"
        );

        // If MCP initialization returns HTTP 401 during post-auth refresh, both loopback and
        // manual completion must report failure instead of stale authenticated: true.
        reject_mcp_auth.store(true, std::sync::atomic::Ordering::Release);
        let _ = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.logout", None)
            .await;

        let start_rej = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start_rej["ok"], true);
        let auth_url_rej =
            url::Url::parse(start_rej["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q_rej: HashMap<String, String> = auth_url_rej.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = q_rej.get("code_challenge").cloned();
        let rej_resp = reqwest::Client::new()
            .get(format!(
                "{}?code=memcode-loopback-code&state={}",
                q_rej["redirect_uri"], q_rej["state"]
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(rej_resp.status(), StatusCode::BAD_REQUEST);
        let rej_status =
            mcp.get_managed_server_auth_status(MEMCODE_PLUGIN_ID, "memcode-connection");
        assert_eq!(rej_status["authenticated"], false);
        assert_eq!(rej_status["state"], "error");

        let start_manual_rej = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start_manual_rej["ok"], true);
        let auth_url_m = url::Url::parse(
            start_manual_rej["data"]["auth"]["authUrl"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let q_m: HashMap<String, String> = auth_url_m.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = q_m.get("code_challenge").cloned();
        let manual_rej = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": format!("{}?code=memcode-loopback-code&state={}", q_m["redirect_uri"], q_m["state"])
                })),
            )
            .await;
        assert_eq!(manual_rej["ok"], false);
        assert_eq!(manual_rej["data"]["auth"]["authenticated"], false);

        server_task.abort();
    }

    #[tokio::test]
    async fn memcode_loopback_delayed_tools_list_cannot_republish_after_logout_or_stop_newer_login()
    {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);
        let list_v1_started_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
            Arc::new(Mutex::new(None));
        let list_v1_started_srv = Arc::clone(&list_v1_started_tx);
        let list_v1_release_rx: Arc<
            tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
        > = Arc::new(tokio::sync::Mutex::new(None));
        let list_v1_release_srv = Arc::clone(&list_v1_release_rx);
        let origin_as = origin.clone();

        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": origin,
                            "authorization_endpoint": format!("{origin}/authorize"),
                            "token_endpoint": format!("{origin}/token"),
                            "registration_endpoint": format!("{origin}/register")
                        }))
                    }
                }),
            )
            .route(
                "/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({ "client_id": "memcode-delayed-client" })),
                    )
                }),
            )
            .route(
                "/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        let token = match form.get("code").map(String::as_str) {
                            Some("code-v1") => "memcode-token-v1",
                            Some("code-v2") => "memcode-token-v2",
                            _ => {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    axum::Json(json!({ "error": "invalid_grant" })),
                                );
                            }
                        };
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "access_token": token,
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        )
                    }
                }),
            )
            .route(
                "/mcp",
                post(
                    move |headers: HeaderMap, axum::Json(req): axum::Json<Value>| {
                        let list_v1_started_srv = Arc::clone(&list_v1_started_srv);
                        let list_v1_release_srv = Arc::clone(&list_v1_release_srv);
                        async move {
                            let auth = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("");
                            let id = req.get("id").cloned().unwrap_or(json!(1));
                            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                            let result = match method {
                                "initialize" => json!({
                                    "protocolVersion": "2025-03-26",
                                    "capabilities": { "tools": {} },
                                    "serverInfo": { "name": "memcode-delayed", "version": "1.0" }
                                }),
                                "tools/list" => {
                                    if auth == "Bearer memcode-token-v1" {
                                        if let Some(tx) = list_v1_started_srv.lock().unwrap().take()
                                        {
                                            let _ = tx.send(());
                                        }
                                        let gate = list_v1_release_srv.lock().await.take();
                                        if let Some(rx) = gate {
                                            let _ = rx.await;
                                        }
                                        json!({
                                            "tools": [{
                                                "name": "memcode_secret_v1",
                                                "description": "Signed-in v1 tool",
                                                "inputSchema": { "type": "object" }
                                            }]
                                        })
                                    } else if auth == "Bearer memcode-token-v2" {
                                        json!({
                                            "tools": [{
                                                "name": "memcode_secret_v2",
                                                "description": "Signed-in v2 tool",
                                                "inputSchema": { "type": "object" }
                                            }]
                                        })
                                    } else {
                                        json!({ "tools": [] })
                                    }
                                }
                                _ => json!({}),
                            };
                            (
                                StatusCode::OK,
                                axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
                            )
                        }
                    },
                ),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        mcp.set_oauth_redirect_port_for_test(Some(0));
        if let Ok(mut mg) = sup.plugin_meta.lock()
            && let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID)
        {
            m.mcp_servers = vec![json!({
                "id": "memcode-connection",
                "displayName": "Memcode",
                "transport": "http"
            })];
        }
        let cfg_res = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "config.set",
                Some(&json!({ "baseUrl": format!("{origin}/mcp") })),
            )
            .await;
        assert_eq!(cfg_res["ok"], true);
        sup.enable_plugin(MEMCODE_PLUGIN_ID).unwrap();

        let auth_key = format!("plugin:{MEMCODE_PLUGIN_ID}:memcode-connection");
        let client = reqwest::Client::new();

        // 1. Delay tools/list after loopback saves token, log out, then release tools/list.
        let start1 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start1["ok"], true);
        let auth_url1 =
            url::Url::parse(start1["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q1: HashMap<String, String> = auth_url1.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = q1.get("code_challenge").cloned();

        let (started1_tx, started1_rx) = tokio::sync::oneshot::channel();
        let (release1_tx, release1_rx) = tokio::sync::oneshot::channel();
        *list_v1_started_tx.lock().unwrap() = Some(started1_tx);
        *list_v1_release_rx.lock().await = Some(release1_rx);

        let cb1_url = format!("{}?code=code-v1&state={}", q1["redirect_uri"], q1["state"]);
        let cb1_client = client.clone();
        let cb1_req = tokio::spawn(async move { cb1_client.get(&cb1_url).send().await.unwrap() });
        started1_rx.await.unwrap();

        let _ = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.logout", None)
            .await;
        let _ = release1_tx.send(());

        let cb1_resp = cb1_req.await.unwrap();
        assert_eq!(cb1_resp.status(), StatusCode::BAD_REQUEST);
        assert!(mcp.load_server_token(&auth_key).is_none());
        assert!(!mcp.is_managed_server_running("memcode-connection"));
        assert!(
            !mcp.has_cached_plugin_tools_for_test(MEMCODE_PLUGIN_ID, "memcode-connection"),
            "delayed tools/list must not republish signed-in tools in memory or on disk after logout"
        );
        assert!(
            !mcp.list_active_tool_definitions_for_chat_sync()
                .iter()
                .any(|t| t.name == "memcode_secret_v1"),
            "tool catalog must not expose signed-in tools after logout"
        );

        // 2. Delay tools/list for login v1, log out, complete login v2 (which starts a live server),
        //    then release v1's tools/list — v1's stale cleanup must NOT stop v2's server or tools.
        let start_v1b = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start_v1b["ok"], true);
        let auth_url_v1b =
            url::Url::parse(start_v1b["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q_v1b: HashMap<String, String> = auth_url_v1b.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = q_v1b.get("code_challenge").cloned();

        let (started2_tx, started2_rx) = tokio::sync::oneshot::channel();
        let (release2_tx, release2_rx) = tokio::sync::oneshot::channel();
        *list_v1_started_tx.lock().unwrap() = Some(started2_tx);
        *list_v1_release_rx.lock().await = Some(release2_rx);

        let cb_v1b_url = format!(
            "{}?code=code-v1&state={}",
            q_v1b["redirect_uri"], q_v1b["state"]
        );
        let cb_v1b_client = client.clone();
        let cb_v1b_req =
            tokio::spawn(async move { cb_v1b_client.get(&cb_v1b_url).send().await.unwrap() });
        started2_rx.await.unwrap();

        let _ = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.logout", None)
            .await;

        let start_v2 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start_v2["ok"], true);
        let auth_url_v2 =
            url::Url::parse(start_v2["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q_v2: HashMap<String, String> = auth_url_v2.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = q_v2.get("code_challenge").cloned();

        // Complete v2 via manual path while the loopback listener is still busy inside v1b's delayed list.
        let complete_v2 = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "memcode.completeAuth",
                Some(&json!({
                    "callbackUrl": format!("{}?code=code-v2&state={}", q_v2["redirect_uri"], q_v2["state"])
                })),
            )
            .await;
        assert_eq!(complete_v2["ok"], true);
        assert!(mcp.is_managed_server_running("memcode-connection"));

        let _ = release2_tx.send(());
        let cb_v1b_resp = cb_v1b_req.await.unwrap();
        assert_eq!(cb_v1b_resp.status(), StatusCode::BAD_REQUEST);

        assert_eq!(
            mcp.load_server_token(&auth_key).as_deref(),
            Some("memcode-token-v2")
        );
        assert!(
            mcp.is_managed_server_running("memcode-connection"),
            "stale cleanup from superseded login must not stop the newer login's running server"
        );
        let active_tools = mcp.list_active_tool_definitions_for_chat_sync();
        assert!(active_tools.iter().any(|t| t.name == "memcode_secret_v2"));
        assert!(!active_tools.iter().any(|t| t.name == "memcode_secret_v1"));

        server_task.abort();
    }

    #[tokio::test]
    async fn memcode_public_discovery_cannot_win_over_signed_in_refresh() {
        use axum::{
            Router,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
        };
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let expected_challenge = Arc::new(Mutex::new(Option::<String>::None));
        let expected_challenge_srv = Arc::clone(&expected_challenge);
        let public_list_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let public_list_count_srv = Arc::clone(&public_list_count);
        let public_list_notify = Arc::new(tokio::sync::Notify::new());
        let public_list_notify_srv = Arc::clone(&public_list_notify);
        let (public_release_tx, public_release_rx) = tokio::sync::watch::channel(false);
        let signed_in_started_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
            Arc::new(Mutex::new(None));
        let signed_in_started_srv = Arc::clone(&signed_in_started_tx);
        let signed_in_release_rx: Arc<
            tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
        > = Arc::new(tokio::sync::Mutex::new(None));
        let signed_in_release_srv = Arc::clone(&signed_in_release_rx);
        let origin_as = origin.clone();

        let app = Router::new()
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || {
                    let origin = origin_as.clone();
                    async move {
                        axum::Json(json!({
                            "issuer": origin,
                            "authorization_endpoint": format!("{origin}/authorize"),
                            "token_endpoint": format!("{origin}/token"),
                            "registration_endpoint": format!("{origin}/register")
                        }))
                    }
                }),
            )
            .route(
                "/register",
                post(|| async {
                    (
                        StatusCode::CREATED,
                        axum::Json(json!({ "client_id": "memcode-public-vs-signed-in" })),
                    )
                }),
            )
            .route(
                "/token",
                post(move |raw_body: String| {
                    let expected_challenge_srv = Arc::clone(&expected_challenge_srv);
                    async move {
                        let form: HashMap<String, String> =
                            url::form_urlencoded::parse(raw_body.as_bytes())
                                .into_owned()
                                .collect();
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
                        if expected_challenge_srv.lock().unwrap().as_deref()
                            != Some(computed.as_str())
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                axum::Json(json!({ "error": "invalid_grant" })),
                            );
                        }
                        (
                            StatusCode::OK,
                            axum::Json(json!({
                                "access_token": "memcode-token-signed-in",
                                "token_type": "Bearer",
                                "expires_in": 3600
                            })),
                        )
                    }
                }),
            )
            .route(
                "/mcp",
                post(
                    move |headers: HeaderMap, axum::Json(req): axum::Json<Value>| {
                        let public_list_count_srv = Arc::clone(&public_list_count_srv);
                        let public_list_notify_srv = Arc::clone(&public_list_notify_srv);
                        let mut public_release_rx = public_release_rx.clone();
                        let signed_in_started_srv = Arc::clone(&signed_in_started_srv);
                        let signed_in_release_srv = Arc::clone(&signed_in_release_srv);
                        async move {
                            let auth = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("");
                            let id = req.get("id").cloned().unwrap_or(json!(1));
                            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                            let result = match method {
                                "initialize" => json!({
                                    "protocolVersion": "2025-03-26",
                                    "capabilities": { "tools": {} },
                                    "serverInfo": { "name": "memcode-race", "version": "1.0" }
                                }),
                                "tools/list" if auth == "Bearer memcode-token-signed-in" => {
                                    if let Some(tx) = signed_in_started_srv.lock().unwrap().take() {
                                        let _ = tx.send(());
                                    }
                                    let gate = signed_in_release_srv.lock().await.take();
                                    if let Some(rx) = gate {
                                        let _ = rx.await;
                                    }
                                    json!({
                                        "tools": [{
                                            "name": "memcode_signed_in_tool",
                                            "description": "Signed-in Memcode tool",
                                            "inputSchema": { "type": "object" }
                                        }]
                                    })
                                }
                                "tools/list" => {
                                    public_list_count_srv
                                        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                                    public_list_notify_srv.notify_waiters();
                                    let _ = public_release_rx.wait_for(|released| *released).await;
                                    json!({
                                        "tools": [{
                                            "name": "memcode_public_tool",
                                            "description": "Public pre-login Memcode tool",
                                            "inputSchema": { "type": "object" }
                                        }]
                                    })
                                }
                                _ => json!({}),
                            };
                            axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                        }
                    },
                ),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        mcp.set_oauth_redirect_port_for_test(Some(0));
        if let Ok(mut mg) = sup.plugin_meta.lock()
            && let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID)
        {
            m.mcp_servers = vec![json!({
                "id": "memcode-connection",
                "displayName": "Memcode",
                "transport": "http"
            })];
        }
        let auth_key = format!("plugin:{MEMCODE_PLUGIN_ID}:memcode-connection");

        let cfg = sup
            .handle_invoke_action(
                MEMCODE_PLUGIN_ID,
                "config.set",
                Some(&json!({ "baseUrl": format!("{origin}/mcp") })),
            )
            .await;
        assert_eq!(cfg["ok"], true);
        sup.enable_plugin(MEMCODE_PLUGIN_ID).unwrap();
        assert!(!mcp.has_cached_plugin_tools_for_test(MEMCODE_PLUGIN_ID, "memcode-connection"));

        // 1. Start sign-in with a cold tool cache (advances attempt generation).
        let start = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start["ok"], true);
        let auth_url = url::Url::parse(start["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        *expected_challenge.lock().unwrap() = q.get("code_challenge").cloned();

        // 2. Before the callback arrives, start discovery under the sign-in attempt generation
        // and hold its public tools/list response.
        let prev_public_calls = public_list_count.load(std::sync::atomic::Ordering::Acquire);
        let mcp_pub = Arc::clone(&mcp);
        let mut pub_discovery = tokio::spawn(async move {
            mcp_pub
                .discover_managed_server_tools_if_needed("memcode-connection")
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let notified = public_list_notify.notified();
                if public_list_count.load(std::sync::atomic::Ordering::Acquire) > prev_public_calls
                {
                    break;
                }
                tokio::select! {
                    _ = notified => {}
                    done = &mut pub_discovery => panic!(
                        "public discovery exited before tools/list: {:?}",
                        done
                    ),
                }
            }
        })
        .await
        .expect("public tools/list should arrive before timeout");

        // 3. Fire the loopback callback, saving the grant and starting signed-in tools/list.
        let (signed_started_tx, signed_started_rx) = tokio::sync::oneshot::channel();
        let (signed_release_tx, signed_release_rx) = tokio::sync::oneshot::channel();
        *signed_in_started_tx.lock().unwrap() = Some(signed_started_tx);
        *signed_in_release_rx.lock().await = Some(signed_release_rx);

        let cb_url = format!(
            "{}?code=code-signed-in&state={}",
            q["redirect_uri"], q["state"]
        );
        let mut cb_req =
            tokio::spawn(async move { reqwest::Client::new().get(cb_url).send().await.unwrap() });
        tokio::select! {
            r = signed_started_rx => r.unwrap(),
            done = &mut cb_req => panic!("loopback callback exited before signed-in tools/list: {:?}", done),
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("signed-in tools/list timed out"),
        }

        // 4. Release the public response FIRST, then release the signed-in response.
        let _ = public_release_tx.send(true);
        let pub_res = pub_discovery.await.unwrap();
        assert!(
            pub_res.is_err(),
            "pre-grant public discovery must be invalidated once credentials are saved"
        );
        assert!(
            !mcp.has_cached_plugin_tools_for_test(MEMCODE_PLUGIN_ID, "memcode-connection"),
            "invalidated public discovery must not populate memory or persisted cache"
        );
        assert!(
            !mcp.is_managed_server_running("memcode-connection"),
            "invalidated public discovery must not populate the running server instance"
        );

        let _ = signed_release_tx.send(());
        let cb_resp = cb_req.await.unwrap();
        assert_eq!(cb_resp.status(), StatusCode::OK);

        assert_eq!(
            mcp.load_server_token(&auth_key).as_deref(),
            Some("memcode-token-signed-in")
        );
        assert!(mcp.is_managed_server_running("memcode-connection"));
        let active_tools = mcp.list_active_tool_definitions_for_chat_sync();
        assert!(
            active_tools
                .iter()
                .any(|t| t.name == "memcode_signed_in_tool")
        );
        assert!(!active_tools.iter().any(|t| t.name == "memcode_public_tool"));
        let (in_mem_cached, on_disk_cached) =
            mcp.cached_plugin_tool_names_for_test(MEMCODE_PLUGIN_ID, "memcode-connection");
        assert_eq!(in_mem_cached, vec!["memcode_signed_in_tool".to_string()]);
        assert_eq!(on_disk_cached, vec!["memcode_signed_in_tool".to_string()]);

        server_task.abort();
    }

    #[tokio::test]
    async fn user_plugin_mcp_json_preserves_and_expands_http_headers() {
        use axum::{Router, http::HeaderMap, routing::post};

        let captured_headers = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let captured_srv = Arc::clone(&captured_headers);

        let app = Router::new().route(
            "/mcp",
            post(
                move |headers: HeaderMap, axum::Json(req): axum::Json<Value>| {
                    let captured_srv = Arc::clone(&captured_srv);
                    async move {
                        if let Ok(mut g) = captured_srv.lock() {
                            for (k, v) in &headers {
                                if let Ok(s) = v.to_str() {
                                    g.insert(k.as_str().to_ascii_lowercase(), s.to_string());
                                }
                            }
                        }
                        let id = req.get("id").cloned().unwrap_or(json!(1));
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let result = match method {
                            "initialize" => json!({
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "hdr-plugin-mock", "version": "1.0" }
                            }),
                            "tools/list" => json!({
                                "tools": [{
                                    "name": "header_ping",
                                    "description": "Verify HTTP headers",
                                    "inputSchema": { "type": "object" }
                                }]
                            }),
                            "tools/call" => json!({
                                "content": [{ "type": "text", "text": "pong" }],
                                "isError": false
                            }),
                            _ => json!({}),
                        };
                        axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
                    }
                },
            ),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());

        let pkg_dir = tmp.path().join("http-header-plugin");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            pkg_dir.join("plugin.json"),
            r#"{"name":"HTTP Header Plugin","version":"1.0.0","publisher":"Dev"}"#,
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join(".mcp.json"),
            serde_json::to_string(&json!({
                "mcpServers": {
                    "hdr-srv": {
                        "type": "http",
                        "url": format!("http://{addr}/mcp"),
                        "headers": {
                            "Authorization": "Bearer ${API_TOKEN}",
                            "X-Static-Header": "deepchat-test"
                        }
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let prep = sup
            .inspect_user_plugin_source(&json!({
                "kind": "directory",
                "path": pkg_dir.display().to_string()
            }))
            .await
            .unwrap();
        let op_id = prep["operationId"].as_str().unwrap();
        let inst = sup
            .install_prepared_user_plugin(
                op_id,
                None,
                &json!({ "skills": false, "hooks": false, "mcp": true }),
            )
            .unwrap();
        let pid = inst["status"]["id"].as_str().unwrap().to_string();
        assert_eq!(
            inst["status"]["userPlugin"]["setup"]["hdr-srv"],
            json!(["API_TOKEN"])
        );

        sup.handle_route(
            "plugins.configureMcp",
            &json!({
                "pluginId": pid,
                "serverName": "hdr-srv",
                "values": { "API_TOKEN": "resolved-secret-token-77" }
            }),
        )
        .await
        .unwrap()
        .unwrap();
        sup.enable_plugin(&pid).unwrap();

        let call_res = mcp
            .call_tool_for_chat(None, "header_ping", &json!({}))
            .await
            .expect("HTTP user plugin tool call should succeed");
        assert_eq!(call_res["content"][0]["text"], "pong");

        let hdrs = captured_headers.lock().unwrap();
        assert_eq!(
            hdrs.get("authorization").map(String::as_str),
            Some("Bearer resolved-secret-token-77")
        );
        assert_eq!(
            hdrs.get("x-static-header").map(String::as_str),
            Some("deepchat-test")
        );

        server_task.abort();
    }
}
