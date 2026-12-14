#[cfg(target_os = "macos")]
use super::{
    Chat, ChatResult, DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT, DeepChatInputMetadata, Method,
    Runtime, check_image_context, configurable_static_provider, desktop_mcp_catalog,
    is_non_chat_media_model, provider_auth_json,
};
#[cfg(not(target_os = "macos"))]
use super::{Chat, ChatResult};
#[cfg(target_os = "macos")]
use dim_agent_types::{
    CatalogCapabilities, EventKind, ExtensionEvent, FinishReason, InputMessageData, MessagePart,
    ModelContentData, ModelOutputEndData, ModelOutputOutcome, ModelStartData,
};
#[cfg(target_os = "macos")]
use dim_app_server::{
    model_catalog::{ModelEntry, ModelStatus},
    provider::{CreateProvider, ManagementProvider, ProviderPatch},
    storage::{Title, TitleSource},
};
#[cfg(target_os = "macos")]
use rusqlite::{Connection, OpenFlags};
#[cfg(target_os = "macos")]
use serde::{Deserialize, Serialize};
#[cfg(target_os = "macos")]
use serde_json::{Value, json};
#[cfg(target_os = "macos")]
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[cfg(not(target_os = "macos"))]
pub(super) async fn import_electron_data(
    _chat: &Chat,
    _source_dir: String,
    _include_providers: bool,
    _include_mcp: bool,
    _include_agents: bool,
    _include_sessions: bool,
    _max_sessions: Option<u32>,
    _cancel: &CancellationToken,
) -> ChatResult {
    Err("Electron data import is currently supported on macOS.")
}

#[cfg(target_os = "macos")]
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportState {
    #[serde(default)]
    providers: BTreeMap<String, String>,
    #[serde(default)]
    agents: BTreeMap<String, String>,
    #[serde(default)]
    sessions: BTreeMap<String, String>,
}

#[cfg(target_os = "macos")]
struct ElectronModelMeta {
    model_id: String,
    display_name: String,
    context_window: Option<u64>,
    max_output_tokens: Option<u64>,
    vision: bool,
    tool_calling: bool,
    reasoning: bool,
    enabled: bool,
}

#[cfg(target_os = "macos")]
struct ElectronProvider {
    id: String,
    name: String,
    api_type: String,
    api_key: String,
    base_url: String,
    custom: bool,
    models: Vec<ElectronModelMeta>,
}

#[cfg(target_os = "macos")]
struct ElectronMcp {
    id: String,
    transport: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    url: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    enabled: bool,
}

#[cfg(target_os = "macos")]
struct ElectronAgent {
    id: String,
    name: String,
    description: String,
    system_prompt: String,
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
struct ElectronToolCall {
    id: String,
    name: String,
    is_error: bool,
}

#[cfg(target_os = "macos")]
struct ElectronMessage {
    role: String,
    thinking: Option<String>,
    text: String,
    tool_calls: Vec<ElectronToolCall>,
    created_at: u64,
}

#[cfg(target_os = "macos")]
struct ElectronSession {
    id: String,
    agent_id: String,
    title: String,
    project_dir: Option<String>,
    provider_id: Option<String>,
    model_id: Option<String>,
    updated_at: u64,
    messages: Vec<ElectronMessage>,
}

#[cfg(target_os = "macos")]
struct ElectronSnapshot {
    providers: Vec<ElectronProvider>,
    mcp_servers: Vec<ElectronMcp>,
    agents: Vec<ElectronAgent>,
    sessions: Vec<ElectronSession>,
    workspaces: Vec<String>,
}

#[cfg(target_os = "macos")]
struct TempSnapshotDir(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for TempSnapshotDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "macos")]
fn percent_encode_uri_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn open_electron_db_readonly(
    source_dir: &Path,
) -> Result<(Connection, Option<TempSnapshotDir>), &'static str> {
    if !source_dir.is_absolute() || !source_dir.is_dir() {
        return Err("Choose a valid local DeepChat data directory.");
    }
    let security_path = source_dir.join("database-security.json");
    if security_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&security_path) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                if parsed["metadata"]["enabled"].as_bool() == Some(true) {
                    return Err(
                        "Electron DeepChat database encryption is enabled. Disable encryption in Electron DeepChat before importing.",
                    );
                }
            }
        }
    }

    let db_path = source_dir.join("app_db").join("agent.db");
    let meta = fs::symlink_metadata(&db_path)
        .map_err(|_| "Could not find app_db/agent.db in the selected DeepChat folder.")?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > 2 * 1024 * 1024 * 1024 {
        return Err("The Electron DeepChat agent.db file is missing or invalid.");
    }

    let wal = PathBuf::from(format!("{}-wal", db_path.display()));
    let shm = PathBuf::from(format!("{}-shm", db_path.display()));
    let has_sidecars = wal.exists() || shm.exists();

    let (target_db, temp_guard, immutable) = if has_sidecars {
        let dir = PathBuf::from(format!(
            "/private/tmp/deepchat-electron-import-{}",
            uuid::Uuid::new_v4()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| "Could not create a temporary snapshot directory.")?;
        let guard = TempSnapshotDir(dir.clone());
        let copy_db = dir.join("agent.db");
        fs::copy(&db_path, &copy_db)
            .map_err(|_| "Could not snapshot Electron agent.db for read-only import.")?;
        if wal.exists() {
            let _ = fs::copy(&wal, dir.join("agent.db-wal"));
        }
        if shm.exists() {
            let _ = fs::copy(&shm, dir.join("agent.db-shm"));
        }
        (copy_db, Some(guard), false)
    } else {
        (db_path, None, true)
    };

    let uri = if immutable {
        format!(
            "file:{}?mode=ro&immutable=1",
            percent_encode_uri_path(&target_db.to_string_lossy())
        )
    } else {
        format!(
            "file:{}?mode=ro",
            percent_encode_uri_path(&target_db.to_string_lossy())
        )
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(&uri, flags)
        .map_err(|_| "Could not open Electron agent.db in read-only mode.")?;
    conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")
        .map_err(|_| "Could not initialize read-only SQLite session.")?;
    Ok((conn, temp_guard))
}

#[cfg(target_os = "macos")]
fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [name],
        |_| Ok(()),
    )
    .is_ok()
}

#[cfg(target_os = "macos")]
fn read_electron_snapshot(
    source_dir: PathBuf,
    include_providers: bool,
    include_mcp: bool,
    include_agents: bool,
    include_sessions: bool,
    max_sessions: usize,
) -> Result<ElectronSnapshot, &'static str> {
    let (conn, _guard) = open_electron_db_readonly(&source_dir)?;

    let mut providers = Vec::new();
    if include_providers && table_exists(&conn, "providers") {
        // (display_name, context_window, max_output_tokens, vision, tool_calling, reasoning)
        let mut model_meta_by_key: BTreeMap<
            (String, String),
            (String, Option<u64>, Option<u64>, bool, bool, bool),
        > = BTreeMap::new();
        if table_exists(&conn, "provider_models") {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT provider_id, model_id, name, model_json FROM provider_models",
            ) {
                if let Ok(rows) = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    ))
                }) {
                    for row in rows.flatten() {
                        let (pid, mid, name, raw_json) = row;
                        let parsed = serde_json::from_str::<Value>(&raw_json).ok();
                        let cfg = parsed
                            .as_ref()
                            .and_then(|v| v.get("config"))
                            .or(parsed.as_ref());
                        let ctx = cfg
                            .and_then(|v| {
                                v.get("contextLength")
                                    .or_else(|| v.get("contextWindow"))
                                    .and_then(Value::as_u64)
                            })
                            .filter(|c| *c > 0);
                        let max_out = cfg
                            .and_then(|v| {
                                v.get("maxTokens")
                                    .or_else(|| v.get("maxOutputTokens"))
                                    .and_then(Value::as_u64)
                            })
                            .filter(|m| *m > 0);
                        let vision = cfg
                            .and_then(|v| v.get("vision").and_then(Value::as_bool))
                            .unwrap_or(false);
                        let tools = cfg
                            .and_then(|v| {
                                v.get("functionCall")
                                    .or_else(|| v.get("toolCalling"))
                                    .and_then(Value::as_bool)
                            })
                            .unwrap_or(true);
                        let reasoning = cfg
                            .and_then(|v| {
                                v.get("reasoning").and_then(|r| {
                                    r.as_bool()
                                        .or_else(|| r.get("supported").and_then(Value::as_bool))
                                })
                            })
                            .unwrap_or(false);
                        let label = if name.trim().is_empty() {
                            mid.clone()
                        } else {
                            name
                        };
                        model_meta_by_key
                            .insert((pid, mid), (label, ctx, max_out, vision, tools, reasoning));
                    }
                }
            }
        }
        if table_exists(&conn, "model_configs") {
            if let Ok(mut stmt) =
                conn.prepare("SELECT provider_id, model_id, config_json FROM model_configs")
            {
                if let Ok(rows) = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    ))
                }) {
                    for (pid, mid, raw_json) in rows.flatten() {
                        if let Ok(v) = serde_json::from_str::<Value>(&raw_json) {
                            // Electron stores fields under `config` (or at top-level in older versions).
                            let cfg = v.get("config").unwrap_or(&v);
                            let entry = model_meta_by_key
                                .entry((pid, mid.clone()))
                                .or_insert((mid, None, None, false, true, false));
                            if let Some(ctx) = cfg
                                .get("contextLength")
                                .or_else(|| cfg.get("contextWindow"))
                                .and_then(Value::as_u64)
                                .filter(|c| *c > 0)
                            {
                                entry.1 = Some(ctx);
                            }
                            if let Some(max_out) = cfg
                                .get("maxTokens")
                                .or_else(|| cfg.get("maxOutputTokens"))
                                .and_then(Value::as_u64)
                                .filter(|m| *m > 0)
                            {
                                entry.2 = Some(max_out);
                            }
                            if let Some(vision) = cfg.get("vision").and_then(Value::as_bool) {
                                entry.3 = vision;
                            }
                            if let Some(tools) = cfg
                                .get("functionCall")
                                .or_else(|| cfg.get("toolCalling"))
                                .and_then(Value::as_bool)
                            {
                                entry.4 = tools;
                            }
                            if let Some(reasoning) = cfg.get("reasoning").and_then(|r| {
                                r.as_bool()
                                    .or_else(|| r.get("supported").and_then(Value::as_bool))
                            }) {
                                entry.5 = reasoning;
                            }
                        }
                    }
                }
            }
        }

        let mut enabled_by_provider: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // Build canonical (dot -> dash, lowercased) lookup from provider_models so legacy
        // Electron model_status entries (which replaced '.' with '-') resolve to real model IDs.
        let mut canonical_provider_model: BTreeMap<(String, String), String> = BTreeMap::new();
        for (pid, mid) in model_meta_by_key.keys() {
            canonical_provider_model
                .entry((pid.clone(), canonical_model_key(mid)))
                .or_insert_with(|| mid.clone());
        }
        if table_exists(&conn, "model_status") {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT provider_id, model_id FROM model_status WHERE enabled = 1 ORDER BY updated_at DESC",
            ) {
                if let Ok(rows) = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                }) {
                    for (pid, raw_mid) in rows.flatten() {
                        let resolved = if model_meta_by_key.contains_key(&(pid.clone(), raw_mid.clone())) {
                            raw_mid
                        } else {
                            canonical_provider_model
                                .get(&(pid.clone(), canonical_model_key(&raw_mid)))
                                .cloned()
                                .unwrap_or(raw_mid)
                        };
                        if is_non_chat_media_model(&resolved) {
                            continue;
                        }
                        let list = enabled_by_provider.entry(pid).or_default();
                        if !list.contains(&resolved) {
                            list.push(resolved);
                        }
                    }
                }
            }
        }

        let mut stmt = conn
            .prepare(
                "SELECT id, name, api_type, api_key, base_url, custom FROM providers WHERE enabled = 1 ORDER BY sort_order ASC, updated_at DESC",
            )
            .map_err(|_| "Could not read providers from Electron agent.db.")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    row.get::<_, i64>(5).unwrap_or(0) != 0,
                ))
            })
            .map_err(|_| "Could not query providers from Electron agent.db.")?;

        for row in rows.flatten() {
            let (id, name, api_type, api_key, base_url, custom) = row;
            if id == "acp" || api_type == "acp" {
                continue;
            }
            let enabled_ids = enabled_by_provider.remove(&id).unwrap_or_default();
            let mut models = Vec::new();
            let mut seen = BTreeSet::new();
            for mid in enabled_ids {
                if !seen.insert(mid.clone()) {
                    continue;
                }
                let meta = model_meta_by_key.get(&(id.clone(), mid.clone()));
                models.push(ElectronModelMeta {
                    model_id: mid.clone(),
                    display_name: meta.map(|m| m.0.clone()).unwrap_or_else(|| mid.clone()),
                    context_window: meta.and_then(|m| m.1),
                    max_output_tokens: meta.and_then(|m| m.2),
                    vision: meta.map(|m| m.3).unwrap_or(false),
                    tool_calling: meta.map(|m| m.4).unwrap_or(true),
                    reasoning: meta.map(|m| m.5).unwrap_or(false),
                    enabled: true,
                });
            }
            if models.is_empty() {
                for ((pid, mid), (label, ctx, max_out, vision, tools, reasoning)) in
                    &model_meta_by_key
                {
                    if pid == &id && !is_non_chat_media_model(mid) && seen.insert(mid.clone()) {
                        models.push(ElectronModelMeta {
                            model_id: mid.clone(),
                            display_name: label.clone(),
                            context_window: *ctx,
                            max_output_tokens: *max_out,
                            vision: *vision,
                            tool_calling: *tools,
                            reasoning: *reasoning,
                            enabled: false,
                        });
                        if models.len() >= 10 {
                            break;
                        }
                    }
                }
            }
            providers.push(ElectronProvider {
                id,
                name,
                api_type,
                api_key,
                base_url,
                custom,
                models,
            });
        }
    }

    let mut mcp_servers = Vec::new();
    if include_mcp && table_exists(&conn, "mcp_servers") {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT name, config_json FROM mcp_servers ORDER BY sort_order ASC, name ASC",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            }) {
                for (name, cfg_raw) in rows.flatten() {
                    let Ok(cfg) = serde_json::from_str::<Value>(&cfg_raw) else {
                        continue;
                    };
                    let transport = cfg["type"]
                        .as_str()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    if !matches!(transport.as_str(), "stdio" | "http" | "sse") {
                        continue;
                    }
                    let enabled = cfg["enabled"].as_bool().unwrap_or(false)
                        && !cfg["disable"].as_bool().unwrap_or(false);
                    let command = cfg["command"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let args = cfg["args"].as_array().map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    });
                    let env = cfg["env"].as_object().map(|obj| {
                        obj.iter()
                            .filter_map(|(k, v)| {
                                v.as_str().map(|s| (k.clone(), s.to_owned()))
                            })
                            .collect::<BTreeMap<_, _>>()
                    });
                    let url = cfg["baseUrl"]
                        .as_str()
                        .or_else(|| cfg["url"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let headers = cfg["customHeaders"]
                        .as_object()
                        .or_else(|| cfg["headers"].as_object())
                        .map(|obj| {
                            obj.iter()
                                .filter_map(|(k, v)| {
                                    v.as_str().map(|s| (k.clone(), s.to_owned()))
                                })
                                .collect::<BTreeMap<_, _>>()
                        });
                    mcp_servers.push(ElectronMcp {
                        id: name,
                        transport,
                        command,
                        args,
                        env,
                        url,
                        headers,
                        enabled,
                    });
                }
            }
        }
    }

    let mut agents = Vec::new();
    if include_agents && table_exists(&conn, "agents") {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, name, description, config_json FROM agents WHERE agent_type = 'deepchat' AND id != 'deepchat' AND enabled = 1 ORDER BY created_at ASC",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                ))
            }) {
                for (id, name, description, cfg_raw) in rows.flatten() {
                    let system_prompt = serde_json::from_str::<Value>(&cfg_raw)
                        .ok()
                        .and_then(|v| v["systemPrompt"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                    agents.push(ElectronAgent {
                        id,
                        name,
                        description,
                        system_prompt,
                    });
                }
            }
        }
    }

    let mut sessions = Vec::new();
    if include_sessions
        && max_sessions > 0
        && table_exists(&conn, "new_sessions")
        && table_exists(&conn, "deepchat_messages")
    {
        let has_ds = table_exists(&conn, "deepchat_sessions");
        let has_user_tbl = table_exists(&conn, "deepchat_user_messages");
        let has_blocks_tbl = table_exists(&conn, "deepchat_assistant_blocks");
        let sql = if has_ds {
            "SELECT ns.id, ns.agent_id, ns.title, ns.project_dir, ds.provider_id, ds.model_id, ns.updated_at \
             FROM new_sessions ns \
             LEFT JOIN deepchat_sessions ds ON ds.id = ns.id \
             WHERE EXISTS (SELECT 1 FROM deepchat_messages m WHERE m.session_id = ns.id) \
             ORDER BY ns.updated_at DESC LIMIT ?1"
        } else {
            "SELECT ns.id, ns.agent_id, ns.title, ns.project_dir, NULL, NULL, ns.updated_at \
             FROM new_sessions ns \
             WHERE EXISTS (SELECT 1 FROM deepchat_messages m WHERE m.session_id = ns.id) \
             ORDER BY ns.updated_at DESC LIMIT ?1"
        };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let mut raw_sessions = Vec::new();
            if let Ok(rows) = stmt.query_map([max_sessions as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?
                        .unwrap_or_else(|| "deepchat".into()),
                    row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, i64>(6).unwrap_or(0).max(0) as u64,
                ))
            }) {
                for row in rows.flatten() {
                    raw_sessions.push(row);
                }
            }
            // Reverse so we import oldest -> newest among the top N, placing newest at top of sidebar.
            raw_sessions.reverse();

            for (sid, agent_id, title, project_dir, provider_id, model_id, updated_at) in
                raw_sessions
            {
                let messages =
                    read_session_messages(&conn, &sid, has_user_tbl, has_blocks_tbl);
                if messages.is_empty() {
                    continue;
                }
                sessions.push(ElectronSession {
                    id: sid,
                    agent_id,
                    title,
                    project_dir,
                    provider_id,
                    model_id,
                    updated_at,
                    messages,
                });
            }
        }
    }

    let mut workspaces = Vec::new();
    if table_exists(&conn, "new_projects") {
        if let Ok(mut stmt) =
            conn.prepare("SELECT path FROM new_projects ORDER BY last_accessed_at DESC")
        {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                for path in rows.flatten() {
                    if Path::new(&path).is_dir() && !workspaces.contains(&path) {
                        workspaces.push(path);
                    }
                }
            }
        }
    }

    Ok(ElectronSnapshot {
        providers,
        mcp_servers,
        agents,
        sessions,
        workspaces,
    })
}

#[cfg(target_os = "macos")]
fn read_session_messages(
    conn: &Connection,
    session_id: &str,
    has_user_tbl: bool,
    has_blocks_tbl: bool,
) -> Vec<ElectronMessage> {
    let mut out = Vec::new();
    let Ok(mut msg_stmt) = conn.prepare(
        "SELECT id, role, content, created_at FROM deepchat_messages WHERE session_id = ?1 ORDER BY order_seq ASC, created_at ASC",
    ) else {
        return out;
    };
    let Ok(rows) = msg_stmt.query_map([session_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?.unwrap_or_default(),
            row.get::<_, i64>(3).unwrap_or(0).max(0) as u64,
        ))
    }) else {
        return out;
    };
    for (mid, role, raw_content, created_at) in rows.flatten() {
        if role == "user" {
            let mut text = if has_user_tbl {
                conn.query_row(
                    "SELECT text FROM deepchat_user_messages WHERE message_id = ?1 LIMIT 1",
                    [&mid],
                    |row| row.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten()
                .unwrap_or_default()
            } else {
                String::new()
            };
            if text.trim().is_empty() {
                text = extract_user_fallback(&raw_content);
            }
            let text = truncate_utf8(&text, 30 * 1024);
            if !text.trim().is_empty() {
                out.push(ElectronMessage {
                    role: "user".into(),
                    thinking: None,
                    text,
                    tool_calls: Vec::new(),
                    created_at,
                });
            }
        } else if role == "assistant" {
            let mut reasoning_parts = Vec::new();
            let mut content_parts = Vec::new();
            let mut error_parts = Vec::new();
            let mut tool_calls = Vec::new();

            if has_blocks_tbl {
                if let Ok(mut bstmt) = conn.prepare(
                    "SELECT block_type, status, text_content, tool_call_id, tool_name \
                     FROM deepchat_assistant_blocks WHERE message_id = ?1 ORDER BY block_index ASC",
                ) {
                    if let Ok(brows) = bstmt.query_map([&mid], |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                            row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        ))
                    }) {
                        for (btype, status, text_content, call_id, tool_name) in brows.flatten() {
                            match btype.as_str() {
                                "reasoning_content" => {
                                    if !text_content.trim().is_empty() {
                                        reasoning_parts.push(text_content);
                                    }
                                }
                                "content" => {
                                    if !text_content.trim().is_empty() {
                                        content_parts.push(text_content);
                                    }
                                }
                                "error" => {
                                    if !text_content.trim().is_empty() {
                                        error_parts.push(text_content);
                                    }
                                }
                                "tool_call" => {
                                    if !tool_name.trim().is_empty() && tool_calls.len() < 16 {
                                        let cid = if call_id.trim().is_empty() {
                                            format!("call-{}", tool_calls.len() + 1)
                                        } else {
                                            call_id
                                        };
                                        tool_calls.push(ElectronToolCall {
                                            id: cid,
                                            name: tool_name,
                                            is_error: status == "error",
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }

            if reasoning_parts.is_empty() && content_parts.is_empty() && error_parts.is_empty() {
                let (fb_reason, fb_content) = extract_assistant_fallback(&raw_content);
                if !fb_reason.is_empty() {
                    reasoning_parts.push(fb_reason);
                }
                if !fb_content.is_empty() {
                    content_parts.push(fb_content);
                }
            }

            let thinking = if !reasoning_parts.is_empty() {
                let joined = truncate_utf8(&reasoning_parts.join("\n\n"), 24 * 1024);
                let trimmed = joined.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            } else {
                None
            };
            let mut assembled = String::new();
            if !content_parts.is_empty() {
                assembled.push_str(&content_parts.join("\n\n"));
            } else if !error_parts.is_empty() {
                assembled.push_str("> ");
                assembled.push_str(&error_parts.join("\n> "));
            }
            let text = truncate_utf8(&assembled, 128 * 1024);
            if thinking.is_some() || !text.trim().is_empty() || !tool_calls.is_empty() {
                out.push(ElectronMessage {
                    role: "assistant".into(),
                    thinking,
                    text,
                    tool_calls,
                    created_at,
                });
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn extract_user_fallback(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if let Some(t) = v.get("text").and_then(Value::as_str) {
            return t.to_owned();
        }
        if let Some(arr) = v.as_array() {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(|item| {
                    item.get("content")
                        .or_else(|| item.get("text"))
                        .and_then(Value::as_str)
                })
                .collect();
            if !parts.is_empty() {
                return parts.join("\n");
            }
        }
    }
    trimmed.to_owned()
}

#[cfg(target_os = "macos")]
fn extract_assistant_fallback(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
        let mut reasons = Vec::new();
        let mut contents = Vec::new();
        for item in &arr {
            let kind = item["type"].as_str().unwrap_or("");
            let text = item["content"].as_str().unwrap_or("");
            if text.trim().is_empty() {
                continue;
            }
            match kind {
                "reasoning_content" => reasons.push(text.to_owned()),
                "content" | "text" => contents.push(text.to_owned()),
                _ => {}
            }
        }
        return (reasons.join("\n\n"), contents.join("\n\n"));
    }
    (String::new(), trimmed.to_owned())
}

#[cfg(target_os = "macos")]
fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

#[cfg(target_os = "macos")]
fn sanitize_single_line(input: &str, max_chars: usize) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

#[cfg(target_os = "macos")]
fn canonical_model_key(id: &str) -> String {
    id.trim().to_ascii_lowercase().replace('.', "-")
}

#[cfg(target_os = "macos")]
fn map_builtin_provider_id(electron_id: &str, catalog: &[ManagementProvider]) -> Option<String> {
    if let Some(found) = catalog
        .iter()
        .find(|p| configurable_static_provider(p) && p.provider_id == electron_id)
    {
        return Some(found.provider_id.clone());
    }
    let alias = match electron_id {
        "grok" => Some("xai"),
        "stepfun-step-plan" => Some("step-plan"),
        "gemini" => Some("google"),
        "doubao" => Some("volcengine"),
        "dashscope" => Some("alibaba"),
        _ => None,
    }?;
    catalog
        .iter()
        .find(|p| configurable_static_provider(p) && p.provider_id == alias)
        .map(|p| p.provider_id.clone())
}

#[cfg(target_os = "macos")]
fn map_electron_driver(api_type: &str) -> Option<&'static str> {
    match api_type.trim().to_ascii_lowercase().as_str() {
        "openai-completions" | "openai-compatible" | "openai" | "new-api" | "ollama"
        | "lmstudio" | "silicon" | "groq" | "together" | "openrouter" | "kimi" | "stepfun"
        | "moonshot" | "dashscope" | "doubao" | "zhipu" | "qwen" | "jev" => {
            Some("openai-compatible")
        }
        "zenmux" => Some("zenmux"),
        "openai-responses" => Some("openai-responses"),
        "anthropic" => Some("anthropic"),
        "gemini" | "google" | "vertex" => Some("gemini"),
        "deepseek" => Some("deepseek"),
        "xai" | "grok" => Some("xai"),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn clean_http_url(raw: &str) -> Option<(String, bool)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let url = url::Url::parse(trimmed).ok()?;
    if trimmed.len() > 2048
        || !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    Some((trimmed.to_owned(), url.scheme() == "https" || loopback))
}

#[cfg(target_os = "macos")]
fn build_model_entry(meta: &ElectronModelMeta) -> ModelEntry {
    let mut window = meta.context_window.unwrap_or(if meta.vision {
        128_000
    } else {
        128_000
    });
    if window < DEFAULT_CONTEXT_WINDOW {
        window = DEFAULT_CONTEXT_WINDOW;
    }
    let max_output = meta
        .max_output_tokens
        .unwrap_or(16_384)
        .clamp(4_096, 65_536)
        .min((window / 2).max(DEFAULT_MAX_OUTPUT));
    if meta.vision && check_image_context(Some(window), Some(max_output)).is_err() {
        window = window.max(128_000);
    }
    let capabilities = CatalogCapabilities {
        tool_calling: meta.tool_calling,
        structured_output: true,
        vision: meta.vision,
        reasoning: meta.reasoning,
        ..CatalogCapabilities::with_limits(window, max_output)
    };
    ModelEntry {
        model_id: meta.model_id.clone(),
        display_name: meta.display_name.clone(),
        status: ModelStatus::Active,
        capabilities,
        model_guide_prompt: None,
        metadata: None,
    }
}

#[cfg(target_os = "macos")]
fn state_file_path(chat: &Chat) -> PathBuf {
    chat.product_home.join("electron-import-state.json")
}

#[cfg(target_os = "macos")]
fn load_import_state(chat: &Chat) -> ImportState {
    let path = state_file_path(chat);
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn save_import_state(chat: &Chat, state: &ImportState) {
    let path = state_file_path(chat);
    let tmp = chat
        .product_home
        .join(format!(".electron-import-state-{}.tmp", uuid::Uuid::new_v4()));
    if let Ok(bytes) = serde_json::to_vec_pretty(state) {
        if let Ok(mut file) = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            use std::io::Write;
            if file.write_all(&bytes).is_ok() && file.sync_all().is_ok() {
                let _ = fs::rename(&tmp, &path);
                return;
            }
        }
        let _ = fs::remove_file(&tmp);
    }
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
pub(super) async fn import_electron_data(
    chat: &Chat,
    source_dir: String,
    include_providers: bool,
    include_mcp: bool,
    include_agents: bool,
    include_sessions: bool,
    max_sessions: Option<u32>,
    cancel: &CancellationToken,
) -> ChatResult {
    let max_sessions = max_sessions.unwrap_or(60).min(200) as usize;
    let source_path = PathBuf::from(source_dir.trim());
    let snapshot = tokio::task::spawn_blocking(move || {
        read_electron_snapshot(
            source_path,
            include_providers,
            include_mcp,
            include_agents,
            include_sessions,
            max_sessions,
        )
    })
    .await
    .map_err(|_| "Background Electron import task failed.")??;

    let mut state = load_import_state(chat);
    let mut providers_imported: u64 = 0;
    let mut models_imported: u64 = 0;
    let mut mcp_imported: u64 = 0;
    let mut agents_imported: u64 = 0;
    let mut sessions_imported: u64 = 0;
    let mut messages_imported: u64 = 0;
    let mut skipped_notes: Vec<String> = Vec::new();

    // 1. Providers & Models
    if include_providers {
        if let Ok(view) = chat.providers.management(None, cancel).await {
            let catalog = view.providers;
            for ep in &snapshot.providers {
                let api_key = ep.api_key.trim();
                let valid_key = !api_key.is_empty()
                    && api_key.len() <= 8192
                    && !api_key.contains(['\r', '\n']);
                let cleaned_url = clean_http_url(&ep.base_url);

                if !ep.custom {
                    if let Some(native_pid) = map_builtin_provider_id(&ep.id, &catalog) {
                        let Some(current) = catalog.iter().find(|p| p.provider_id == native_pid)
                        else {
                            continue;
                        };
                        let requires_key = current.connection.as_ref().is_some_and(|c| {
                            !matches!(c.auth, dim_app_server::provider::StaticAuth::Anonymous)
                        });
                        if requires_key && !valid_key {
                            skipped_notes.push(format!(
                                "{} (no static API key)",
                                if ep.name.is_empty() { &ep.id } else { &ep.name }
                            ));
                            continue;
                        }
                        let mut patch = json!({ "enabled": true });
                        if let Some((ref u, safe_for_key)) = cleaned_url {
                            if !valid_key || safe_for_key {
                                patch["baseUrl"] = json!(u);
                            }
                        }
                        if valid_key && requires_key {
                            patch["credential"] = json!({ "action": "set", "value": api_key });
                        }
                        let Ok(parsed_patch) = serde_json::from_value::<ProviderPatch>(patch)
                        else {
                            continue;
                        };
                        let Some(ver) = current.version else {
                            continue;
                        };
                        if let Ok(mut updated) = chat
                            .providers
                            .update(native_pid.clone(), ver, parsed_patch, cancel)
                            .await
                        {
                            // Reconcile enabled Electron models against dim's bundled models using
                            // exact match first, then dot/dash canonical match, creating user models
                            // only for genuinely new IDs.
                            let mut existing_exact: BTreeSet<String> = BTreeSet::new();
                            let mut existing_canonical: BTreeMap<String, String> = BTreeMap::new();
                            for m in updated.models.iter().flatten() {
                                if m.unavailable_reason.is_none()
                                    && !is_non_chat_media_model(&m.model.model_id)
                                {
                                    existing_exact.insert(m.model.model_id.clone());
                                    existing_canonical
                                        .entry(canonical_model_key(&m.model.model_id))
                                        .or_insert_with(|| m.model.model_id.clone());
                                }
                            }
                            let enabled_electron_models: Vec<&ElectronModelMeta> = ep
                                .models
                                .iter()
                                .filter(|m| m.enabled && !is_non_chat_media_model(&m.model_id))
                                .collect();
                            let mut desired_ids: Vec<String> = Vec::new();
                            for m in &enabled_electron_models {
                                if existing_exact.contains(&m.model_id) {
                                    if !desired_ids.contains(&m.model_id) {
                                        desired_ids.push(m.model_id.clone());
                                    }
                                    continue;
                                }
                                if let Some(matched) =
                                    existing_canonical.get(&canonical_model_key(&m.model_id))
                                {
                                    if !desired_ids.contains(matched) {
                                        desired_ids.push(matched.clone());
                                    }
                                    continue;
                                }
                                if let Some(v) = updated.version {
                                    let entry = build_model_entry(m);
                                    if chat
                                        .providers
                                        .create_model(native_pid.clone(), v, entry, cancel)
                                        .await
                                        .is_ok()
                                    {
                                        existing_exact.insert(m.model_id.clone());
                                        existing_canonical.insert(
                                            canonical_model_key(&m.model_id),
                                            m.model_id.clone(),
                                        );
                                        if !desired_ids.contains(&m.model_id) {
                                            desired_ids.push(m.model_id.clone());
                                        }
                                        if let Ok(refreshed) = chat
                                            .providers
                                            .management(Some(native_pid.clone()), cancel)
                                            .await
                                        {
                                            if let Some(p) = refreshed
                                                .providers
                                                .into_iter()
                                                .find(|p| p.provider_id == native_pid)
                                            {
                                                updated = p;
                                            }
                                        }
                                    }
                                }
                            }
                            if !desired_ids.is_empty() {
                                if let Some(v) = updated.version {
                                    if let Ok(final_p) = chat
                                        .providers
                                        .set_enabled_models(
                                            native_pid.clone(),
                                            v,
                                            desired_ids.clone(),
                                            cancel,
                                        )
                                        .await
                                    {
                                        models_imported += final_p.models.len() as u64;
                                    }
                                }
                            } else {
                                models_imported += updated
                                    .models
                                    .iter()
                                    .flatten()
                                    .filter(|m| m.enabled && m.unavailable_reason.is_none())
                                    .count() as u64;
                            }
                            state.providers.insert(ep.id.clone(), native_pid);
                            providers_imported += 1;
                            continue;
                        }
                    }
                }

                // Custom or unmapped provider
                let Some(driver) = map_electron_driver(&ep.api_type) else {
                    skipped_notes.push(format!(
                        "{} (unsupported protocol: {})",
                        if ep.name.is_empty() { &ep.id } else { &ep.name },
                        ep.api_type
                    ));
                    continue;
                };
                let Some((base_url, safe_for_key)) = cleaned_url else {
                    skipped_notes.push(format!(
                        "{} (missing valid base URL)",
                        if ep.name.is_empty() { &ep.id } else { &ep.name }
                    ));
                    continue;
                };
                if valid_key && !safe_for_key {
                    skipped_notes.push(format!(
                        "{} (HTTP base URL requires localhost for API keys)",
                        if ep.name.is_empty() { &ep.id } else { &ep.name }
                    ));
                    continue;
                }

                let target_models: Vec<ModelEntry> = {
                    let chosen: Vec<&ElectronModelMeta> = {
                        let enabled: Vec<_> = ep.models.iter().filter(|m| m.enabled).collect();
                        if !enabled.is_empty() {
                            enabled
                        } else {
                            ep.models.iter().take(5).collect()
                        }
                    };
                    chosen.into_iter().map(build_model_entry).collect()
                };
                if target_models.is_empty() {
                    skipped_notes.push(format!(
                        "{} (no models configured)",
                        if ep.name.is_empty() { &ep.id } else { &ep.name }
                    ));
                    continue;
                }

                let display_name = {
                    let s = sanitize_single_line(&ep.name, 128);
                    if s.is_empty() {
                        ep.id.clone()
                    } else {
                        s
                    }
                };
                // Check if already mapped or custom provider with same displayName exists
                let existing_id = state
                    .providers
                    .get(&ep.id)
                    .cloned()
                    .filter(|nid| catalog.iter().any(|p| p.provider_id == *nid))
                    .or_else(|| {
                        catalog
                            .iter()
                            .find(|p| p.source == "custom" && p.display_name == display_name)
                            .map(|p| p.provider_id.clone())
                    });

                if let Some(native_pid) = existing_id {
                    if let Ok(refreshed) =
                        chat.providers.management(Some(native_pid.clone()), cancel).await
                    {
                        if let Some(current) = refreshed
                            .providers
                            .into_iter()
                            .find(|p| p.provider_id == native_pid)
                        {
                            let mut patch = json!({
                                "displayName": display_name,
                                "baseUrl": base_url,
                                "enabled": true
                            });
                            if valid_key {
                                patch["credential"] =
                                    json!({ "action": "set", "value": api_key });
                            }
                            if let (Ok(parsed), Some(ver)) =
                                (serde_json::from_value::<ProviderPatch>(patch), current.version)
                            {
                                let _ = chat
                                    .providers
                                    .update(native_pid.clone(), ver, parsed, cancel)
                                    .await;
                            }
                            state.providers.insert(ep.id.clone(), native_pid);
                            providers_imported += 1;
                            models_imported += target_models.len() as u64;
                        }
                    }
                } else {
                    let native_pid = uuid::Uuid::new_v4().to_string();
                    let auth = provider_auth_json(driver, valid_key);
                    let mut connection = json!({
                        "driverKind": driver,
                        "baseUrl": base_url,
                        "auth": auth,
                    });
                    if valid_key {
                        connection["credential"] = json!({ "action": "set", "value": api_key });
                    }
                    let Ok(input) = serde_json::from_value::<CreateProvider>(json!({
                        "providerId": native_pid,
                        "displayName": display_name,
                        "enabled": true,
                        "connection": connection,
                        "models": target_models,
                    })) else {
                        continue;
                    };
                    if let Ok(created) = chat.providers.create(input, cancel).await {
                        let count = created
                            .models
                            .iter()
                            .flatten()
                            .filter(|m| m.enabled)
                            .count() as u64;
                        state.providers.insert(ep.id.clone(), native_pid);
                        providers_imported += 1;
                        models_imported += count;
                    }
                }
            }
        }
    }

    // 2. MCP Servers
    if include_mcp {
        for server in &snapshot.mcp_servers {
            let clean_id = sanitize_single_line(&server.id.replace(':', "-"), 128);
            if clean_id.is_empty() {
                continue;
            }
            if desktop_mcp_catalog::save(
                &chat.settings,
                clean_id,
                server.transport.clone(),
                server.command.clone(),
                server.args.clone(),
                server.env.clone(),
                None,
                server.url.clone(),
                server.headers.clone(),
                None,
                server.enabled,
                cancel,
            )
            .await
            .is_ok()
            {
                mcp_imported += 1;
            }
        }
    }

    // 3. Custom DeepChat Agents
    if include_agents {
        let existing_agents = chat.index.list();
        for ea in &snapshot.agents {
            let clean_name = sanitize_single_line(&ea.name, 80);
            if clean_name.is_empty() {
                continue;
            }
            if let Some(mapped_id) = state.agents.get(&ea.id) {
                if existing_agents.iter().any(|a| &a.agent_id == mapped_id) {
                    continue;
                }
            }
            if let Some(by_name) = existing_agents.iter().find(|a| a.name == clean_name) {
                state.agents.insert(ea.id.clone(), by_name.agent_id.clone());
                continue;
            }
            let clean_desc = sanitize_single_line(&ea.description, 256);
            let clean_prompt = truncate_utf8(&ea.system_prompt.replace('\0', ""), 32 * 1024);
            if let Ok(created) = chat
                .create_agent(&clean_name, &clean_desc, &clean_prompt)
                .await
            {
                if let Some(new_id) = created["id"].as_str() {
                    state.agents.insert(ea.id.clone(), new_id.to_owned());
                    agents_imported += 1;
                }
            }
        }
    }

    save_import_state(chat, &state);

    // 4. Historical Sessions & Messages
    if include_sessions && !snapshot.sessions.is_empty() {
        let default_workspace = chat
            .product_home
            .parent()
            .map(|p| p.join("workspace"))
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| chat.product_home.clone());
                let mut selectable_exact: BTreeSet<(String, String)> = BTreeSet::new();
                let mut selectable_canonical: BTreeMap<(String, String), String> = BTreeMap::new();
                if let Ok(view) = chat.providers.management(None, cancel).await {
                    for p in &view.providers {
                        if p.enabled != Some(true) {
                            continue;
                        }
                        for m in p.models.iter().flatten() {
                            if m.enabled
                                && m.unavailable_reason.is_none()
                                && !is_non_chat_media_model(&m.model.model_id)
                            {
                                selectable_exact
                                    .insert((p.provider_id.clone(), m.model.model_id.clone()));
                                selectable_canonical
                                    .entry((
                                        p.provider_id.clone(),
                                        canonical_model_key(&m.model.model_id),
                                    ))
                                    .or_insert_with(|| m.model.model_id.clone());
                            }
                        }
                    }
                }
                // Pick a safe preferred chat model fallback so sessions never default to image models
                let fallback_chat_model: Option<(String, String)> = selectable_exact
                    .iter()
                    .find(|(pid, _)| pid == "minimax" || pid == "deepseek" || pid == "openai" || pid == "anthropic")
                    .or_else(|| selectable_exact.iter().next())
                    .cloned();

        if let Ok(mut runtime) = Runtime::connect(&chat.runtime).await {
            for es in &snapshot.sessions {
                if let Some(existing_sid) = state.sessions.get(&es.id) {
                    if chat.store.session_config_text(existing_sid).await.ok().flatten().is_some() {
                        continue;
                    }
                }
                let agent_id = state
                    .agents
                    .get(&es.agent_id)
                    .filter(|aid| chat.is_public_agent(aid))
                    .map(String::as_str)
                    .unwrap_or_else(|| chat.index.default_agent_id());
                let cwd = es
                    .project_dir
                    .as_deref()
                    .filter(|p| !p.is_empty() && Path::new(p).is_dir())
                    .map(str::to_owned)
                    .unwrap_or_else(|| default_workspace.to_string_lossy().into_owned());

                let mut create_params = json!({
                    "cwd": cwd,
                    "agentId": agent_id,
                    "interactive": true,
                    "permissionPolicy": { "preset": "workspace-write" },
                });
                if let (Some(ep_id), Some(mid)) = (&es.provider_id, &es.model_id) {
                    let mapped_pid = state
                        .providers
                        .get(ep_id)
                        .cloned()
                        .unwrap_or_else(|| ep_id.clone());
                    let resolved_mid = if selectable_exact.contains(&(mapped_pid.clone(), mid.clone())) {
                        Some(mid.clone())
                    } else {
                        selectable_canonical
                            .get(&(mapped_pid.clone(), canonical_model_key(mid)))
                            .cloned()
                    };
                    if let Some(final_mid) = resolved_mid {
                        create_params["model"] = json!({
                            "provider": mapped_pid,
                            "modelId": final_mid,
                        });
                    } else if let Some((ref fp, ref fm)) = fallback_chat_model {
                        create_params["model"] = json!({
                            "provider": fp,
                            "modelId": fm,
                        });
                    }
                } else if let Some((ref fp, ref fm)) = fallback_chat_model {
                    create_params["model"] = json!({
                        "provider": fp,
                        "modelId": fm,
                    });
                }
                let Ok(created) = runtime.call(Method::Create, create_params).await else {
                    continue;
                };
                let Some(native_sid) = created["sessionId"].as_str().map(str::to_owned) else {
                    continue;
                };

                let clean_title = sanitize_single_line(&es.title, 80);
                if !clean_title.is_empty() {
                    if let Ok(meta) = chat.store.metadata(&native_sid).await {
                        let _ = chat
                            .store
                            .set_title(
                                &native_sid,
                                meta.revision,
                                Some(Title {
                                    text: clean_title,
                                    source: TitleSource::Manual,
                                }),
                            )
                            .await;
                    }
                }

                // Append reconstructed timeline events through the live Session Timeline
                // so startup sequences never collide and in-memory state stays synchronized.
                let Some((_, live_session)) = chat.index.session(&native_sid) else {
                    continue;
                };
                let Ok(metadata) = live_session.service::<DeepChatInputMetadata>("main") else {
                    continue;
                };
                let timeline = &metadata.timeline;
                let mut turn_counter: u64 = 0;
                let mut session_msg_count: u64 = 0;
                let mut last_seq: u64 = 0;
                let mut append_failed = false;

                for msg in &es.messages {
                    let ts = if msg.created_at > 0 {
                        msg.created_at
                    } else {
                        es.updated_at.max(1)
                    };
                    if msg.role == "user" {
                        match timeline.append_with_create_at(
                            EventKind::InputMessage(InputMessageData::text(msg.text.clone(), None))
                                .into(),
                            ts,
                        ) {
                            Ok(ev) => {
                                last_seq = ev.sequence;
                                session_msg_count += 1;
                            }
                            Err(_) => {
                                append_failed = true;
                                break;
                            }
                        }
                    } else if msg.role == "assistant" {
                        let mut parts: Vec<MessagePart> = Vec::new();
                        if let Some(thinking) = msg.thinking.as_ref().filter(|t| !t.trim().is_empty())
                        {
                            parts.push(MessagePart::Thinking {
                                provider_metadata: None,
                                thinking: thinking.clone(),
                                start_time: None,
                                end_time: None,
                            });
                        }
                        if !msg.text.trim().is_empty() {
                            parts.push(MessagePart::Text {
                                provider_metadata: None,
                                text: msg.text.clone(),
                                start_time: None,
                                end_time: None,
                            });
                        } else if parts.is_empty() && !msg.tool_calls.is_empty() {
                            let names: Vec<String> = msg
                                .tool_calls
                                .iter()
                                .map(|tc| sanitize_single_line(&tc.name, 64))
                                .filter(|n| !n.is_empty())
                                .collect();
                            if names.is_empty() {
                                continue;
                            }
                            parts.push(MessagePart::Text {
                                provider_metadata: None,
                                text: format!("*[Tool calls: {}]*", names.join(", ")),
                                start_time: None,
                                end_time: None,
                            });
                        }
                        if parts.is_empty() {
                            continue;
                        }

                        turn_counter += 1;
                        let turn_id = format!("imported-turn-{turn_counter}");
                        let request_id = format!("imported-req-{turn_counter}");

                        let Ok(ev) = timeline.append_with_create_at(
                            EventKind::ModelStart(ModelStartData {
                                turn_id: turn_id.clone(),
                                request_id: request_id.clone(),
                            })
                            .into(),
                            ts,
                        ) else {
                            append_failed = true;
                            break;
                        };
                        last_seq = ev.sequence;

                        if !msg.tool_calls.is_empty() {
                            let calls_json: Vec<Value> = msg
                                .tool_calls
                                .iter()
                                .map(|tc| {
                                    json!({
                                        "id": tc.id,
                                        "name": sanitize_single_line(&tc.name, 64),
                                        "isError": tc.is_error,
                                    })
                                })
                                .collect();
                            if let Ok(ext) = ExtensionEvent::new(
                                "deepchat-import",
                                "tool-activity",
                                json!({
                                    "request_id": request_id,
                                    "calls": calls_json,
                                }),
                            ) {
                                if let Ok(tool_ev) = timeline
                                    .append_with_create_at(EventKind::Extension(ext).into(), ts)
                                {
                                    last_seq = tool_ev.sequence;
                                }
                            }
                        }

                        let Ok(content_ev) = timeline.append_with_create_at(
                            EventKind::ModelContent(ModelContentData {
                                turn_id: turn_id.clone(),
                                request_id: request_id.clone(),
                                content: parts,
                            })
                            .into(),
                            ts,
                        ) else {
                            append_failed = true;
                            break;
                        };
                        last_seq = content_ev.sequence;

                        let Ok(end_ev) = timeline.append_with_create_at(
                            EventKind::ModelOutputEnd(ModelOutputEndData {
                                turn_id,
                                request_id,
                                outcome: ModelOutputOutcome::Completed {
                                    finish_reason: FinishReason::EndTurn,
                                },
                            })
                            .into(),
                            ts,
                        ) else {
                            append_failed = true;
                            break;
                        };
                        last_seq = end_ev.sequence;
                        session_msg_count += 1;
                    }
                }

                if !append_failed && last_seq > 0 {
                    let mut watch = timeline.watch();
                    while timeline.committed() < last_seq {
                        if timeline.failure().is_some() || watch.changed().await.is_err() {
                            break;
                        }
                    }
                    if timeline.committed() >= last_seq && timeline.failure().is_none() {
                        state.sessions.insert(es.id.clone(), native_sid);
                        sessions_imported += 1;
                        messages_imported += session_msg_count;
                        if sessions_imported % 5 == 0 {
                            save_import_state(chat, &state);
                        }
                    }
                }
            }
        }
    }

    save_import_state(chat, &state);

    Ok(json!({
        "providersImported": providers_imported,
        "modelsImported": models_imported,
        "mcpImported": mcp_imported,
        "agentsImported": agents_imported,
        "sessionsImported": sessions_imported,
        "messagesImported": messages_imported,
        "workspaces": snapshot.workspaces,
        "skippedNotes": skipped_notes,
    }))
}

#[cfg(target_os = "macos")]
fn neutralize_event_body(raw_body: &str) -> Option<String> {
    let mut doc = serde_json::from_str::<Value>(raw_body).ok()?;
    let record = doc.get_mut("record")?.as_object_mut()?;
    record.insert("trace".into(), Value::Null);
    record.insert("refs".into(), Value::Null);
    let ev = record.get_mut("event")?.as_object_mut()?;
    ev.insert("type".into(), json!("deepchat-import"));
    ev.insert("name".into(), json!("repaired"));
    ev.insert("data".into(), json!({}));
    ev.remove("context_render");
    ev.remove("context_state");
    serde_json::to_string(&doc).ok()
}

/// Splits a leading `<think>...</think>` block embedded in imported plain text
/// into structured `(thinking, visible_text)` so `dim` never feeds raw `<think>`
/// tags back into model prompts as assistant prose.
#[cfg(target_os = "macos")]
fn split_embedded_think(raw: &str) -> (Option<String>, String) {
    let trimmed = raw.trim_start();
    let Some(rest) = trimmed.strip_prefix("<think>") else {
        return (None, raw.to_owned());
    };
    if let Some(end_idx) = rest.find("</think>") {
        let thought = rest[..end_idx].trim();
        let after = rest[end_idx + "</think>".len()..].trim_start();
        let thinking = (!thought.is_empty()).then(|| thought.to_owned());
        (thinking, after.to_owned())
    } else {
        // Unclosed <think> tag from an interrupted import: treat as thinking only.
        let thought = rest.trim();
        let thinking = (!thought.is_empty()).then(|| thought.to_owned());
        (thinking, String::new())
    }
}

/// Repairs historical sessions created by earlier Electron imports that appended
/// synthetic `step/tool-*` events or embedded `<think>` tags inside `MessagePart::Text`,
/// and upgrades legacy `2048`-capped custom/imported model entries.
///
/// Must run before `dim_app_server` opens `state/dimcode.sqlite`.
#[cfg(target_os = "macos")]
pub(crate) fn repair_imported_tool_history(state_home: &Path) {
    let db_path = state_home.join("dimcode.sqlite");
    if !db_path.is_file() {
        return;
    }
    let Ok(mut conn) = Connection::open(&db_path) else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
    if table_exists(&conn, "timeline_events") {
        let _ = repair_imported_tool_history_in_conn(&mut conn);
    }
    if table_exists(&conn, "agent_sessions") || table_exists(&conn, "agents") {
        let _ = repair_legacy_session_tool_configs(&mut conn);
    }
    if table_exists(&conn, "providers") {
        let _ = repair_legacy_imported_model_limits(&mut conn);
    }
}

#[cfg(target_os = "macos")]
fn repair_imported_tool_history_in_conn(conn: &mut Connection) -> Result<usize, rusqlite::Error> {
    let tool_candidates: Vec<(String, String, i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT session_id, branch_id, sequence, body \
             FROM timeline_events \
             WHERE kind IN ('step/tool-call', 'step/tool-start', 'step/tool-completed', 'step/tool-result') \
               AND body LIKE '%imported-turn-%'",
        )?;
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .filter_map(Result::ok)
        .collect()
    };

    let content_candidates: Vec<(String, String, i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT session_id, branch_id, sequence, body \
             FROM timeline_events \
             WHERE kind = 'step/model-content' \
               AND body LIKE '%imported-turn-%' \
               AND (body LIKE '%\"tool_use\"%' OR body LIKE '%<think>%')",
        )?;
        stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .filter_map(Result::ok)
        .collect()
    };

    if tool_candidates.is_empty() && content_candidates.is_empty() {
        return Ok(0);
    }

    let has_snapshots = table_exists(conn, "timeline_snapshots");
    let has_member_origins = table_exists(conn, "timeline_member_origins");
    let has_member_terminals = table_exists(conn, "timeline_member_terminals");
    let has_member_roots = table_exists(conn, "timeline_member_roots");

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut repaired: usize = 0;
    let mut touched_branches: BTreeSet<(String, String)> = BTreeSet::new();

    // 1. Neutralize all synthetic imported tool events in place (preserving sequence contiguity).
    for (session_id, branch_id, seq, body) in tool_candidates {
        let is_imported = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                v.pointer("/record/event/data/turn_id")
                    .and_then(Value::as_str)
                    .map(|t| t.starts_with("imported-turn-"))
            })
            .unwrap_or(false);
        if !is_imported {
            continue;
        }
        if let Some(updated_body) = neutralize_event_body(&body) {
            tx.execute(
                "UPDATE timeline_events SET kind = 'deepchat-import/repaired', body = ?1, \
                 context_render = 0, context_state = 0 \
                 WHERE session_id = ?2 AND branch_id = ?3 AND sequence = ?4",
                rusqlite::params![updated_body, &session_id, &branch_id, seq],
            )?;
            repaired += 1;
            touched_branches.insert((session_id, branch_id));
        }
    }

    // 2. Clean imported step/model-content: strip synthetic tool_use parts and split
    //    embedded <think>...</think> tags into structured MessagePart::Thinking + MessagePart::Text.
    for (session_id, branch_id, seq, body) in content_candidates {
        let Ok(mut doc) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let is_imported = doc
            .pointer("/record/event/data/turn_id")
            .and_then(Value::as_str)
            .is_some_and(|t| t.starts_with("imported-turn-"));
        if !is_imported {
            continue;
        }
        let Some(parts) = doc
            .pointer_mut("/record/event/data/content")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        let mut changed = false;
        let mut rebuilt: Vec<Value> = Vec::with_capacity(parts.len());
        for part in parts.drain(..) {
            let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");
            if ptype == "tool_use" {
                changed = true;
                continue;
            }
            if ptype == "text" {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    let (maybe_think, visible) = split_embedded_think(text);
                    if let Some(thinking) = maybe_think {
                        changed = true;
                        rebuilt.push(json!({
                            "type": "thinking",
                            "thinking": thinking
                        }));
                        if !visible.trim().is_empty() {
                            rebuilt.push(json!({
                                "type": "text",
                                "text": visible
                            }));
                        }
                        continue;
                    }
                }
            }
            rebuilt.push(part);
        }
        if !changed {
            continue;
        }
        if rebuilt.is_empty() {
            rebuilt.push(json!({ "type": "text", "text": "…" }));
        }
        *parts = rebuilt;
        if let Ok(updated_body) = serde_json::to_string(&doc) {
            tx.execute(
                "UPDATE timeline_events SET body = ?1, context_render = 1, context_state = 1 \
                 WHERE session_id = ?2 AND branch_id = ?3 AND sequence = ?4",
                rusqlite::params![updated_body, &session_id, &branch_id, seq],
            )?;
            repaired += 1;
            touched_branches.insert((session_id, branch_id));
        }
    }

    // 3. For every repaired branch, neutralize stale context-usage caches and prior
    //    synthetic "no preceding tool call" / "capability reloading" error terminations,
    //    and clear rebuildable snapshots / tool/v1 member indexes so dim recomputes clean context.
    for (session_id, branch_id) in &touched_branches {
        let stale_rows: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT sequence, body FROM timeline_events \
                 WHERE session_id = ?1 AND branch_id = ?2 \
                   AND (kind IN ('context-usage/recovered', 'context-usage/covered') \
                        OR (kind IN ('turn/end', 'step/model-output-end') \
                            AND (body LIKE '%no preceding tool call%' OR body LIKE '%capability reloading%')))",
            )?;
            stmt.query_map(rusqlite::params![session_id, branch_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .filter_map(Result::ok)
            .collect()
        };
        for (seq, body) in stale_rows {
            if let Some(updated_body) = neutralize_event_body(&body) {
                tx.execute(
                    "UPDATE timeline_events SET kind = 'deepchat-import/repaired', body = ?1, \
                     context_render = 0, context_state = 0 \
                     WHERE session_id = ?2 AND branch_id = ?3 AND sequence = ?4",
                    rusqlite::params![updated_body, session_id, branch_id, seq],
                )?;
            }
        }

        let remaining_calls: i64 = tx.query_row(
            "SELECT COUNT(*) FROM timeline_events \
             WHERE session_id = ?1 AND branch_id = ?2 AND kind = 'step/tool-call'",
            rusqlite::params![session_id, branch_id],
            |row| row.get(0),
        )?;
        if remaining_calls == 0 {
            if has_member_origins {
                tx.execute(
                    "DELETE FROM timeline_member_origins \
                     WHERE session_id = ?1 AND branch_id = ?2 AND index_id = 'tool/v1'",
                    rusqlite::params![session_id, branch_id],
                )?;
            }
            if has_member_terminals {
                tx.execute(
                    "DELETE FROM timeline_member_terminals \
                     WHERE session_id = ?1 AND branch_id = ?2 AND index_id = 'tool/v1'",
                    rusqlite::params![session_id, branch_id],
                )?;
            }
            if has_member_roots {
                tx.execute(
                    "DELETE FROM timeline_member_roots \
                     WHERE session_id = ?1 AND branch_id = ?2 AND index_id = 'tool/v1'",
                    rusqlite::params![session_id, branch_id],
                )?;
            }
        }
        if has_snapshots {
            tx.execute(
                "DELETE FROM timeline_snapshots WHERE session_id = ?1 AND branch_id = ?2",
                rusqlite::params![session_id, branch_id],
            )?;
        }
    }

    tx.commit()?;
    Ok(repaired)
}

/// Upgrade legacy imported / desktop sessions and agents whose config pinned
/// `tools: []`, `read-only`, `interactive: false`, or stale `2048` token limits.
#[cfg(target_os = "macos")]
fn repair_legacy_session_tool_configs(conn: &mut Connection) -> Result<usize, rusqlite::Error> {
    let has_agent_sessions = table_exists(conn, "agent_sessions");
    let has_agents = table_exists(conn, "agents");
    if !has_agent_sessions && !has_agents {
        return Ok(0);
    }
    let has_timeline = table_exists(conn, "timeline_events");
    let has_imported_providers = table_exists(conn, "provider_imports")
        && conn
            .query_row("SELECT EXISTS(SELECT 1 FROM provider_imports LIMIT 1)", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0)
            != 0;

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut repaired: usize = 0;

    if has_agent_sessions {
        let legacy_sessions: Vec<(String, String)> = {
            let sql = if has_imported_providers {
                "SELECT s.session_id, s.config FROM agent_sessions s \
                 WHERE s.config LIKE '%\"tools\":[]%' \
                    OR s.config LIKE '%\"preset\":\"read-only\"%' \
                    OR s.config LIKE '%\"maxOutputTokens\":2048%' \
                    OR s.config LIKE '%\"maxTokens\":2048%'"
            } else if has_timeline {
                "SELECT s.session_id, s.config FROM agent_sessions s \
                 WHERE (s.config LIKE '%\"tools\":[]%' OR s.config LIKE '%\"preset\":\"read-only\"%' \
                        OR s.config LIKE '%\"maxOutputTokens\":2048%' OR s.config LIKE '%\"maxTokens\":2048%') \
                   AND EXISTS ( \
                     SELECT 1 FROM timeline_events e \
                     WHERE e.session_id = s.session_id \
                       AND (e.kind LIKE 'deepchat-import/%' OR e.body LIKE '%\"imported-turn-%' \
                            OR e.body LIKE '%Tool was not offered in this request%') \
                   )"
            } else {
                ""
            };
            if sql.is_empty() {
                Vec::new()
            } else {
                let mut stmt = tx.prepare(sql)?;
                stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                    .filter_map(Result::ok)
                    .collect()
            }
        };
        for (sid, raw_cfg) in legacy_sessions {
            let Ok(mut cfg) = serde_json::from_str::<Value>(&raw_cfg) else {
                continue;
            };
            let Some(obj) = cfg.as_object_mut() else {
                continue;
            };
            // Never alter tiny test-fixture sessions (<= 16K context) unless they explicitly
            // belong to an imported/repaired profile.
            let ctx_window = obj
                .get("model")
                .and_then(|m| m.get("capabilitySnapshot"))
                .and_then(|s| s.get("capabilities"))
                .and_then(|c| c.get("contextWindow"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if ctx_window > 0 && ctx_window <= 16_384 && !has_imported_providers {
                continue;
            }
            let mut changed = false;
            if obj.get("tools").and_then(Value::as_array).is_some_and(Vec::is_empty) {
                obj.remove("tools");
                changed = true;
            }
            if obj
                .get("permissionPolicy")
                .and_then(|v| v.get("preset"))
                .and_then(Value::as_str)
                == Some("read-only")
            {
                if let Some(pp) = obj.get_mut("permissionPolicy").and_then(Value::as_object_mut) {
                    pp.insert("preset".into(), json!("workspace-write"));
                    changed = true;
                }
            }
            if obj.get("interactive").and_then(Value::as_bool) == Some(false) {
                obj.insert("interactive".into(), json!(true));
                changed = true;
            }
            if let Some(model_obj) = obj.get_mut("model").and_then(Value::as_object_mut) {
                let model_id = model_obj
                    .get("modelId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if let Some(mcfg) = model_obj.get_mut("config").and_then(Value::as_object_mut) {
                    if mcfg.get("maxTokens").and_then(Value::as_f64) == Some(2048.0) {
                        mcfg.remove("maxTokens");
                        changed = true;
                    }
                }
                if let Some(caps) = model_obj
                    .get_mut("capabilitySnapshot")
                    .and_then(Value::as_object_mut)
                    .and_then(|s| s.get_mut("capabilities"))
                    .and_then(Value::as_object_mut)
                {
                    if upgrade_legacy_2048_capabilities(&model_id, caps) {
                        changed = true;
                    }
                }
            }
            if changed {
                if let Ok(updated) = serde_json::to_string(&cfg) {
                    tx.execute(
                        "UPDATE agent_sessions SET config = ?1 WHERE session_id = ?2",
                        rusqlite::params![updated, &sid],
                    )?;
                    repaired += 1;
                }
            }
        }
    }
    if has_agents {
        let legacy_agents: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT agent_id, profile FROM agents WHERE profile LIKE '%\"tools\":[]%'",
            )?;
            stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .filter_map(Result::ok)
                .collect()
        };
        for (aid, raw_profile) in legacy_agents {
            let Ok(mut prof) = serde_json::from_str::<Value>(&raw_profile) else {
                continue;
            };
            if let Some(obj) = prof.as_object_mut() {
                if obj.get("tools").and_then(Value::as_array).is_some_and(Vec::is_empty) {
                    obj.remove("tools");
                    if let Ok(updated) = serde_json::to_string(&prof) {
                        tx.execute(
                            "UPDATE agents SET profile = ?1 WHERE agent_id = ?2",
                            rusqlite::params![updated, &aid],
                        )?;
                        repaired += 1;
                    }
                }
            }
        }
    }

    tx.commit()?;
    Ok(repaired)
}

#[cfg(target_os = "macos")]
fn upgrade_legacy_2048_capabilities(
    model_id: &str,
    caps: &mut serde_json::Map<String, Value>,
) -> bool {
    let max_out = caps.get("maxOutputTokens").and_then(Value::as_u64);
    let ctx = caps.get("contextWindow").and_then(Value::as_u64).unwrap_or(64_000);
    if max_out != Some(2048) || ctx < 16_000 {
        return false;
    }
    let is_minimax_m4 = model_id.eq_ignore_ascii_case("minimax-m4");
    let target_ctx = if is_minimax_m4 { ctx.max(1_000_000) } else { ctx };
    let target_out = if is_minimax_m4 {
        32_000
    } else {
        16_384_u64.min(target_ctx / 2)
    };
    caps.insert("contextWindow".into(), json!(target_ctx));
    caps.insert("maxOutputTokens".into(), json!(target_out));
    caps.insert("structuredOutput".into(), json!(true));
    if is_minimax_m4 {
        caps.insert("reasoning".into(), json!(true));
        caps.insert("vision".into(), json!(true));
    }
    true
}

/// Upgrades custom or user-added models created by earlier Electron imports that
/// inherited the legacy `2048` maxOutputTokens floor, so models like MiniMax-M4
/// and custom Claude/Qwen endpoints are not artificially truncated at 2048 tokens.
#[cfg(target_os = "macos")]
fn repair_legacy_imported_model_limits(conn: &mut Connection) -> Result<usize, rusqlite::Error> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT provider_id, record FROM providers WHERE record LIKE '%\"maxOutputTokens\":2048%'",
        )?;
        stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect()
    };
    if rows.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut updated_count = 0;
    for (provider_id, raw_record) in rows {
        let Ok(mut doc) = serde_json::from_str::<Value>(&raw_record) else {
            continue;
        };
        let mut changed = false;
        for array_key in ["models", "userModels", "remoteModels"] {
            if let Some(models) = doc.get_mut(array_key).and_then(Value::as_array_mut) {
                for model in models {
                    let model_id = model
                        .get("modelId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let is_minimax_m4 = model_id.eq_ignore_ascii_case("minimax-m4");
                    let mut model_changed = false;
                    if let Some(caps) = model.get_mut("capabilities").and_then(Value::as_object_mut) {
                        if upgrade_legacy_2048_capabilities(&model_id, caps) {
                            model_changed = true;
                            changed = true;
                        }
                    }
                    if is_minimax_m4 && model_changed {
                        if let Some(meta) = model.get_mut("metadata").and_then(Value::as_object_mut) {
                            meta.remove("capabilityOverrideFields");
                        }
                    }
                }
            }
        }
        if changed {
            if let Ok(serialized) = serde_json::to_string(&doc) {
                tx.execute(
                    "UPDATE providers SET record = ?1 WHERE provider_id = ?2",
                    rusqlite::params![serialized, provider_id],
                )?;
                updated_count += 1;
            }
        }
    }
    tx.commit()?;
    Ok(updated_count)
}

#[cfg(all(test, target_os = "macos"))]
mod repair_tests {
    use super::*;

    fn create_test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE timeline_events (
                session_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                sequence INTEGER NOT NULL,
                last_sequence INTEGER NOT NULL,
                kind TEXT NOT NULL,
                body TEXT NOT NULL,
                event_id TEXT,
                context_render INTEGER NOT NULL DEFAULT 0,
                context_state INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (session_id, branch_id, sequence)
            );
            CREATE TABLE timeline_snapshots (
                session_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                sequence INTEGER NOT NULL
            );
            CREATE TABLE timeline_member_origins (
                session_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                index_id TEXT NOT NULL,
                sequence INTEGER NOT NULL
            );
            CREATE TABLE timeline_member_terminals (
                session_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                index_id TEXT NOT NULL
            );
            CREATE TABLE timeline_member_roots (
                session_id TEXT NOT NULL,
                branch_id TEXT NOT NULL,
                index_id TEXT NOT NULL
            );
            CREATE TABLE providers (
                provider_id TEXT NOT NULL PRIMARY KEY,
                version INTEGER NOT NULL,
                record TEXT NOT NULL
            );",
        )
        .unwrap();
        conn
    }

    #[test]
    fn repairs_imported_tool_events_embedded_think_and_stale_caches() {
        let mut conn = create_test_db();
        let tc_a = json!({
            "encoding": "event",
            "record": {
                "event": {
                    "id": "evt-call-a",
                    "sequence": 15,
                    "create_at": 1,
                    "type": "step",
                    "name": "tool-call",
                    "data": {
                        "turn_id": "imported-turn-1",
                        "request_id": "imported-req-1",
                        "calls": [{"id": "call_1", "name": "read_session", "input": {}}]
                    }
                },
                "refs": null,
                "trace": null,
                "batch_end": 15
            }
        });
        let mc_a = json!({
            "encoding": "event",
            "record": {
                "event": {
                    "id": "evt-mc-a",
                    "sequence": 17,
                    "create_at": 1,
                    "type": "step",
                    "name": "model-content",
                    "data": {
                        "turn_id": "imported-turn-1",
                        "request_id": "imported-req-1",
                        "content": [
                            {"type": "tool_use", "id": "call_1", "name": "read_session", "input": {}},
                            {"type": "text", "text": "<think>\nInternal thought\n</think>\n\nVisible answer"}
                        ]
                    }
                },
                "refs": null,
                "trace": null,
                "batch_end": 17
            }
        });
        let tr_a = json!({
            "encoding": "event",
            "record": {
                "event": {
                    "id": "evt-tr-a",
                    "sequence": 21,
                    "create_at": 2,
                    "type": "step",
                    "name": "tool-result",
                    "data": {
                        "turn_id": "imported-turn-1",
                        "request_id": "imported-req-1",
                        "call_event_id": "evt-call-a",
                        "results": [{"call_id": "call_1", "result": {"content": "ok"}}]
                    }
                },
                "refs": null,
                "trace": null,
                "batch_end": 21
            }
        });
        let err_a = json!({
            "encoding": "event",
            "record": {
                "event": {
                    "id": "evt-err-a",
                    "sequence": 52,
                    "create_at": 3,
                    "type": "turn",
                    "name": "end",
                    "data": {
                        "turn_id": "live-turn-1",
                        "status": "failed",
                        "error": "minimax/MiniMax-M3: messages[1].content[0].tool_use_id: no preceding tool call"
                    }
                },
                "refs": null,
                "trace": null,
                "batch_end": 52
            }
        });
        conn.execute(
            "INSERT INTO timeline_events VALUES ('sess-a','main',15,15,'step/tool-call',?1,'evt-call-a',0,0)",
            [tc_a.to_string()],
        ).unwrap();
        conn.execute(
            "INSERT INTO timeline_events VALUES ('sess-a','main',17,17,'step/model-content',?1,'evt-mc-a',1,1)",
            [mc_a.to_string()],
        ).unwrap();
        conn.execute(
            "INSERT INTO timeline_events VALUES ('sess-a','main',21,21,'step/tool-result',?1,'evt-tr-a',1,1)",
            [tr_a.to_string()],
        ).unwrap();
        conn.execute(
            "INSERT INTO timeline_events VALUES ('sess-a','main',52,52,'turn/end',?1,'evt-err-a',0,1)",
            [err_a.to_string()],
        ).unwrap();
        conn.execute(
            "INSERT INTO timeline_member_origins VALUES ('sess-a','main','tool/v1',15)",
            [],
        ).unwrap();

        let repaired = repair_imported_tool_history_in_conn(&mut conn).unwrap();
        assert_eq!(repaired, 3);

        // Tool call, tool result, and poisoned turn/end are neutralized cleanly.
        for seq in [15, 21, 52] {
            let (kind, cr, cs): (String, i64, i64) = conn
                .query_row(
                    "SELECT kind, context_render, context_state FROM timeline_events WHERE session_id='sess-a' AND sequence=?1",
                    [seq],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(kind, "deepchat-import/repaired");
            assert_eq!((cr, cs), (0, 0));
        }

        // Model content has tool_use stripped and <think> promoted to MessagePart::Thinking.
        let mc_body: String = conn
            .query_row(
                "SELECT body FROM timeline_events WHERE session_id='sess-a' AND sequence=17",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mc_val: Value = serde_json::from_str(&mc_body).unwrap();
        let parts = mc_val
            .pointer("/record/event/data/content")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "thinking");
        assert_eq!(parts[0]["thinking"], "Internal thought");
        assert_eq!(parts[1]["type"], "text");
        assert_eq!(parts[1]["text"], "Visible answer");

        // tool/v1 index cleared and second run is idempotent.
        let origins: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM timeline_member_origins WHERE session_id='sess-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(origins, 0);
        assert_eq!(repair_imported_tool_history_in_conn(&mut conn).unwrap(), 0);
    }

    #[test]
    fn upgrades_legacy_2048_imported_model_limits() {
        let mut conn = create_test_db();
        let record = json!({
            "kind": "builtin",
            "models": [],
            "userModels": [
                {
                    "modelId": "MiniMax-M4",
                    "capabilities": {
                        "contextWindow": 64000,
                        "maxOutputTokens": 2048,
                        "reasoning": false,
                        "vision": false,
                        "structuredOutput": false
                    },
                    "metadata": {
                        "capabilityOverrideFields": ["contextWindow", "maxOutputTokens"]
                    }
                }
            ]
        });
        conn.execute(
            "INSERT INTO providers VALUES ('minimax', 1, ?1)",
            [record.to_string()],
        )
        .unwrap();
        assert_eq!(repair_legacy_imported_model_limits(&mut conn).unwrap(), 1);
        let updated: String = conn
            .query_row(
                "SELECT record FROM providers WHERE provider_id='minimax'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let val: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(val["userModels"][0]["capabilities"]["maxOutputTokens"], 32000);
        assert_eq!(val["userModels"][0]["capabilities"]["contextWindow"], 1000000);
        assert_eq!(val["userModels"][0]["capabilities"]["reasoning"], true);
        assert!(val["userModels"][0]["metadata"].get("capabilityOverrideFields").is_none());
        assert_eq!(repair_legacy_imported_model_limits(&mut conn).unwrap(), 0);
    }

    #[test]
    fn repairs_legacy_session_tool_configs_independently() {
        let mut conn = create_test_db();
        conn.execute(
            "CREATE TABLE IF NOT EXISTS provider_imports (id TEXT PRIMARY KEY)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO provider_imports VALUES ('electron')", [])
            .unwrap();
        conn.execute(
            "CREATE TABLE IF NOT EXISTS agent_sessions (session_id TEXT PRIMARY KEY, config TEXT NOT NULL)",
            [],
        )
        .unwrap();
        let legacy_cfg = json!({
            "permissionPolicy": { "preset": "read-only", "allowedTools": [], "disallowedTools": [] },
            "tools": [],
            "interactive": false,
            "model": {
                "providerId": "minimax",
                "modelId": "MiniMax-M4",
                "config": { "maxTokens": 2048.0 },
                "capabilitySnapshot": {
                    "capabilities": {
                        "contextWindow": 64000,
                        "maxOutputTokens": 2048,
                        "reasoning": false
                    }
                }
            }
        });
        conn.execute(
            "INSERT INTO agent_sessions VALUES ('sess-legacy', ?1)",
            [legacy_cfg.to_string()],
        )
        .unwrap();
        assert_eq!(repair_legacy_session_tool_configs(&mut conn).unwrap(), 1);
        let updated: String = conn
            .query_row(
                "SELECT config FROM agent_sessions WHERE session_id='sess-legacy'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let val: Value = serde_json::from_str(&updated).unwrap();
        assert!(val.get("tools").is_none());
        assert_eq!(val["permissionPolicy"]["preset"], "workspace-write");
        assert_eq!(val["interactive"], true);
        assert!(val["model"]["config"].get("maxTokens").is_none());
        assert_eq!(
            val["model"]["capabilitySnapshot"]["capabilities"]["maxOutputTokens"],
            32000
        );
        assert_eq!(repair_legacy_session_tool_configs(&mut conn).unwrap(), 0);
    }
}
