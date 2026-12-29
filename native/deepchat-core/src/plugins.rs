use crate::mcp::{ManagedPluginMcpServer, McpService};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use deepchat_storage::StorageRuntime;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const MAX_CRASHES_BEFORE_QUARANTINE: u32 = 3;
const FREEFALL_PLUGIN_ID: &str = "com.deepchat.plugins.freefall";
const CUA_PLUGIN_ID: &str = "com.deepchat.plugins.cua";
const FEISHU_PLUGIN_ID: &str = "com.deepchat.plugins.feishu";
const NOWLEDGE_PLUGIN_ID: &str = "com.deepchat.plugins.nowledge-mem";
const MEMCODE_PLUGIN_ID: &str = "com.deepchat.plugins.memcode";
const DEFAULT_MEMCODE_MCP_URL: &str = "https://mcp.memcode.in/mcp";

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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PluginExtendedMeta {
    publisher: String,
    trusted: bool,
    trust_state: String,
    capabilities: Vec<String>,
    activation_error: Option<String>,
    runtime_manifest: Option<Value>,
    mcp_servers: Vec<Value>,
    #[serde(default)]
    tool_policies: HashMap<String, HashMap<String, String>>,
    settings_contribution: Option<Value>,
    user_plugin: Option<Value>,
}

#[derive(Debug, Clone)]
struct PreparedStagingEntry {
    staging_dir: PathBuf,
    digest: String,
    source: Value,
    package: Value,
}

/// Single Lifecycle Supervisor for all official (`freefall`, `cua`, `feishu`, `nowledge-mem`,
/// `memcode`) and user plugins.
pub struct PluginSupervisor {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    mcp: OnceLock<Arc<McpService>>,
    on_plugins_changed: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    plugins: Mutex<HashMap<String, PluginRecord>>,
    plugin_meta: Mutex<HashMap<String, PluginExtendedMeta>>,
    crash_counts: Mutex<HashMap<String, u32>>,
    prepared_installs: Mutex<HashMap<String, PreparedStagingEntry>>,
}

impl PluginSupervisor {
    pub fn new(storage: Arc<StorageRuntime>, main_db_handle: String) -> Self {
        let mut map = HashMap::new();
        let mut meta_map = HashMap::new();
        let current_os = normalize_os();

        let enabled_ids: HashSet<String> = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.enabledIds")
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .unwrap_or_default()
                .into_iter()
                .collect())
        })
        .unwrap_or_default();

        // Fallback official metadata matching exact `plugins/*/plugin.json` manifests
        let official_defs: &[(&str, &str, &str, &[&str], &[&str])] = &[
            (
                FREEFALL_PLUGIN_ID,
                "Freefall",
                "1.0.0",
                &["darwin"],
                &[
                    "runtime.manage",
                    "mcp.register",
                    "skills.register",
                    "settings.contribute",
                    "shell.openExternal",
                    "process.execDeclared",
                ],
            ),
            (
                CUA_PLUGIN_ID,
                "CUA Computer Use Runtime",
                "1.0.4-beta.3",
                &["win32", "linux"],
                &[
                    "runtime.manage",
                    "mcp.register",
                    "skills.register",
                    "settings.contribute",
                    "shell.openExternal",
                    "shell.openPath",
                    "process.execDeclared",
                ],
            ),
            (
                "com.deepchat.plugins.feishu",
                "Feishu/Lark Integration",
                "0.1.0",
                &["darwin", "win32", "linux"],
                &[
                    "runtime.manage",
                    "mcp.register",
                    "skills.register",
                    "settings.contribute",
                ],
            ),
            (
                NOWLEDGE_PLUGIN_ID,
                "Nowledge Mem",
                "0.1.0",
                &["darwin", "win32", "linux"],
                &["mcp.register", "skills.register"],
            ),
            (
                "com.deepchat.plugins.memcode",
                "Memcode",
                "0.1.0",
                &["darwin", "win32", "linux"],
                &["mcp.register", "skills.register"],
            ),
        ];

        for (id, name, version, plats, caps) in official_defs {
            let plat_strings: Vec<String> = plats.iter().map(|s| (*s).to_string()).collect();
            let supported = plat_strings.iter().any(|p| p == current_os);
            map.insert(
                (*id).to_string(),
                PluginRecord {
                    id: (*id).into(),
                    name: (*name).into(),
                    version: (*version).into(),
                    official: true,
                    enabled: supported && enabled_ids.contains(*id),
                    quarantined: false,
                    quarantine_reason: None,
                    supported_platforms: plat_strings,
                    root_dir: None,
                    integrity_digests: HashMap::new(),
                },
            );
            meta_map.insert(
                (*id).to_string(),
                PluginExtendedMeta {
                    publisher: "DeepChat".into(),
                    trusted: true,
                    trust_state: "trusted".into(),
                    capabilities: caps.iter().map(|s| (*s).to_string()).collect(),
                    activation_error: None,
                    runtime_manifest: None,
                    mcp_servers: Vec::new(),
                    tool_policies: HashMap::new(),
                    settings_contribution: None,
                    user_plugin: None,
                },
            );
        }

        // Load persisted user plugins and their extended metadata
        if let Ok(Some(saved)) = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.userPlugins"))
        }) {
            if let Ok(user_list) = serde_json::from_value::<Vec<PluginRecord>>(saved) {
                for rec in user_list {
                    map.insert(rec.id.clone(), rec);
                }
            }
        }
        if let Ok(Some(saved_meta)) = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_app_setting(conn, "plugins.extendedMeta"))
        }) {
            if let Ok(loaded_meta) =
                serde_json::from_value::<HashMap<String, PluginExtendedMeta>>(saved_meta)
            {
                for (k, v) in loaded_meta {
                    meta_map.insert(k, v);
                }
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
        let _ = self.mcp.set(mcp);
        self.sync_enabled_plugins_to_mcp();
    }

    pub fn set_on_plugins_changed(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.on_plugins_changed.set(cb);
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
    pub(crate) fn hook_sources(&self) -> Vec<(String, PathBuf, Vec<Value>)> {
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
                (verified == hooks).then_some((record.id, root, verified))
            })
            .collect()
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

    fn load_feishu_config_raw(&self) -> (String, String, String, String) {
        let saved = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, &format!("plugin.config.{FEISHU_PLUGIN_ID}")))
        })
        .ok()
        .flatten();
        let brand = saved
            .as_ref()
            .and_then(|v| v.get("brand").and_then(Value::as_str))
            .filter(|s| matches!(*s, "feishu" | "lark"))
            .unwrap_or("feishu")
            .to_string();
        let app_id = saved
            .as_ref()
            .and_then(|v| v.get("appId").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let raw_secret = saved
            .as_ref()
            .and_then(|v| {
                v.get("encryptedAppSecret")
                    .or_else(|| v.get("appSecret"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("");
        let app_secret = decrypt_secret(self.master_key().as_ref(), raw_secret);
        let tool_preset = saved
            .as_ref()
            .and_then(|v| {
                v.get("toolPreset")
                    .or_else(|| v.get("preset"))
                    .and_then(Value::as_str)
            })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("preset.default")
            .to_string();
        (brand, app_id, app_secret, tool_preset)
    }

    fn sync_feishu_config_file(
        root_dir: Option<&str>,
        brand: &str,
        app_id: &str,
        app_secret: &str,
        tool_preset: &str,
    ) {
        let Some(root) = root_dir.filter(|s| !s.trim().is_empty()) else {
            return;
        };
        let path = Path::new(root).join("config.json");
        let payload = json!({
            "brand": brand,
            "appId": app_id,
            "appSecret": app_secret,
            "preset": tool_preset,
            "toolPreset": tool_preset,
        });
        if let Ok(text) = serde_json::to_string_pretty(&payload) {
            let _ = std::fs::write(path, text);
        }
    }

    fn load_memcode_base_url(&self) -> String {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(
                get_app_setting(conn, &format!("plugin.config.{MEMCODE_PLUGIN_ID}"))
                    .and_then(|v| v.get("baseUrl").and_then(Value::as_str).map(String::from))
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://")),
            )
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| DEFAULT_MEMCODE_MCP_URL.to_string())
    }

    fn load_user_plugin_mcp_vars(&self, plugin_id: &str, server_name: &str) -> HashMap<String, String> {
        let base_name = server_name
            .strip_prefix(&format!("{plugin_id}."))
            .unwrap_or(server_name);
        let keys = [
            format!("plugin.mcpVars.{plugin_id}.{base_name}"),
            format!("plugin.mcpVars.{plugin_id}.{plugin_id}.{base_name}"),
        ];
        let mut out = HashMap::new();
        for key in keys {
            if let Ok(Some(Value::Object(map))) = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                Ok(get_app_setting(conn, &key))
            }) {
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

    fn register_plugin_mcp_servers(&self, plugin_id: &str) {
        let Some(mcp) = self.mcp.get() else {
            return;
        };
        let Some(rec) = self.plugins.lock().ok().and_then(|g| g.get(plugin_id).cloned()) else {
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
            .and_then(|r| r.pointer("/adapterContract/mcpProtocolVersion").and_then(Value::as_str))
            .unwrap_or("2025-06-18");

        let tool_prefix = if plugin_id == FREEFALL_PLUGIN_ID {
            Some("deepchat_mcp_freefall_".to_string())
        } else if plugin_id == CUA_PLUGIN_ID {
            Some("deepchat_mcp_cua_".to_string())
        } else {
            None
        };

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
                    load_plugin_tool_catalog(Path::new(root), rel, target_plat, arch)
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
                if needs_discovery {
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        let mcp_bg = Arc::clone(mcp);
                        let sid_bg = server_id.to_string();
                        rt.spawn(async move {
                            let _ = mcp_bg.discover_managed_server_tools_if_needed(&sid_bg).await;
                        });
                    }
                }
                continue;
            }

            if transport != "stdio" {
                continue;
            }
            let raw_cmd = srv
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("");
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
                Self::sync_feishu_config_file(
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
            if needs_discovery {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let mcp_bg = Arc::clone(mcp);
                    let sid_bg = server_id.to_string();
                    rt.spawn(async move {
                        let _ = mcp_bg.discover_managed_server_tools_if_needed(&sid_bg).await;
                    });
                }
            }
        }
    }

    fn unregister_plugin_mcp_servers_now(&self, plugin_id: &str) -> Vec<String> {
        let Some(mcp) = self.mcp.get() else {
            return Vec::new();
        };
        mcp.unregister_plugin_mcp_servers_sync(plugin_id)
    }

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .map_err(|_| "Cannot initialize HTTP client".into())
        }
    }

    fn master_key(&self) -> Option<[u8; 32]> {
        self.ctx.get().and_then(|c| c.master_key)
    }

    fn resolve_bundled_plugins_dir(&self) -> Option<PathBuf> {
        if let Some(ctx) = self.ctx.get() {
            for cand in [
                ctx.app_path.join("core").join("plugins"),
                ctx.resources_path.join("core").join("plugins"),
                ctx.resources_path.join("..").join("plugins"),
                ctx.resources_path.join("plugins"),
                ctx.app_path.join("plugins"),
                ctx.app_path.join("..").join("plugins"),
                ctx.app_path.join("..").join("..").join("plugins"),
            ] {
                if cand.is_dir() {
                    return Some(cand);
                }
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            for cand in [
                cwd.join("plugins"),
                cwd.join("..").join("plugins"),
                cwd.join("..").join("..").join("plugins"),
            ] {
                if cand.is_dir() {
                    return Some(cand);
                }
            }
        }
        None
    }

    fn discover_bundled_plugins(&self) {
        let Some(plugins_dir) = self.resolve_bundled_plugins_dir() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(&plugins_dir) else {
            return;
        };
        let mut pguard = match self.plugins.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let mut mguard = match self.plugin_meta.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            let manifest_path = dir.join("plugin.json");
            if !dir.is_dir() || !manifest_path.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let Some(id) = manifest.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = manifest
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let version = manifest
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("0.1.0")
                .to_string();
            let publisher = manifest
                .get("publisher")
                .and_then(Value::as_str)
                .unwrap_or("DeepChat")
                .to_string();
            let platforms: Vec<String> = manifest
                .pointer("/engines/platforms")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_else(|| vec!["darwin".into(), "win32".into(), "linux".into()]);
            let capabilities: Vec<String> = manifest
                .get("capabilities")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            let runtime_manifest = manifest.get("runtime").cloned();
            let mcp_servers = manifest
                .get("mcpServers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut tool_policies: HashMap<String, HashMap<String, String>> = HashMap::new();
            if let Some(arr) = manifest.get("toolPolicies").and_then(Value::as_array) {
                for entry in arr {
                    if let (Some(sid), Some(tools_obj)) = (
                        entry.get("serverId").and_then(Value::as_str),
                        entry.get("tools").and_then(Value::as_object),
                    ) {
                        let mut per_tool = HashMap::new();
                        for (tname, dec) in tools_obj {
                            if let Some(d) = dec.as_str() {
                                per_tool.insert(tname.clone(), d.to_string());
                            }
                        }
                        tool_policies.insert(sid.to_string(), per_tool);
                    }
                }
            }
            let settings_contribution = manifest
                .get("settingsContributions")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .cloned()
                .map(|mut s| {
                    if let Some(m) = s.as_object_mut() {
                        m.insert("ownerPluginId".into(), json!(id));
                    }
                    s
                });

            if let Some(existing) = pguard.get_mut(id) {
                existing.name = name;
                existing.version = version;
                existing.supported_platforms = platforms;
                existing.root_dir = Some(dir.display().to_string());
            } else {
                pguard.insert(
                    id.to_string(),
                    PluginRecord {
                        id: id.to_string(),
                        name,
                        version,
                        official: true,
                        enabled: false,
                        quarantined: false,
                        quarantine_reason: None,
                        supported_platforms: platforms,
                        root_dir: Some(dir.display().to_string()),
                        integrity_digests: HashMap::new(),
                    },
                );
            }

            mguard.insert(
                id.to_string(),
                PluginExtendedMeta {
                    publisher,
                    trusted: true,
                    trust_state: "trusted".into(),
                    capabilities,
                    activation_error: None,
                    runtime_manifest,
                    mcp_servers,
                    tool_policies,
                    settings_contribution,
                    user_plugin: None,
                },
            );
        }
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
        if record.integrity_digests.is_empty() {
            return Ok(());
        }
        let Some(root_str) = &record.root_dir else {
            return Err("Plugin has integrity manifest but missing rootDir".into());
        };
        let root = Path::new(root_str);
        for (rel, expected_hex) in &record.integrity_digests {
            if rel.contains("..") || Path::new(rel).is_absolute() {
                return Err(format!("Unsafe manifest path: {rel}"));
            }
            let file_path = root.join(rel);
            let bytes = std::fs::read(&file_path)
                .map_err(|e| format!("Missing manifested plugin file `{rel}`: {e}"))?;
            let actual_hex: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if !actual_hex.eq_ignore_ascii_case(expected_hex) {
                return Err(format!(
                    "Integrity digest mismatch for `{rel}`: expected {expected_hex}, got {actual_hex}"
                ));
            }
        }
        Ok(())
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
            if let Ok(mut mg) = self.plugin_meta.lock() {
                if let Some(m) = mg.get_mut(plugin_id) {
                    m.activation_error = Some(err.clone());
                }
            }
            self.persist_state();
            return Err(err);
        }
        rec.enabled = true;
        drop(guard);
        if let Ok(mut mg) = self.plugin_meta.lock() {
            if let Some(m) = mg.get_mut(plugin_id) {
                m.activation_error = None;
            }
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
        if !removed_servers.is_empty() {
            if let Some(mcp) = self.mcp.get().cloned() {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        mcp.stop_managed_plugin_servers(removed_servers).await;
                    });
                }
            }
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
            if let Ok(mut g) = self.plugins.lock() {
                if let Some(rec) = g.get_mut(plugin_id) {
                    rec.enabled = false;
                    rec.quarantined = true;
                    rec.quarantine_reason =
                        Some(format!("Quarantined after {count} crashes: {detail}"));
                }
            }
            self.persist_state();
            let removed_servers = self.unregister_plugin_mcp_servers_now(plugin_id);
            if !removed_servers.is_empty() {
                if let Some(mcp) = self.mcp.get().cloned() {
                    if let Ok(rt) = tokio::runtime::Handle::try_current() {
                        rt.spawn(async move {
                            mcp.stop_managed_plugin_servers(removed_servers).await;
                        });
                    }
                }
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
        if let Ok(mut mg) = self.plugin_meta.lock() {
            mg.remove(plugin_id);
        }
        if let Some(dir) = removed_dir {
            let p = PathBuf::from(dir);
            if valid_plugin_id(plugin_id) && p == self.storage.user_data_dir.join("plugins").join(plugin_id) {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
        self.persist_state();
        Ok(json!({ "ok": true, "pluginId": plugin_id, "uninstalled": true }))
    }

    fn detect_helper_binary(&self, rec: &PluginRecord, meta: &PluginExtendedMeta) -> Option<PathBuf> {
        let detect_list = meta
            .runtime_manifest
            .as_ref()
            .and_then(|r| r.get("detect").and_then(Value::as_array))?;
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "x64",
            other => other,
        };
        let target_plat = normalize_os();
        for pat in detect_list.iter().filter_map(Value::as_str) {
            let expanded = pat
                .replace("${arch}", arch)
                .replace("${target.platform}", target_plat);
            if let Some(rel) = expanded.strip_prefix("plugin:") {
                if let Some(root) = &rec.root_dir {
                    let cand = Path::new(root).join(rel);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            } else if let Some(rel) = expanded.strip_prefix("app-helper:") {
                if let Some(ctx) = self.ctx.get() {
                    for base in [
                        ctx.app_path.join("..").join("Helpers"),
                        ctx.resources_path.join("..").join("Helpers"),
                        ctx.resources_path.join("..").join("..").join("..").join("Helpers"),
                        ctx.resources_path.clone(),
                        ctx.app_path.clone(),
                    ] {
                        let cand = base.join(rel);
                        if cand.is_file() {
                            return Some(cand);
                        }
                    }
                }
            }
        }
        None
    }

    fn build_runtime_status(&self, rec: &PluginRecord, meta: &PluginExtendedMeta) -> Option<Value> {
        let rm = meta.runtime_manifest.as_ref()?;
        let runtime_id = rm.get("id").and_then(Value::as_str).unwrap_or("runtime");
        let display_name = rm
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or(runtime_id);
        let helper = self.detect_helper_binary(rec, meta);
        let state = if rec.quarantined {
            "error"
        } else if helper.is_some() {
            if rec.enabled { "running" } else { "installed" }
        } else {
            "missing"
        };
        let mut obj = json!({
            "runtimeId": runtime_id,
            "displayName": display_name,
            "state": state,
            "checkedAt": now_ms(),
        });
        if let Some(h) = helper {
            obj["command"] = json!(h.display().to_string());
            obj["helperAppPath"] = json!(h.display().to_string());
        }
        if let Some(err) = rec.quarantine_reason.as_ref().or(meta.activation_error.as_ref()) {
            obj["lastError"] = json!(err);
        }
        Some(obj)
    }

    fn build_plugin_list_item(&self, plugin_id: &str) -> Option<Value> {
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
        if let Some(err) = rec.quarantine_reason.as_ref().or(meta.activation_error.as_ref()) {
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
            if let Some(setup_obj) = normalized_up.get_mut("setup").and_then(Value::as_object_mut) {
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
                let bytes =
                    std::fs::read(raw_path).map_err(|e| format!("Failed reading plugin zip: {e}"))?;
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
        // Re-verify SHA-256 tree digest before commit!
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

    fn load_nowledge_state(&self) -> Value {
        let saved = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "nowledgeMemPlugin"))
        })
        .ok()
        .flatten();
        let connection = saved.as_ref().and_then(|s| {
            let base_url = s.get("baseUrl").and_then(Value::as_str)?;
            if base_url.trim().is_empty() {
                return None;
            }
            let api_base = s
                .get("apiBaseUrl")
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())
                .unwrap_or(base_url);
            let mcp_url = s
                .get("mcpUrl")
                .and_then(Value::as_str)
                .filter(|u| !u.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("{}/mcp", base_url.trim_end_matches('/')));
            let timeout = s.get("timeout").and_then(Value::as_i64).unwrap_or(30000);
            let verified_at = s
                .get("verifiedAt")
                .and_then(Value::as_i64)
                .unwrap_or_else(now_ms);
            let has_key = s
                .get("encryptedApiKey")
                .and_then(Value::as_str)
                .is_some_and(|k| !k.is_empty());
            Some(json!({
                "baseUrl": base_url,
                "apiBaseUrl": api_base,
                "mcpUrl": mcp_url,
                "timeout": timeout,
                "verifiedAt": verified_at,
                "hasApiKey": has_key,
            }))
        });
        let activation_failed = self
            .plugin_meta
            .lock()
            .ok()
            .and_then(|g| g.get(NOWLEDGE_PLUGIN_ID).and_then(|m| m.activation_error.clone()))
            .is_some();
        json!({
            "activationFailed": activation_failed,
            "connection": connection,
            "legacy": [],
        })
    }

    fn load_nowledge_api_key(&self) -> Option<String> {
        let enc = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "nowledgeMemPlugin")
                .and_then(|v| v.get("encryptedApiKey").and_then(Value::as_str).map(String::from)))
        })
        .ok()
        .flatten()?;
        let plain = decrypt_secret(self.master_key().as_ref(), &enc);
        if plain.is_empty() { None } else { Some(plain) }
    }

    async fn handle_nowledge_action(&self, action_id: &str, payload: Option<&Value>) -> Value {
        match action_id {
            "nowledge.get" => {
                let state = self.load_nowledge_state();
                let status = self.build_plugin_list_item(NOWLEDGE_PLUGIN_ID);
                json!({ "ok": true, "data": state, "status": status })
            }
            "nowledge.save" => {
                let Some(p) = payload else {
                    return json!({ "ok": false, "error": "Missing Nowledge Mem connection payload" });
                };
                let base_url = p
                    .get("baseUrl")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
                    return json!({ "ok": false, "error": "Invalid Nowledge Mem baseUrl" });
                }
                let api_base = p
                    .get("apiBaseUrl")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(base_url)
                    .trim_end_matches('/')
                    .to_string();
                let explicit_mcp_url = p
                    .get("mcpUrl")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                let mcp_url = p
                    .get("mcpUrl")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("{api_base}/mcp"));
                let timeout_ms = p.get("timeout").and_then(Value::as_u64).unwrap_or(30000);
                let timeout_secs = (timeout_ms / 1000).clamp(5, 60);
                let api_key = p
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| self.load_nowledge_api_key());

                // Verify live `/api/health` connectivity (keeping `/api/health` intact)
                let health_url = if api_base.ends_with("/api") {
                    format!("{api_base}/health")
                } else {
                    format!("{api_base}/api/health")
                };
                let client = match self.http_client(timeout_secs) {
                    Ok(client) => client,
                    Err(error) => return json!({"ok":false,"error":error}),
                };
                let mut req = client.get(&health_url);
                if let Some(ref key) = api_key {
                    req = req.bearer_auth(key).header("X-NMEM-API-KEY", key);
                }
                match req.send().await {
                    Ok(resp) if resp.status().is_success() => {}
                    Ok(resp) => {
                        return json!({
                            "ok": false,
                            "error": format!("Nowledge Mem health check failed: HTTP {}", resp.status().as_u16()),
                        });
                    }
                    Err(e) => {
                        return json!({
                            "ok": false,
                            "error": format!("Nowledge Mem health check failed: {e}"),
                        });
                    }
                }

                // Probe the Streamable HTTP MCP endpoint with cursor-paginated `tools/list`
                // looking for `read_context_bundle` (early stop) or `read_working_memory`.
                if let Err(err) = self
                    .verify_nowledge_mcp_endpoint(
                        &mcp_url,
                        api_key.as_deref(),
                        timeout_secs,
                        !explicit_mcp_url,
                    )
                    .await
                {
                    return json!({
                        "ok": false,
                        "error": err,
                    });
                }

                let enc_key = api_key
                    .as_deref()
                    .map(|k| encrypt_secret(self.master_key().as_ref(), k))
                    .unwrap_or_default();
                let record = json!({
                    "baseUrl": base_url,
                    "apiBaseUrl": api_base,
                    "mcpUrl": mcp_url,
                    "timeout": timeout_ms,
                    "verifiedAt": now_ms(),
                    "encryptedApiKey": enc_key,
                });
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "nowledgeMemPlugin", &record, true)?;
                    set_app_setting(
                        conn,
                        "nowledgeMem",
                        &json!({
                            "baseUrl": api_base,
                            "timeout": timeout_ms,
                            "apiKey": enc_key,
                        }),
                        true,
                    )
                });
                if let Some(mcp) = self.mcp.get() {
                    mcp.stop_managed_plugin_servers(vec!["nowledge-mem-connection".into()])
                        .await;
                }
                self.register_plugin_mcp_servers(NOWLEDGE_PLUGIN_ID);
                let state = self.load_nowledge_state();
                let status = self.build_plugin_list_item(NOWLEDGE_PLUGIN_ID);
                json!({ "ok": true, "data": state, "status": status })
            }
            "nowledge.clear" => {
                let _ = self.disable_plugin(NOWLEDGE_PLUGIN_ID);
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "DELETE FROM app_settings WHERE key IN ('nowledgeMemPlugin', 'nowledgeMem')",
                        [],
                    );
                    Ok(())
                });
                let state = self.load_nowledge_state();
                let status = self.build_plugin_list_item(NOWLEDGE_PLUGIN_ID);
                json!({ "ok": true, "data": state, "status": status })
            }
            "nowledge.export" => {
                let Some(p) = payload else {
                    return json!({ "ok": false, "error": "Missing export payload" });
                };
                let session_id = p.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let api_base = p
                    .get("apiBaseUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("http://127.0.0.1:14242")
                    .trim_end_matches('/');
                if session_id.is_empty() {
                    return json!({ "ok": false, "error": "sessionId is required" });
                }
                let messages: Vec<Value> =
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let mut stmt = conn
                            .prepare("SELECT role, content, created_at FROM deepchat_messages WHERE session_id = ?1 ORDER BY order_seq ASC")
                            .map_err(|e| e.to_string())?;
                        let list = stmt
                            .query_map(params![session_id], |r| {
                                Ok(json!({
                                    "role": r.get::<_, String>(0)?,
                                    "content": r.get::<_, String>(1)?,
                                    "createdAt": r.get::<_, i64>(2)?,
                                }))
                            })
                            .map_err(|e| e.to_string())?
                            .flatten()
                            .collect();
                        Ok(list)
                    })
                    .unwrap_or_default();
                let export_url = format!("{api_base}/api/threads");
                let client = match self.http_client(30) {
                    Ok(client) => client,
                    Err(error) => return json!({"ok":false,"error":error}),
                };
                let mut req = client.post(&export_url).json(&json!({
                    "sessionId": session_id,
                    "source": "deepchat",
                    "messages": messages,
                }));
                if let Some(key) = self.load_nowledge_api_key() {
                    req = req.bearer_auth(key);
                }
                match req.send().await {
                    Ok(r) if r.status().is_success() => {
                        let body: Value = r.json().await.unwrap_or_else(|_| json!({ "exported": true }));
                        json!({ "ok": true, "data": body })
                    }
                    Ok(r) => json!({
                        "ok": false,
                        "error": format!("Nowledge export failed: HTTP {}", r.status().as_u16()),
                    }),
                    Err(e) => json!({ "ok": false, "error": format!("Nowledge export failed: {e}") }),
                }
            }
            _ => json!({ "ok": false, "error": format!("Unknown Nowledge Mem action: {action_id}") }),
        }
    }

    async fn verify_nowledge_mcp_endpoint(
        &self,
        mcp_url: &str,
        api_key: Option<&str>,
        timeout_secs: u64,
        allow_not_found: bool,
    ) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        let client = self.http_client(timeout_secs)?;

        let build_post = |session_id: Option<&str>, body: &Value| {
            let mut req = client
                .post(mcp_url)
                .header("Accept", "application/json, text/event-stream")
                .header("Content-Type", "application/json");
            if let Some(key) = api_key {
                req = req.bearer_auth(key).header("X-NMEM-API-KEY", key);
            }
            if let Some(sid) = session_id {
                req = req.header("Mcp-Session-Id", sid);
            }
            req.json(body)
        };

        let init_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
            }
        });
        let init_resp = tokio::time::timeout_at(deadline, build_post(None, &init_body).send())
            .await
            .map_err(|_| "Nowledge Mem MCP verification timed out".to_string())?
            .map_err(|e| format!("Nowledge Mem MCP verification failed: {e}"))?;

        let init_status = init_resp.status().as_u16();
        if allow_not_found && matches!(init_status, 404 | 405) {
            return Ok(());
        }
        if !init_resp.status().is_success() {
            return Err(format!(
                "Nowledge Mem MCP verification failed: HTTP {init_status}"
            ));
        }

        let session_id = init_resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let _ = parse_nowledge_mcp_rpc_response(init_resp, 1).await?;

        // Best-effort initialized notification
        let notif_body = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        let _ = tokio::time::timeout_at(
            deadline,
            build_post(session_id.as_deref(), &notif_body).send(),
        )
        .await;

        // Paginate `tools/list` under one deadline, stopping early on `read_context_bundle`
        let mut tool_names: HashSet<String> = HashSet::new();
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut cursor: Option<String> = None;
        let mut next_id: u64 = 2;

        for _ in 0..1000 {
            let rpc_id = next_id;
            next_id += 1;
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let list_body = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "tools/list",
                "params": params,
            });
            let list_resp = tokio::time::timeout_at(
                deadline,
                build_post(session_id.as_deref(), &list_body).send(),
            )
            .await
            .map_err(|_| "Nowledge Mem MCP tools/list timed out".to_string())?
            .map_err(|e| format!("Nowledge Mem MCP tools/list failed: {e}"))?;
            if !list_resp.status().is_success() {
                return Err(format!(
                    "Nowledge Mem MCP verification failed: tools/list HTTP {}",
                    list_resp.status().as_u16()
                ));
            }
            let page = parse_nowledge_mcp_rpc_response(list_resp, rpc_id).await?;
            if let Some(tools) = page.get("tools").and_then(Value::as_array) {
                for tool in tools {
                    if let Some(name) = tool.get("name").and_then(Value::as_str) {
                        tool_names.insert(name.to_string());
                    }
                }
            }
            if tool_names.contains("read_context_bundle") {
                break;
            }
            let next_cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            match next_cursor {
                Some(nc) if seen_cursors.insert(nc.clone()) => cursor = Some(nc),
                _ => break,
            }
        }

        let context_tool = ["read_context_bundle", "read_working_memory"]
            .into_iter()
            .find(|candidate| tool_names.contains(*candidate))
            .ok_or_else(|| {
                "Nowledge Mem MCP verification failed: missing context tool".to_string()
            })?;

        let call_id = next_id;
        let call_args = if context_tool == "read_context_bundle" {
            json!({ "source_app": "deepchat" })
        } else {
            json!({})
        };
        let call_body = json!({
            "jsonrpc": "2.0",
            "id": call_id,
            "method": "tools/call",
            "params": {
                "name": context_tool,
                "arguments": call_args,
            }
        });
        let call_resp = tokio::time::timeout_at(
            deadline,
            build_post(session_id.as_deref(), &call_body).send(),
        )
        .await
        .map_err(|_| "Nowledge Mem MCP context verification timed out".to_string())?
        .map_err(|e| format!("Nowledge Mem MCP context verification failed: {e}"))?;
        if !call_resp.status().is_success() {
            return Err(format!(
                "Nowledge Mem MCP verification failed: tools/call HTTP {}",
                call_resp.status().as_u16()
            ));
        }
        let call_res = parse_nowledge_mcp_rpc_response(call_resp, call_id).await?;
        if call_res
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err("Nowledge Mem MCP verification failed: context tool returned error".into());
        }
        Ok(())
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

        let rec_opt = self.plugins.lock().ok().and_then(|g| g.get(plugin_id).cloned());
        let Some(rec) = rec_opt else {
            return json!({ "ok": false, "error": format!("Plugin not found: {plugin_id}") });
        };
        let meta = self
            .plugin_meta
            .lock()
            .ok()
            .and_then(|g| g.get(plugin_id).cloned())
            .unwrap_or_default();

        match action_id {
            "settings.open" | "runtime.closePermissionGuide" | "runtime.focusMainWindow" => {
                json!({ "ok": true })
            }
            "runtime.getStatus" => {
                let data = self
                    .build_runtime_status(&rec, &meta)
                    .unwrap_or_else(|| json!({ "runtimeId": plugin_id, "displayName": rec.name, "state": "missing" }));
                json!({ "ok": true, "data": data })
            }
            "runtime.checkPermissions" => {
                let helper = self.detect_helper_binary(&rec, &meta);
                let macos_ver = detect_macos_version().await;
                let tier = resolve_macos_accessibility_tier(macos_ver.as_deref());
                let mut snap = json!({
                    "platform": normalize_os(),
                    "accessibilityTier": tier,
                    "hostAppName": "DeepChat",
                    "accessibility": "unknown",
                    "screenRecording": "unknown",
                    "inputMonitoring": "unknown",
                    "checkedAt": now_ms(),
                });
                if let Some(ver) = macos_ver {
                    snap["macosVersion"] = json!(ver);
                }
                if let Some(ref h) = helper {
                    snap["helperAppPath"] = json!(h.display().to_string());
                    let proto = meta
                        .runtime_manifest
                        .as_ref()
                        .and_then(|r| {
                            r.pointer("/adapterContract/mcpProtocolVersion")
                                .and_then(Value::as_str)
                        })
                        .unwrap_or("2025-06-18");
                    let server_id = meta
                        .mcp_servers
                        .first()
                        .and_then(|s| s.get("id").and_then(Value::as_str));

                    let call_res = if let (Some(mcp), Some(sid)) = (self.mcp.get(), server_id) {
                        if rec.enabled && mcp.is_managed_server_running(sid) {
                            mcp.call_managed_plugin_tool(
                                sid,
                                "check_permissions",
                                json!({ "prompt": false }),
                            )
                            .await
                        } else {
                            probe_stdio_mcp_tool(
                                h,
                                plugin_id,
                                proto,
                                "check_permissions",
                                json!({ "prompt": false }),
                            )
                            .await
                        }
                    } else {
                        probe_stdio_mcp_tool(
                            h,
                            plugin_id,
                            proto,
                            "check_permissions",
                            json!({ "prompt": false }),
                        )
                        .await
                    };

                    match call_res {
                        Ok(val) => {
                            let parsed = extract_permission_payload(&val);
                            if let Some(p) = parsed {
                                snap["accessibility"] = json!(bool_to_perm_state(p.get("accessibility")));
                                snap["screenRecording"] = json!(bool_to_perm_state(
                                    p.get("screen_recording").or_else(|| p.get("screenRecording"))
                                ));
                                snap["inputMonitoring"] = json!(bool_to_perm_state(
                                    p.get("input_monitoring").or_else(|| p.get("inputMonitoring"))
                                ));
                                if let Some(uia) = p.get("uia") {
                                    snap["uia"] = json!(bool_to_perm_state(Some(uia)));
                                }
                                if let Some(pm) = p.get("post_message").or_else(|| p.get("postMessage")) {
                                    snap["postMessage"] = json!(bool_to_perm_state(Some(pm)));
                                }
                            }
                        }
                        Err(err) => {
                            snap["error"] = json!(err);
                        }
                    }
                } else {
                    snap["error"] = json!(format!("Runtime helper binary not found for plugin {plugin_id}"));
                }
                json!({ "ok": true, "data": snap })
            }
            "runtime.openPermissionGuide" => {
                let perm = payload
                    .and_then(|p| p.get("permission").and_then(Value::as_str))
                    .unwrap_or("accessibility");
                let request_registration = payload
                    .and_then(|p| p.get("requestSystemRegistration").and_then(Value::as_bool))
                    .unwrap_or(false);
                if request_registration {
                    if let Some(helper) = self.detect_helper_binary(&rec, &meta) {
                        let proto = meta
                            .runtime_manifest
                            .as_ref()
                            .and_then(|r| {
                                r.pointer("/adapterContract/mcpProtocolVersion")
                                    .and_then(Value::as_str)
                            })
                            .unwrap_or("2025-06-18");
                        let _ = tokio::time::timeout(
                            Duration::from_secs(4),
                            probe_stdio_mcp_tool(
                                &helper,
                                plugin_id,
                                proto,
                                "request_permissions",
                                json!({ "permission": perm }),
                            ),
                        )
                        .await;
                    }
                }
                let target_url = match perm {
                    "screen_recording" => {
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
                    }
                    "input_monitoring" => {
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
                    }
                    _ => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                };
                let _ = crate::runtime_ctx::open_os_target(target_url);
                json!({ "ok": true })
            }
            "runtime.revealHelper" => {
                if let Some(h) = self.detect_helper_binary(&rec, &meta) {
                    if let Some(ctx) = self.ctx.get() {
                        let _ = ctx.host.reveal_in_folder(&h.display().to_string());
                    }
                    json!({ "ok": true })
                } else {
                    json!({ "ok": false, "error": "Plugin helper binary is not installed" })
                }
            }
            "runtime.test" | "runtime.retry" => {
                if !rec.enabled {
                    return json!({
                        "ok": false,
                        "error": format!("Plugin {plugin_id} must be enabled before testing its runtime"),
                    });
                }
                let started = std::time::Instant::now();
                if let Some(helper) = self.detect_helper_binary(&rec, &meta) {
                    let server_id = meta
                        .mcp_servers
                        .first()
                        .and_then(|s| s.get("id").and_then(Value::as_str));
                    let probe_res = if let (Some(mcp), Some(sid)) = (self.mcp.get(), server_id) {
                        mcp.ensure_managed_server_started(sid)
                            .await
                            .and_then(|tc| Ok(tc))
                    } else {
                        let proto = meta
                            .runtime_manifest
                            .as_ref()
                            .and_then(|r| {
                                r.pointer("/adapterContract/mcpProtocolVersion")
                                    .and_then(Value::as_str)
                            })
                            .unwrap_or("2025-06-18");
                        probe_stdio_mcp_tool(
                            &helper,
                            plugin_id,
                            proto,
                            "check_permissions",
                            json!({ "prompt": false }),
                        )
                        .await
                        .map(|_| 1usize)
                    };
                    let status = self.build_plugin_list_item(plugin_id);
                    match probe_res {
                        Ok(tool_count) => json!({
                            "ok": true,
                            "status": status,
                            "data": {
                                "durationMs": started.elapsed().as_millis() as u64,
                                "toolCount": tool_count,
                                "checkedAt": now_ms(),
                            }
                        }),
                        Err(err) => json!({
                            "ok": false,
                            "status": status,
                            "error": err,
                        }),
                    }
                } else {
                    let status = self.build_plugin_list_item(plugin_id);
                    json!({
                        "ok": false,
                        "status": status,
                        "error": format!("Runtime helper binary not found for plugin {plugin_id}"),
                    })
                }
            }
            "runtime.openProject" => {
                let url = if plugin_id == FREEFALL_PLUGIN_ID {
                    "https://github.com/walidboulanouar/freefall"
                } else {
                    "https://github.com/trycua/cua"
                };
                if let Some(ctx) = self.ctx.get() {
                    let _ = ctx.host.open_external(url);
                }
                json!({ "ok": true })
            }
            "runtime.uninstallHelper" => json!({
                "ok": false,
                "error": "Helper uninstall is not implemented for this runtime."
            }),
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
            "memcode.getAuthStatus" => {
                let base_url = self.load_memcode_base_url();
                let auth = self
                    .mcp
                    .get()
                    .map(|m| m.get_managed_server_auth_status(MEMCODE_PLUGIN_ID, "memcode-connection"))
                    .unwrap_or_else(|| json!({ "state": "none", "authenticated": false, "mode": "interactive" }));
                json!({
                    "ok": true,
                    "data": {
                        "serverId": "memcode-connection",
                        "baseUrl": base_url,
                        "auth": auth,
                    },
                    "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                })
            }
            "memcode.startAuth" => {
                let Some(mcp) = self.mcp.get() else {
                    return json!({ "ok": false, "error": "MCP service unavailable" });
                };
                self.register_plugin_mcp_servers(MEMCODE_PLUGIN_ID);
                match mcp
                    .start_managed_server_auth(MEMCODE_PLUGIN_ID, "memcode-connection")
                    .await
                {
                    Ok(auth) => json!({
                        "ok": true,
                        "data": { "serverId": "memcode-connection", "baseUrl": self.load_memcode_base_url(), "auth": auth },
                        "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                    }),
                    Err(e) => json!({
                        "ok": false,
                        "error": e,
                        "data": {
                            "serverId": "memcode-connection",
                            "baseUrl": self.load_memcode_base_url(),
                            "auth": mcp.get_managed_server_auth_status(MEMCODE_PLUGIN_ID, "memcode-connection"),
                        },
                        "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                    }),
                }
            }
            "memcode.completeAuth" => {
                let cb = payload
                    .and_then(|p| p.get("callbackUrl").and_then(Value::as_str))
                    .unwrap_or("");
                let Some(mcp) = self.mcp.get() else {
                    return json!({ "ok": false, "error": "MCP service unavailable" });
                };
                match mcp
                    .complete_managed_server_auth(MEMCODE_PLUGIN_ID, "memcode-connection", cb)
                    .await
                {
                    Ok(auth) => {
                        let _ = mcp.refresh_managed_server_tools("memcode-connection").await;
                        json!({
                            "ok": true,
                            "data": { "serverId": "memcode-connection", "baseUrl": self.load_memcode_base_url(), "auth": auth },
                            "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                        })
                    }
                    Err(e) => json!({
                        "ok": false,
                        "error": e,
                        "data": {
                            "serverId": "memcode-connection",
                            "baseUrl": self.load_memcode_base_url(),
                            "auth": mcp.get_managed_server_auth_status(MEMCODE_PLUGIN_ID, "memcode-connection"),
                        },
                        "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                    }),
                }
            }
            "memcode.logout" => {
                let auth = match self.mcp.get() {
                    Some(mcp) => {
                        mcp.logout_managed_server_auth(MEMCODE_PLUGIN_ID, "memcode-connection")
                            .await
                    }
                    None => json!({ "state": "none", "authenticated": false }),
                };
                json!({
                    "ok": true,
                    "data": { "serverId": "memcode-connection", "baseUrl": self.load_memcode_base_url(), "auth": auth },
                    "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                })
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
                        if let Ok((digests, _)) = compute_dir_digests(root) {
                            if let Ok(mut pg) = self.plugins.lock() {
                                if let Some(r) = pg.get_mut(plugin_id) {
                                    r.integrity_digests = digests;
                                    if let Some(ver) = package.get("version").and_then(Value::as_str) {
                                        r.version = ver.to_string();
                                    }
                                }
                            }
                        }
                        if let Ok(mut mg) = self.plugin_meta.lock() {
                            if let Some(m) = mg.get_mut(plugin_id) {
                                if let Some(up) = m.user_plugin.as_mut().and_then(Value::as_object_mut) {
                                    up.insert("digest".into(), json!(digest));
                                    up.insert("package".into(), package.clone());
                                }
                                if let Some(srvs) = package.get("mcpServers").and_then(Value::as_array) {
                                    m.mcp_servers = srvs.clone();
                                }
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
                    let val = payload.cloned().unwrap_or_else(|| json!({}));
                    let (prev_brand, prev_app_id, prev_secret, prev_preset) =
                        self.load_feishu_config_raw();
                    let brand = val
                        .get("brand")
                        .and_then(Value::as_str)
                        .filter(|s| matches!(*s, "feishu" | "lark"))
                        .map(String::from)
                        .unwrap_or(prev_brand);
                    let app_id = val
                        .get("appId")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .unwrap_or(prev_app_id);
                    let incoming_secret = val
                        .get("appSecret")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let effective_secret = if incoming_secret.is_empty() {
                        prev_secret
                    } else {
                        incoming_secret.to_string()
                    };
                    let tool_preset = val
                        .get("toolPreset")
                        .or_else(|| val.get("preset"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or(prev_preset);
                    let enc_secret = if effective_secret.is_empty() {
                        String::new()
                    } else {
                        encrypt_secret(self.master_key().as_ref(), &effective_secret)
                    };
                    let stored = json!({
                        "brand": brand,
                        "appId": app_id,
                        "encryptedAppSecret": enc_secret,
                        "toolPreset": tool_preset,
                        "preset": tool_preset,
                    });
                    let key = format!("plugin.config.{FEISHU_PLUGIN_ID}");
                    let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        set_app_setting(conn, &key, &stored, true)
                    });
                    if let Err(e) = res {
                        return json!({ "ok": false, "error": e });
                    }
                    Self::sync_feishu_config_file(
                        rec.root_dir.as_deref(),
                        &brand,
                        &app_id,
                        &effective_secret,
                        &tool_preset,
                    );
                    if let Some(mcp) = self.mcp.get() {
                        mcp.stop_managed_plugin_servers(vec!["feishu-tools".into()])
                            .await;
                    }
                    self.register_plugin_mcp_servers(FEISHU_PLUGIN_ID);
                    return json!({
                        "ok": true,
                        "data": {
                            "brand": brand,
                            "appId": app_id,
                            "hasAppSecret": !effective_secret.is_empty(),
                            "toolPreset": tool_preset,
                            "preset": tool_preset,
                        },
                        "status": self.build_plugin_list_item(FEISHU_PLUGIN_ID),
                    });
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
                if let Ok(mut g) = self.prepared_installs.lock() {
                    if let Some(entry) = g.remove(op_id) {
                        let _ = std::fs::remove_dir_all(&entry.staging_dir);
                    }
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
                // Remove satisfied keys from userPlugin.setup (supporting both `server.name` and `${pid}.${server.name}`)
                let prefixed_key = format!("{pid}.{base_server_name}");
                if let Ok(mut mg) = self.plugin_meta.lock() {
                    if let Some(meta) = mg.get_mut(pid) {
                        if let Some(setup) = meta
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
                if let Ok(mut mg) = self.plugin_meta.lock() {
                    if let Some(meta) = mg.get_mut(pid) {
                        if let Some(diags) = meta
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

fn normalize_os() -> &'static str {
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

fn load_plugin_tool_catalog(
    plugin_root: &Path,
    rel_template: &str,
    target_platform: &str,
    arch: &str,
) -> Option<Vec<Value>> {
    let expanded = rel_template
        .replace("${target.platform}", target_platform)
        .replace("${arch}", arch);
    if expanded.contains("..") || Path::new(&expanded).is_absolute() {
        return None;
    }
    let path = plugin_root.join(expanded);
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let tools = parsed.get("tools").and_then(Value::as_array)?;
    let normalized = tools
        .iter()
        .filter_map(|t| {
            let name = t.get("name").and_then(Value::as_str)?;
            let description = t
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let schema = t
                .get("inputSchema")
                .or_else(|| t.get("input_schema"))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(json!({
                "name": name,
                "description": description,
                "inputSchema": schema,
            }))
        })
        .collect();
    Some(normalized)
}

fn bool_to_perm_state(val: Option<&Value>) -> &'static str {
    match val.and_then(Value::as_bool) {
        Some(true) => "granted",
        Some(false) => "missing",
        None => "unknown",
    }
}

fn extract_permission_payload(mcp_result: &Value) -> Option<Value> {
    if let Some(sc) = mcp_result.get("structuredContent").filter(|v| v.is_object()) {
        return Some(sc.clone());
    }
    if let Some(arr) = mcp_result.get("content").and_then(Value::as_array) {
        for item in arr {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
                    if v.is_object() {
                        return Some(v);
                    }
                }
            }
        }
    }
    if mcp_result.is_object() {
        return Some(mcp_result.clone());
    }
    None
}

async fn probe_stdio_mcp_tool(
    binary: &Path,
    plugin_id: &str,
    protocol_version: &str,
    tool_name: &str,
    args: Value,
) -> Result<Value, String> {
    let mut cmd = Command::new(binary);
    cmd.args(["mcp", "--embedded"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear();
    for key in ["PATH", "HOME", "USER", "TMPDIR", "TEMP", "TMP", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("DEEPCHAT_PLUGIN_ID", plugin_id);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed spawning plugin helper {}: {e}", binary.display()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "helper stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "helper stdout unavailable".to_string())?;
    let mut reader = BufReader::new(stdout);

    let res = tokio::time::timeout(Duration::from_secs(8), async {
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": { "name": "DeepChat", "version": "1.2.1" }
            }
        });
        stdin
            .write_all(format!("{init_req}\n").as_bytes())
            .await
            .map_err(|e| format!("helper initialize write failed: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("helper initialize flush failed: {e}"))?;

        // Read initialize response
        loop {
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|e| format!("helper initialize read failed: {e}"))?;
            if n == 0 {
                return Err("plugin helper closed stdout during initialize".into());
            }
            if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                if v.get("id").and_then(Value::as_u64) == Some(1) {
                    if let Some(err) = v.get("error") {
                        return Err(err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("helper initialize error")
                            .to_string());
                    }
                    break;
                }
            }
        }

        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        let call_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": tool_name, "arguments": args }
        });
        stdin
            .write_all(format!("{notif}\n{call_req}\n").as_bytes())
            .await
            .map_err(|e| format!("helper tools/call write failed: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("helper tools/call flush failed: {e}"))?;

        loop {
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|e| format!("helper tools/call read failed: {e}"))?;
            if n == 0 {
                return Err("plugin helper closed stdout during tools/call".into());
            }
            if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                if v.get("id").and_then(Value::as_u64) == Some(2) {
                    if let Some(err) = v.get("error") {
                        return Err(err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("helper tools/call error")
                            .to_string());
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        }
    })
    .await;

    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;

    match res {
        Ok(inner) => inner,
        Err(_) => Err(format!("plugin helper `{tool_name}` probe timed out")),
    }
}

fn valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && !id.ends_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn sanitize_plugin_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        format!("plugin-{}", &uuid::Uuid::new_v4().to_string()[..8])
    } else {
        cleaned
    }
}

fn resolve_subdir(root: &Path, sub: Option<&str>) -> Result<PathBuf, String> {
    let Some(rel) = sub else {
        return Ok(root.to_path_buf());
    };
    if rel.contains("..") || Path::new(rel).is_absolute() {
        return Err(format!("Unsafe plugin subdirectory: {rel}"));
    }
    let mut joined = root.to_path_buf();
    for part in Path::new(rel).components() {
        if !matches!(
            part,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        ) {
            return Err("Unsafe plugin subdirectory".into());
        }
        joined.push(part);
        if joined.is_symlink() {
            return Err("Symbolic links are not supported in plugin packages".into());
        }
    }
    if !joined.is_dir() {
        return Err(format!("Plugin subdirectory not found: {rel}"));
    }
    Ok(joined)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    if src.is_symlink() {
        return Err("Symbolic links are not supported in plugin packages".into());
    }
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let s_path = entry.path();
        let d_path = dst.join(name);
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            copy_dir_recursive(&s_path, &d_path)?;
        } else if kind.is_file() {
            std::fs::copy(&s_path, &d_path).map_err(|e| e.to_string())?;
        } else {
            return Err("Only regular plugin files and directories are supported".into());
        }
    }
    Ok(())
}

fn extract_zip_safely(bytes: &[u8], dst: &Path) -> Result<(), String> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(cursor).map_err(|e| format!("Invalid plugin ZIP archive: {e}"))?;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        if f.is_symlink() {
            return Err("Symbolic links are not supported in plugin packages".into());
        }
        let Some(enclosed) = f.enclosed_name() else {
            continue;
        };
        let out_path = dst.join(enclosed);
        if f.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = out_path.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut out_f = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut f, &mut out_f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn compute_dir_digests(root: &Path) -> Result<(HashMap<String, String>, String), String> {
    if root.is_symlink() {
        return Err("Symbolic links are not supported in plugin packages".into());
    }
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            // Git metadata is excluded by the installer as well.
            if entry.file_name() == ".git" {
                continue;
            }
            let p = entry.path();
            if p.is_symlink() {
                return Err("Symbolic links are not supported in plugin packages".into());
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
                let hex: String = Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if files.insert(rel, hex).is_some() {
                    return Err("Duplicate plugin file path".into());
                }
            } else {
                return Err("Only regular plugin files and directories are supported".into());
            }
        }
    }
    let mut tree_hasher = Sha256::new();
    for (rel, hex) in &files {
        tree_hasher.update(rel.as_bytes());
        tree_hasher.update(b":");
        tree_hasher.update(hex.as_bytes());
        tree_hasher.update(b"\n");
    }
    let tree_digest: String = tree_hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((files.into_iter().collect(), tree_digest))
}

// Match the shared UserPluginPackage contract. Display the same commands
// that will be eligible for execution after install and explicit activation.
fn parse_plugin_hooks(
    root: &Path,
    declared: Option<&Value>,
    findings: &mut Vec<String>,
) -> Result<Vec<Value>, String> {
    let config = match declared {
        Some(v) if v.is_object() => v.clone(),
        None if !root.join("hooks/hooks.json").is_file() => return Ok(vec![]),
        _ => {
            let path = match declared {
                Some(v) => v.as_str().ok_or("Invalid plugin hooks configuration")?,
                None => "hooks/hooks.json",
            };
            let path = path.strip_prefix("./").unwrap_or(path);
            if path.contains(['\\', ':']) || path.split('/').any(|s| matches!(s, "" | "." | "..")) {
                return Err("Invalid plugin hooks path".into());
            }
            let file = root.join(path);
            let real = file.canonicalize().map_err(|e| e.to_string())?;
            if !real.starts_with(root.canonicalize().map_err(|e| e.to_string())?)
                || !real.is_file()
                || real.metadata().map_err(|e| e.to_string())?.len() > 1024 * 1024
            {
                return Err("Invalid plugin hooks file".into());
            }
            serde_json::from_slice(&std::fs::read(real).map_err(|e| e.to_string())?)
                .map_err(|_| "Invalid plugin hooks JSON")?
        }
    };
    let mut out = Vec::new();
    let events = config
        .get("hooks")
        .unwrap_or(&config)
        .as_object()
        .ok_or("Invalid hook groups")?;
    for (event, groups) in events {
        if !matches!(
            event.as_str(),
            "SessionStart" | "UserPromptSubmit" | "SubagentStart"
        ) {
            findings.push(format!("Unsupported hook event: {event}"));
            continue;
        }
        for (group_index, group) in groups
            .as_array()
            .ok_or("Invalid hook groups")?
            .iter()
            .enumerate()
        {
            let fields = group.as_object().ok_or("Invalid hook group")?;
            if fields
                .keys()
                .any(|k| !matches!(k.as_str(), "matcher" | "hooks"))
                || (event == "UserPromptSubmit" && fields.contains_key("matcher"))
            {
                findings.push(format!("Unsupported {event} hook group"));
                continue;
            }
            if let Some(matcher) = fields.get("matcher") {
                let pattern = matcher.as_str().ok_or("Invalid hook matcher")?;
                if pattern.trim().is_empty()
                    || pattern.len() > 256
                    || (!(event == "SubagentStart" && pattern == "*")
                        && regex::Regex::new(pattern).is_err())
                {
                    return Err("Invalid hook matcher".into());
                }
            }
            for (index, handler) in group["hooks"]
                .as_array()
                .ok_or("Invalid hook list")?
                .iter()
                .enumerate()
            {
                let fields = handler.as_object().ok_or("Invalid hook handler")?;
                if handler["type"] != "command"
                    || fields.keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "type" | "command" | "commandWindows" | "timeout" | "statusMessage"
                        )
                    })
                {
                    findings.push(format!("Unsupported {event} hook handler"));
                    continue;
                }
                for field in ["command", "commandWindows", "statusMessage"] {
                    if (field == "command" || fields.contains_key(field))
                        && handler[field].as_str().is_none_or(|v| {
                            v.trim().is_empty() || v.contains('\0') || v.len() > 32768
                        })
                    {
                        return Err(format!("Invalid {event} hook {field}"));
                    }
                }
                let timeout = match fields.get("timeout") {
                    Some(n) => n
                        .as_f64()
                        .filter(|n| *n > 0.0 && *n <= 30.0)
                        .ok_or("Invalid hook timeout")?,
                    None => 5.0,
                };
                let mut item = handler.clone();
                item.as_object_mut().unwrap().remove("type");
                item["event"] = json!(event);
                item["id"] = json!(format!("{event}:{group_index}:{index}"));
                item["timeout"] = json!(timeout);
                if let Some(matcher) = group.get("matcher") {
                    item["matcher"] = matcher.clone();
                }
                out.push(item);
                if out.len() > 64 {
                    return Err("Too many plugin command hooks".into());
                }
            }
        }
    }
    Ok(out)
}

fn plugin_manifest(root: &Path) -> Value {
    [
        ".codex-plugin/plugin.json",
        ".claude-plugin/plugin.json",
        "plugin.json",
    ]
    .iter()
    .map(|rel| root.join(rel))
    .find(|p| p.is_file())
    .and_then(|p| std::fs::read_to_string(p).ok())
    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    .unwrap_or_else(|| json!({}))
}

fn parse_user_plugin_package(root: &Path) -> Result<(Value, String), String> {
    let (_, digest) = compute_dir_digests(root)?;
    let manifest = plugin_manifest(root);
    let fallback_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("user-plugin");
    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.1.0")
        .to_string();
    let publisher = manifest
        .get("publisher")
        .and_then(Value::as_str)
        .or_else(|| manifest.get("author").and_then(Value::as_str))
        .or_else(|| manifest.pointer("/author/name").and_then(Value::as_str))
        .unwrap_or("Unknown")
        .to_string();
    let description = manifest
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut skills = Vec::new();
    let skills_dir = root.join("skills");
    if skills_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&skills_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() && p.join("SKILL.md").is_file() {
                    let sname = entry.file_name().to_string_lossy().into_owned();
                    skills.push(json!({
                        "name": sname,
                        "path": format!("skills/{sname}/SKILL.md"),
                    }));
                }
            }
        }
    }

    let mut mcp_servers = Vec::new();
    let mcp_json_path = root.join(".mcp.json");
    if mcp_json_path.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&mcp_json_path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let map_opt = v
                    .get("mcpServers")
                    .or_else(|| v.get("mcp_servers"))
                    .or(Some(&v))
                    .and_then(Value::as_object);
                if let Some(servers) = map_opt {
                    for (sname, scfg) in servers {
                        if !scfg.is_object() {
                            continue;
                        }
                        let stype = scfg
                            .get("type")
                            .or_else(|| scfg.get("transport"))
                            .and_then(Value::as_str)
                            .unwrap_or_else(|| {
                                if scfg.get("url").is_some() || scfg.get("baseUrl").is_some() {
                                    "http"
                                } else {
                                    "stdio"
                                }
                            });
                        let req_vars = extract_required_env_vars(scfg);
                        let mut srv = json!({
                            "name": sname,
                            "type": stype,
                            "requiredVariables": req_vars,
                        });
                        if let Some(c) = scfg.get("command").and_then(Value::as_str) {
                            srv["command"] = json!(c);
                        }
                        if let Some(a) = scfg.get("args").and_then(Value::as_array) {
                            srv["args"] = json!(a);
                        }
                        if let Some(u) = scfg
                            .get("url")
                            .or_else(|| scfg.get("baseUrl"))
                            .and_then(Value::as_str)
                        {
                            srv["url"] = json!(u);
                        }
                        let mut merged_headers = serde_json::Map::new();
                        for hkey in ["customHeaders", "headers"] {
                            if let Some(hdrs) = scfg.get(hkey).and_then(Value::as_object) {
                                for (hk, hv) in hdrs {
                                    if let Some(s) = hv.as_str() {
                                        merged_headers.insert(hk.clone(), json!(s));
                                    }
                                }
                            }
                        }
                        if !merged_headers.is_empty() {
                            srv["headers"] = Value::Object(merged_headers);
                        }
                        if let Some(env_obj) = scfg.get("env").and_then(Value::as_object) {
                            srv["env"] = Value::Object(env_obj.clone());
                        }
                        if let Some(auth_obj) = scfg.get("authorization").and_then(Value::as_object)
                        {
                            srv["authorization"] = Value::Object(auth_obj.clone());
                        }
                        mcp_servers.push(srv);
                    }
                }
            }
        }
    }

    let mut findings = Vec::new();
    let hooks = parse_plugin_hooks(root, manifest.get("hooks"), &mut findings)?;
    let package = json!({
        "name": name,
        "version": version,
        "publisher": publisher,
        "description": description,
        "skills": skills,
        "hooks": hooks,
        "mcpServers": mcp_servers,
        "findings": findings,
    });
    Ok((package, digest))
}

fn extract_required_env_vars(val: &Value) -> Vec<String> {
    let serialized = val.to_string();
    let mut vars = Vec::new();
    if let Ok(re) = regex::Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z0-9_]*)\}") {
        for cap in re.captures_iter(&serialized) {
            if let Some(m) = cap.get(1) {
                let name = m.as_str();
                if !matches!(
                    name,
                    "PLUGIN_ROOT" | "PLUGIN_DATA" | "CLAUDE_PLUGIN_ROOT" | "CLAUDE_PLUGIN_DATA"
                ) && !vars.iter().any(|v| v == name)
                {
                    vars.push(name.to_string());
                }
            }
        }
    }
    vars
}

async fn detect_macos_version() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .await
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn resolve_macos_accessibility_tier(macos_version: Option<&str>) -> &'static str {
    let Some(ver) = macos_version else {
        return "legacy";
    };
    let mut parts = ver.trim().split('.');
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if major > 27 || (major == 27 && minor >= 3) {
        "protectionOverride"
    } else if major == 27 {
        "deviceControl"
    } else {
        "legacy"
    }
}

fn expand_plugin_template(
    raw: &str,
    plugin_root: Option<&str>,
    arch: &str,
    target_plat: &str,
    extra_vars: &HashMap<String, String>,
) -> String {
    let mut out = raw
        .replace("${arch}", arch)
        .replace("${target.platform}", target_plat);
    if let Some(root) = plugin_root {
        out = out
            .replace("${plugin.root}", root)
            .replace("${PLUGIN_ROOT}", root)
            .replace("${CLAUDE_PLUGIN_ROOT}", root);
    }
    for (k, v) in extra_vars {
        out = out
            .replace(&format!("${{{k}}}"), v)
            .replace(&format!("${{env:{k}}}"), v);
    }
    out
}

async fn parse_nowledge_mcp_rpc_response(
    resp: reqwest::Response,
    expected_id: u64,
) -> Result<Value, String> {
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let body_text = resp
        .text()
        .await
        .map_err(|e| format!("failed reading Nowledge MCP response: {e}"))?;

    if content_type.contains("text/event-stream") {
        let mut fallback: Option<Value> = None;
        for line in body_text.lines() {
            let trimmed = line.trim();
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(data) {
                let id_matches = msg.get("id").and_then(Value::as_u64) == Some(expected_id);
                if let Some(err) = msg.get("error") {
                    if id_matches || fallback.is_none() {
                        return Err(err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Nowledge MCP RPC error")
                            .to_string());
                    }
                }
                if let Some(result) = msg.get("result") {
                    if id_matches {
                        return Ok(result.clone());
                    }
                    fallback = Some(result.clone());
                }
            }
        }
        return Ok(fallback.unwrap_or(Value::Null));
    }

    if body_text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let body: Value = serde_json::from_str(&body_text)
        .map_err(|e| format!("invalid Nowledge MCP JSON: {e}"))?;
    if let Some(err) = body.get("error") {
        return Err(err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Nowledge MCP RPC error")
            .to_string());
    }
    Ok(body.get("result").cloned().unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::KnowledgeService;
    use crate::llm::NativeLlmEngine;
    use crate::schema::open_main_db_handle;
    use crate::sessions::SessionService;
    use crate::tools::ToolsAndToolchainsService;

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
        let knowledge = Arc::new(KnowledgeService::new(Arc::clone(&storage), Arc::clone(&llm)));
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
    async fn feishu_config_persists_syncs_file_and_expands_plugin_root() {
        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        let fake_feishu_root = tmp.path().join("feishu-plugin");
        std::fs::create_dir_all(&fake_feishu_root).unwrap();

        if let Ok(mut pg) = sup.plugins.lock() {
            if let Some(r) = pg.get_mut(FEISHU_PLUGIN_ID) {
                r.root_dir = Some(fake_feishu_root.display().to_string());
            }
        }
        if let Ok(mut mg) = sup.plugin_meta.lock() {
            if let Some(m) = mg.get_mut(FEISHU_PLUGIN_ID) {
                m.mcp_servers = vec![json!({
                    "id": "feishu-tools",
                    "displayName": "Feishu/Lark Tools",
                    "transport": "stdio",
                    "command": "node",
                    "args": ["${plugin.root}/mcp/serve.mjs"],
                    "env": {}
                })];
            }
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

        // Verify config.json written to plugin root
        let written: Value = serde_json::from_str(
            &std::fs::read_to_string(fake_feishu_root.join("config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written["brand"], "lark");
        assert_eq!(written["appId"], "cli_test_123");
        assert_eq!(written["appSecret"], "sec_test_456");
        assert_eq!(written["preset"], "preset.doc.default");

        // Enable Feishu plugin and verify feishu-tools is isolated from MCP settings AND toggleable via plugin route
        sup.enable_plugin(FEISHU_PLUGIN_ID).unwrap();
        let mcp_servers = mcp
            .handle_route("mcp.getServers", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(!mcp_servers["servers"].as_object().unwrap().contains_key("feishu-tools"));

        // Toggle plugin-owned MCP server off & on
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

        // Memcode HTTP server registers cleanly and stays isolated from MCP settings
        if let Ok(mut mg) = sup.plugin_meta.lock() {
            if let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID) {
                m.mcp_servers = vec![json!({
                    "id": "memcode-connection",
                    "displayName": "Memcode",
                    "transport": "http"
                })];
            }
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
        assert!(!mcp_servers["servers"].as_object().unwrap().contains_key("memcode-connection"));

        // User plugin setup key consistency (`server.name` AND `${pid}.${server.name}`)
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
        assert_eq!(inst["status"]["userPlugin"]["setup"]["demo-srv"], json!(["API_TOKEN"]));

        // Configure using prefixed `${pid}.demo-srv` -> still clears canonical `demo-srv` setup key!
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
        use axum::{Router, http::StatusCode, routing::{get, post}};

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
            .route("/api/health", get(|| async { axum::Json(json!({ "ok": true })) }))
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
                            _ => (StatusCode::OK, axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} }))),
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

        // 1. Finds read_context_bundle on page 2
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

        // 2. Stops early once read_context_bundle is found on page 1 (never hits 503 page 2)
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

        // 3. Falls back to read_working_memory when read_context_bundle is absent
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

        // 4. Guards against repeating cursor cycles and fails cleanly if no context tool exists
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
                post(|headers: HeaderMap, axum::Json(req): axum::Json<Value>| async move {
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
                }),
            );

        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let (sup, mcp) = make_plugin_and_mcp(tmp.path());
        if let Ok(mut mg) = sup.plugin_meta.lock() {
            if let Some(m) = mg.get_mut(MEMCODE_PLUGIN_ID) {
                m.mcp_servers = vec![json!({
                    "id": "memcode-connection",
                    "displayName": "Memcode",
                    "transport": "http"
                })];
            }
        }
        // Configure Memcode base URL to local mock server and enable plugin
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

        // (a) Error callback (?error=access_denied) must fail with ok: false and NOT store a token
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
        assert!(denied["error"].as_str().unwrap_or("").contains("access_denied"));
        assert!(mcp.load_server_token(&auth_key).is_none());

        // (b) Missing or mismatched state must fail with ok: false and NOT store a token
        let start2 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start2["ok"], true);
        let auth_url2 = url::Url::parse(start2["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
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

        // (c) Token server HTTP 400 fails cleanly with ok: false and does NOT store code as token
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
        assert!(bad_code["error"].as_str().unwrap_or("").contains("invalid_grant"));
        assert!(mcp.load_server_token(&auth_key).is_none());

        // (d) Valid callback exchanges code for real access_token (NOT raw code) and discovers tools
        let start3 = sup
            .handle_invoke_action(MEMCODE_PLUGIN_ID, "memcode.startAuth", None)
            .await;
        assert_eq!(start3["ok"], true);
        let auth_url3 = url::Url::parse(start3["data"]["auth"]["authUrl"].as_str().unwrap()).unwrap();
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
        assert_eq!(ok_res["ok"], true, "valid token exchange should succeed: {ok_res}");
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
    async fn user_plugin_mcp_json_preserves_and_expands_http_headers() {
        use axum::{Router, http::HeaderMap, routing::post};

        let captured_headers = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let captured_srv = Arc::clone(&captured_headers);

        let app = Router::new().route(
            "/mcp",
            post(move |headers: HeaderMap, axum::Json(req): axum::Json<Value>| {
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
            }),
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
        assert_eq!(inst["status"]["userPlugin"]["setup"]["hdr-srv"], json!(["API_TOKEN"]));

        // Configure API_TOKEN and enable the user plugin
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

        // Call tool on registered HTTP server and verify expanded headers were sent on the wire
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
