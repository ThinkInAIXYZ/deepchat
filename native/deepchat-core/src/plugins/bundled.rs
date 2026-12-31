//! Product-specific bundled DeepChat plugins (`freefall`, `cua`, `feishu`,
//! `nowledge-mem`, `memcode`): official catalog defaults, bundled manifest discovery,
//! runtime helper detection, permission probing, and plugin-specific actions.

use super::cua_adapter;
use super::{PluginExtendedMeta, PluginRecord, PluginSupervisor};
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub const FREEFALL_PLUGIN_ID: &str = cua_adapter::FREEFALL_PLUGIN_ID;
pub const CUA_PLUGIN_ID: &str = cua_adapter::CUA_PLUGIN_ID;
pub const FEISHU_PLUGIN_ID: &str = "com.deepchat.plugins.feishu";
pub const NOWLEDGE_PLUGIN_ID: &str = "com.deepchat.plugins.nowledge-mem";
pub const MEMCODE_PLUGIN_ID: &str = "com.deepchat.plugins.memcode";
pub const DEFAULT_MEMCODE_MCP_URL: &str = "https://mcp.memcode.in/mcp";

pub fn normalize_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

pub fn normalize_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}

/// Returns the tool name prefix assigned to official computer-use plugins.
pub fn official_mcp_tool_prefix(plugin_id: &str) -> Option<String> {
    if plugin_id == FREEFALL_PLUGIN_ID {
        Some("deepchat_mcp_freefall_".to_string())
    } else if plugin_id == CUA_PLUGIN_ID {
        Some("deepchat_mcp_cua_".to_string())
    } else {
        None
    }
}

/// Seeds fallback metadata for all official DeepChat bundled plugins matching `plugins/*/plugin.json`.
pub(crate) fn seed_official_plugins(
    enabled_ids: &HashSet<String>,
) -> (
    HashMap<String, PluginRecord>,
    HashMap<String, PluginExtendedMeta>,
) {
    let mut map = HashMap::new();
    let mut meta_map = HashMap::new();
    let current_os = normalize_os();

    type OfficialPluginDef<'a> = (&'a str, &'a str, &'a str, &'a [&'a str], &'a [&'a str]);
    let official_defs: &[OfficialPluginDef<'_>] = &[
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
            FEISHU_PLUGIN_ID,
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
            MEMCODE_PLUGIN_ID,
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
                skills: Vec::new(),
                tool_policies: HashMap::new(),
                settings_contribution: None,
                user_plugin: None,
            },
        );
    }

    (map, meta_map)
}

pub(crate) fn load_plugin_tool_catalog(
    plugin_id: &str,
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
    let path = plugin_root.join(&expanded);
    let raw = std::fs::read_to_string(&path).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;

    if cua_adapter::is_computer_use_plugin_id(plugin_id)
        && let Ok(catalog) =
            cua_adapter::parse_computer_use_tool_catalog(&parsed, &path.display().to_string())
    {
        return Some(catalog.tools.iter().map(|t| t.to_mcp_tool_json()).collect());
    }

    let tools = parsed.get("tools").and_then(Value::as_array)?;
    let normalized = tools
        .iter()
        .filter_map(|t| {
            let name = t.get("name").and_then(Value::as_str)?;
            let description = t.get("description").and_then(Value::as_str).unwrap_or("");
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

pub(crate) fn sync_feishu_config_file(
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

fn bool_to_perm_state(val: Option<&Value>) -> &'static str {
    match val.and_then(Value::as_bool) {
        Some(true) => "granted",
        Some(false) => "missing",
        None => "unknown",
    }
}

fn extract_permission_payload(mcp_result: &Value) -> Option<Value> {
    if let Some(sc) = mcp_result
        .get("structuredContent")
        .filter(|v| v.is_object())
    {
        return Some(sc.clone());
    }
    if let Some(arr) = mcp_result.get("content").and_then(Value::as_array) {
        for item in arr {
            if let Some(text) = item.get("text").and_then(Value::as_str)
                && let Ok(v) = serde_json::from_str::<Value>(text.trim())
                && v.is_object()
            {
                return Some(v);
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

        loop {
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|e| format!("helper initialize read failed: {e}"))?;
            if n == 0 {
                return Err("plugin helper closed stdout during initialize".into());
            }
            if let Ok(v) = serde_json::from_str::<Value>(line.trim())
                && v.get("id").and_then(Value::as_u64) == Some(1)
            {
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
            if let Ok(v) = serde_json::from_str::<Value>(line.trim())
                && v.get("id").and_then(Value::as_u64) == Some(2)
            {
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
    })
    .await;

    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;

    match res {
        Ok(inner) => inner,
        Err(_) => Err(format!("plugin helper `{tool_name}` probe timed out")),
    }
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
                if let Some(err) = msg.get("error")
                    && (id_matches || fallback.is_none())
                {
                    return Err(err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Nowledge MCP RPC error")
                        .to_string());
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
    let body: Value =
        serde_json::from_str(&body_text).map_err(|e| format!("invalid Nowledge MCP JSON: {e}"))?;
    if let Some(err) = body.get("error") {
        return Err(err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Nowledge MCP RPC error")
            .to_string());
    }
    Ok(body.get("result").cloned().unwrap_or(Value::Null))
}

impl PluginSupervisor {
    pub(crate) fn resolve_bundled_plugins_dir(&self) -> Option<PathBuf> {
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

    pub(crate) fn discover_bundled_plugins(&self) {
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
            let skills = manifest
                .get("skills")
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
                    skills,
                    tool_policies,
                    settings_contribution,
                    user_plugin: None,
                },
            );
        }
    }

    pub(crate) fn load_feishu_config_raw(&self) -> (String, String, String, String) {
        let saved = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(
                conn,
                &format!("plugin.config.{FEISHU_PLUGIN_ID}"),
            ))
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

    pub(crate) fn load_memcode_base_url(&self) -> String {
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

    pub(crate) fn load_nowledge_state(&self) -> Value {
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
            .and_then(|g| {
                g.get(NOWLEDGE_PLUGIN_ID)
                    .and_then(|m| m.activation_error.clone())
            })
            .is_some();
        json!({
            "activationFailed": activation_failed,
            "connection": connection,
            "legacy": [],
        })
    }

    pub(crate) fn load_nowledge_api_key(&self) -> Option<String> {
        let enc = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "nowledgeMemPlugin").and_then(|v| {
                v.get("encryptedApiKey")
                    .and_then(Value::as_str)
                    .map(String::from)
            }))
        })
        .ok()
        .flatten()?;
        let plain = decrypt_secret(self.master_key().as_ref(), &enc);
        if plain.is_empty() { None } else { Some(plain) }
    }

    pub(crate) fn detect_helper_binary(
        &self,
        rec: &PluginRecord,
        meta: &PluginExtendedMeta,
    ) -> Option<PathBuf> {
        let detect_list = meta
            .runtime_manifest
            .as_ref()
            .and_then(|r| r.get("detect").and_then(Value::as_array))?;
        let arch = normalize_arch();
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
            } else if let Some(rel) = expanded.strip_prefix("app-helper:")
                && let Some(ctx) = self.ctx.get()
            {
                for base in [
                    ctx.app_path.join("..").join("Helpers"),
                    ctx.resources_path.join("..").join("Helpers"),
                    ctx.resources_path
                        .join("..")
                        .join("..")
                        .join("..")
                        .join("Helpers"),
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
        None
    }

    pub(crate) fn build_runtime_status(
        &self,
        rec: &PluginRecord,
        meta: &PluginExtendedMeta,
    ) -> Option<Value> {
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
        if let Some(err) = rec
            .quarantine_reason
            .as_ref()
            .or(meta.activation_error.as_ref())
        {
            obj["lastError"] = json!(err);
        }
        Some(obj)
    }

    pub(crate) async fn handle_nowledge_action(
        &self,
        action_id: &str,
        payload: Option<&Value>,
    ) -> Value {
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
                        let body: Value = r
                            .json()
                            .await
                            .unwrap_or_else(|_| json!({ "exported": true }));
                        json!({ "ok": true, "data": body })
                    }
                    Ok(r) => json!({
                        "ok": false,
                        "error": format!("Nowledge export failed: HTTP {}", r.status().as_u16()),
                    }),
                    Err(e) => {
                        json!({ "ok": false, "error": format!("Nowledge export failed: {e}") })
                    }
                }
            }
            _ => {
                json!({ "ok": false, "error": format!("Unknown Nowledge Mem action: {action_id}") })
            }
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

    pub(crate) async fn handle_runtime_action(
        &self,
        plugin_id: &str,
        action_id: &str,
        payload: Option<&Value>,
        rec: &PluginRecord,
        meta: &PluginExtendedMeta,
    ) -> Option<Value> {
        match action_id {
            "runtime.getStatus" => {
                let data = self.build_runtime_status(rec, meta).unwrap_or_else(|| {
                    json!({ "runtimeId": plugin_id, "displayName": rec.name, "state": "missing" })
                });
                Some(json!({ "ok": true, "data": data }))
            }
            "runtime.checkPermissions" => {
                let helper = self.detect_helper_binary(rec, meta);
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
                                snap["accessibility"] =
                                    json!(bool_to_perm_state(p.get("accessibility")));
                                snap["screenRecording"] = json!(bool_to_perm_state(
                                    p.get("screen_recording")
                                        .or_else(|| p.get("screenRecording"))
                                ));
                                snap["inputMonitoring"] = json!(bool_to_perm_state(
                                    p.get("input_monitoring")
                                        .or_else(|| p.get("inputMonitoring"))
                                ));
                                if let Some(uia) = p.get("uia") {
                                    snap["uia"] = json!(bool_to_perm_state(Some(uia)));
                                }
                                if let Some(pm) =
                                    p.get("post_message").or_else(|| p.get("postMessage"))
                                {
                                    snap["postMessage"] = json!(bool_to_perm_state(Some(pm)));
                                }
                            }
                        }
                        Err(err) => {
                            snap["error"] = json!(err);
                        }
                    }
                } else {
                    snap["error"] = json!(format!(
                        "Runtime helper binary not found for plugin {plugin_id}"
                    ));
                }
                Some(json!({ "ok": true, "data": snap }))
            }
            "runtime.openPermissionGuide" => {
                let perm = payload
                    .and_then(|p| p.get("permission").and_then(Value::as_str))
                    .unwrap_or("accessibility");
                let request_registration = payload
                    .and_then(|p| p.get("requestSystemRegistration").and_then(Value::as_bool))
                    .unwrap_or(false);
                if request_registration && let Some(helper) = self.detect_helper_binary(rec, meta) {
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
                let target_url = match perm {
                    "screen_recording" => {
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
                    }
                    "input_monitoring" => {
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
                    }
                    _ => {
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
                    }
                };
                let _ = crate::runtime_ctx::open_os_target(target_url);
                Some(json!({ "ok": true }))
            }
            "runtime.revealHelper" => {
                if let Some(h) = self.detect_helper_binary(rec, meta) {
                    if let Some(ctx) = self.ctx.get() {
                        let _ = ctx.host.reveal_in_folder(&h.display().to_string());
                    }
                    Some(json!({ "ok": true }))
                } else {
                    Some(json!({ "ok": false, "error": "Plugin helper binary is not installed" }))
                }
            }
            "runtime.test" | "runtime.retry" => {
                if !rec.enabled {
                    return Some(json!({
                        "ok": false,
                        "error": format!("Plugin {plugin_id} must be enabled before testing its runtime"),
                    }));
                }
                let started = std::time::Instant::now();
                if let Some(helper) = self.detect_helper_binary(rec, meta) {
                    let server_id = meta
                        .mcp_servers
                        .first()
                        .and_then(|s| s.get("id").and_then(Value::as_str));
                    let probe_res = if let (Some(mcp), Some(sid)) = (self.mcp.get(), server_id) {
                        mcp.ensure_managed_server_started(sid).await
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
                        Ok(tool_count) => Some(json!({
                            "ok": true,
                            "status": status,
                            "data": {
                                "durationMs": started.elapsed().as_millis() as u64,
                                "toolCount": tool_count,
                                "checkedAt": now_ms(),
                            }
                        })),
                        Err(err) => Some(json!({
                            "ok": false,
                            "status": status,
                            "error": err,
                        })),
                    }
                } else {
                    let status = self.build_plugin_list_item(plugin_id);
                    Some(json!({
                        "ok": false,
                        "status": status,
                        "error": format!("Runtime helper binary not found for plugin {plugin_id}"),
                    }))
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
                Some(json!({ "ok": true }))
            }
            "runtime.uninstallHelper" => Some(json!({
                "ok": false,
                "error": "Helper uninstall is not implemented for this runtime."
            })),
            _ => None,
        }
    }

    pub(crate) async fn handle_memcode_action(
        &self,
        action_id: &str,
        payload: Option<&Value>,
    ) -> Option<Value> {
        match action_id {
            "memcode.getAuthStatus" => {
                let base_url = self.load_memcode_base_url();
                let auth = self
                    .mcp
                    .get()
                    .map(|m| {
                        m.get_managed_server_auth_status(MEMCODE_PLUGIN_ID, "memcode-connection")
                    })
                    .unwrap_or_else(
                        || json!({ "state": "none", "authenticated": false, "mode": "interactive" }),
                    );
                Some(json!({
                    "ok": true,
                    "data": {
                        "serverId": "memcode-connection",
                        "baseUrl": base_url,
                        "auth": auth,
                    },
                    "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                }))
            }
            "memcode.startAuth" => {
                let Some(mcp) = self.mcp.get() else {
                    return Some(json!({ "ok": false, "error": "MCP service unavailable" }));
                };
                self.register_plugin_mcp_servers(MEMCODE_PLUGIN_ID);
                let out = match mcp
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
                };
                Some(out)
            }
            "memcode.completeAuth" => {
                let cb = payload
                    .and_then(|p| p.get("callbackUrl").and_then(Value::as_str))
                    .unwrap_or("");
                let Some(mcp) = self.mcp.get() else {
                    return Some(json!({ "ok": false, "error": "MCP service unavailable" }));
                };
                let out = match mcp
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
                };
                Some(out)
            }
            "memcode.logout" => {
                let auth = match self.mcp.get() {
                    Some(mcp) => {
                        mcp.logout_managed_server_auth(MEMCODE_PLUGIN_ID, "memcode-connection")
                            .await
                    }
                    None => json!({ "state": "none", "authenticated": false }),
                };
                Some(json!({
                    "ok": true,
                    "data": { "serverId": "memcode-connection", "baseUrl": self.load_memcode_base_url(), "auth": auth },
                    "status": self.build_plugin_list_item(MEMCODE_PLUGIN_ID),
                }))
            }
            _ => None,
        }
    }

    pub(crate) async fn handle_feishu_config_set(
        &self,
        rec: &PluginRecord,
        payload: Option<&Value>,
    ) -> Value {
        let val = payload.cloned().unwrap_or_else(|| json!({}));
        let (prev_brand, prev_app_id, prev_secret, prev_preset) = self.load_feishu_config_raw();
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
        sync_feishu_config_file(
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
        json!({
            "ok": true,
            "data": {
                "brand": brand,
                "appId": app_id,
                "hasAppSecret": !effective_secret.is_empty(),
                "toolPreset": tool_preset,
                "preset": tool_preset,
            },
            "status": self.build_plugin_list_item(FEISHU_PLUGIN_ID),
        })
    }
}
