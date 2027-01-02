use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use deepchat_storage::StorageRuntime;
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAIN_DB_REL_PATH: &str = "app_db/agent.db";
const ENC_PREFIX: &str = "dcn1:";
const DCN1_MAGIC: &[u8; 4] = b"dcn1";
/// Standard Windows DPAPI CryptProtectData blob header (`dwVersion=1` + DPAPI provider GUID).
const WINDOWS_DPAPI_HEADER: [u8; 8] = [0x01, 0x00, 0x00, 0x00, 0xD0, 0x8C, 0x9D, 0xDF];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn main_db_path(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join(MAIN_DB_REL_PATH)
}

/// Encrypts a sensitive secret using the host master key (`dcn1:<base64(nonce||ciphertext)>`).
pub fn encrypt_secret(master_key: Option<&[u8; 32]>, plaintext: &str) -> String {
    let Some(key) = master_key else {
        return plaintext.to_string();
    };
    if plaintext.is_empty() || plaintext.starts_with(ENC_PREFIX) {
        return plaintext.to_string();
    }
    let Ok(cipher) = Aes256Gcm::new_from_slice(key) else {
        return plaintext.to_string();
    };
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    match cipher.encrypt(nonce, plaintext.as_bytes()) {
        Ok(mut ct) => {
            let mut combined = Vec::with_capacity(12 + ct.len());
            combined.extend_from_slice(&nonce_bytes);
            combined.append(&mut ct);
            format!("{ENC_PREFIX}{}", BASE64.encode(combined))
        }
        Err(_) => plaintext.to_string(),
    }
}

fn is_dcn1_binary_blob(raw: &[u8]) -> bool {
    raw.len() >= 4 + 12 + 16 && &raw[0..4] == DCN1_MAGIC
}

fn is_windows_dpapi_blob(raw: &[u8]) -> bool {
    raw.len() >= 32 && raw[0..8] == WINDOWS_DPAPI_HEADER
}

fn is_legacy_electron_blob(raw: &[u8]) -> bool {
    (raw.len() >= 19 && (&raw[0..3] == b"v10" || &raw[0..3] == b"v11"))
        || is_windows_dpapi_blob(raw)
}

fn strip_ascii_ci_prefix<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = input.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// Strictly decrypts a `dcn1:` prefixed secret OR a `secret_store.rs` binary
/// `base64(b"dcn1" || nonce || ct)` blob. Returns `Err` if the input is an undecryptable `dcn1`
/// secret or an unmigrated legacy Electron `safeStorage` ciphertext (`v10`/`v11`/DPAPI,
/// `safeStorage:`, `enc:`), so callers never treat undecryptable ciphertext as plaintext.
pub fn try_decrypt_secret(master_key: Option<&[u8; 32]>, stored: &str) -> Result<String, String> {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    if let Some(encoded) = trimmed.strip_prefix(ENC_PREFIX) {
        let key = master_key
            .ok_or_else(|| "cannot decrypt dcn1 secret without master key".to_string())?;
        let bytes = BASE64
            .decode(encoded.trim())
            .map_err(|_| "invalid base64 in dcn1 secret".to_string())?;
        if bytes.len() < 12 + 16 {
            return Err("truncated dcn1 secret".into());
        }
        let cipher =
            Aes256Gcm::new_from_slice(key).map_err(|e| format!("invalid master key: {e}"))?;
        let nonce = Nonce::from_slice(&bytes[..12]);
        let pt = cipher
            .decrypt(nonce, &bytes[12..])
            .map_err(|_| "failed to decrypt dcn1 secret with current master key".to_string())?;
        return String::from_utf8(pt)
            .map_err(|e| format!("decrypted dcn1 secret is not valid UTF-8: {e}"));
    }

    if strip_ascii_ci_prefix(trimmed, "safeStorage:").is_some() {
        return Err(
            "unmigrated legacy Electron safeStorage secret cannot be imported as plaintext".into(),
        );
    }

    if let Some(rest) = strip_ascii_ci_prefix(trimmed, "enc:") {
        let rest_trimmed = rest.trim();
        if rest_trimmed.starts_with(ENC_PREFIX)
            || BASE64
                .decode(rest_trimmed)
                .is_ok_and(|bytes| bytes.len() >= 16)
        {
            return Err(
                "unmigrated encrypted legacy secret cannot be imported as plaintext".into(),
            );
        }
    }

    // Compatibility with `secret_store.rs` binary envelope: BASE64(b"dcn1" || nonce[12] || ct)
    // and detection of unmigrated Electron safeStorage blobs (v10 / v11 / DPAPI).
    if !trimmed.contains(char::is_whitespace)
        && let Ok(bytes) = BASE64.decode(trimmed)
    {
        if is_dcn1_binary_blob(&bytes) {
            let key = master_key.ok_or_else(|| {
                "cannot decrypt binary dcn1 secret without master key".to_string()
            })?;
            let cipher =
                Aes256Gcm::new_from_slice(key).map_err(|e| format!("invalid master key: {e}"))?;
            let nonce = Nonce::from_slice(&bytes[4..16]);
            let pt = cipher.decrypt(nonce, &bytes[16..]).map_err(|_| {
                "failed to decrypt binary dcn1 secret with current master key".to_string()
            })?;
            return String::from_utf8(pt)
                .map_err(|e| format!("decrypted binary dcn1 secret is not valid UTF-8: {e}"));
        }
        if is_legacy_electron_blob(&bytes) {
            return Err(
                "unmigrated legacy Electron safeStorage ciphertext cannot be imported as plaintext"
                    .into(),
            );
        }
    }

    Ok(stored.to_string())
}

/// Decrypts a `dcn1:` prefixed secret OR a `secret_store.rs` base64(`b"dcn1" || nonce || ct`) blob.
/// Returns non-encrypted plaintext inputs unchanged, and `""` if ciphertext cannot be decrypted.
pub fn decrypt_secret(master_key: Option<&[u8; 32]>, stored: &str) -> String {
    try_decrypt_secret(master_key, stored).unwrap_or_default()
}

fn decrypt_or_validate_legacy_value(
    master_key: Option<&[u8; 32]>,
    val: &Value,
    decrypt_strings: bool,
) -> Result<Value, String> {
    match val {
        Value::String(s) => {
            let decrypted = try_decrypt_secret(master_key, s)?;
            if decrypt_strings {
                Ok(Value::String(decrypted))
            } else {
                Ok(Value::String(s.clone()))
            }
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(decrypt_or_validate_legacy_value(
                    master_key,
                    item,
                    decrypt_strings,
                )?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    decrypt_or_validate_legacy_value(master_key, v, decrypt_strings)?,
                );
            }
            Ok(Value::Object(out))
        }
        _ => Ok(val.clone()),
    }
}

/// Opens or reuses the Single-Writer main SQLite connection in `StorageRuntime`,
/// ensures all DeepChat schema tables & column migrations exist idempotently, and
/// migrates legacy Electron 1.2.x JSON configs into SQLite without overwriting newer DB state.
pub fn open_main_db_handle(
    storage: &Arc<StorageRuntime>,
    password: Option<&str>,
    master_key: Option<&[u8; 32]>,
) -> Result<String, String> {
    let db_path = main_db_path(&storage.user_data_dir);
    let handle_id = storage
        .registry
        .open(&db_path, password)
        .map_err(|e| format!("failed to open main db: {e}"))?;
    let managed = storage.registry.get(&handle_id)?;
    let conn = managed.conn.lock().map_err(|_| "main db lock poisoned")?;
    ensure_core_schema(&conn)?;
    ensure_schema_column_migrations(&conn)?;
    // Derived data: a failed rebuild rolls back, must not block startup, and is retried next time.
    let _ = rebuild_legacy_memory_fts(&conn);
    migrate_legacy_electron_json_configs(&storage.user_data_dir, &conn, master_key)?;
    cleanup_stale_plugin_mcp_rows(&conn);
    let _ =
        deepchat_storage::duckdb_importer::inspect_legacy_duckdb_directory(&storage.user_data_dir);
    Ok(handle_id)
}

/// Executes a closure with exclusive access to the main SQLite connection.
pub fn with_main_db<T, F>(storage: &Arc<StorageRuntime>, handle_id: &str, f: F) -> Result<T, String>
where
    F: FnOnce(&Connection) -> Result<T, String>,
{
    let managed = storage.registry.get(handle_id)?;
    let conn = managed.conn.lock().map_err(|_| "main db lock poisoned")?;
    f(&conn)
}

pub fn get_app_setting(conn: &Connection, key: &str) -> Option<Value> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    raw.and_then(|s| serde_json::from_str(&s).ok())
}

pub fn set_app_setting(
    conn: &Connection,
    key: &str,
    value: &Value,
    sensitive: bool,
) -> Result<(), String> {
    let encoded = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    conn.execute(
        "INSERT INTO app_settings (key, value_json, sensitive, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET
           value_json = excluded.value_json,
           sensitive = excluded.sensitive,
           updated_at = excluded.updated_at",
        params![key, encoded, if sensitive { 1 } else { 0 }, now_ms()],
    )
    .map_err(|e| format!("failed setting app_settings[{key}]: {e}"))?;
    Ok(())
}

pub fn delete_app_setting(conn: &Connection, key: &str) -> Result<(), String> {
    conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])
        .map_err(|e| format!("failed deleting app_settings[{key}]: {e}"))?;
    Ok(())
}

pub fn get_or_create_device_id(conn: &Connection) -> String {
    if let Some(existing) =
        get_app_setting(conn, "sync.deviceId").and_then(|v| v.as_str().map(String::from))
        && !existing.trim().is_empty()
    {
        return existing;
    }
    let id = format!("dc-{}", uuid::Uuid::new_v4());
    let _ = set_app_setting(conn, "sync.deviceId", &json!(id), false);
    id
}

pub fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let mut cols = HashSet::new();
    let sql = format!("PRAGMA table_info({table})");
    if let Ok(mut stmt) = conn.prepare(&sql)
        && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1))
    {
        for col in rows.flatten() {
            cols.insert(col);
        }
    }
    cols
}

fn ensure_column(conn: &Connection, table: &str, column: &str, ddl_suffix: &str) {
    let cols = table_columns(conn, table);
    if !cols.is_empty() && !cols.contains(column) {
        let _ = conn.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {ddl_suffix};"
        ));
    }
}

/// Adds missing columns on pre-v68 Electron 1.2.x databases without losing existing rows.
pub fn ensure_schema_column_migrations(conn: &Connection) -> Result<(), String> {
    // new_sessions optional columns added across Electron 1.2.x versions
    ensure_column(
        conn,
        "new_sessions",
        "is_draft",
        "INTEGER NOT NULL DEFAULT 0",
    );
    ensure_column(
        conn,
        "new_sessions",
        "active_skills",
        "TEXT NOT NULL DEFAULT '[]'",
    );
    ensure_column(
        conn,
        "new_sessions",
        "disabled_agent_tools",
        "TEXT NOT NULL DEFAULT '[]'",
    );
    ensure_column(
        conn,
        "new_sessions",
        "subagent_enabled",
        "INTEGER NOT NULL DEFAULT 0",
    );
    ensure_column(
        conn,
        "new_sessions",
        "session_kind",
        "TEXT NOT NULL DEFAULT 'regular'",
    );
    ensure_column(conn, "new_sessions", "parent_session_id", "TEXT");
    ensure_column(conn, "new_sessions", "subagent_meta_json", "TEXT");
    ensure_column(
        conn,
        "new_sessions",
        "revision",
        "INTEGER NOT NULL DEFAULT 0",
    );
    ensure_column(
        conn,
        "new_sessions",
        "orchestration_policy",
        "TEXT NOT NULL DEFAULT 'explicit'",
    );
    ensure_column(conn, "new_sessions", "tool_mode_override", "TEXT");

    // acp_turns native extension columns (preserves Electron 1.2.x columns verbatim)
    ensure_column(conn, "acp_turns", "prompt", "TEXT NOT NULL DEFAULT ''");
    ensure_column(
        conn,
        "acp_turns",
        "response_json",
        "TEXT NOT NULL DEFAULT '{}'",
    );
    ensure_column(conn, "acp_turns", "stop_reason", "TEXT");
    ensure_column(conn, "acp_turns", "completed_at", "INTEGER");

    // deepchat_sessions columns matching Electron 1.2.x
    ensure_column(conn, "deepchat_sessions", "system_prompt", "TEXT");
    ensure_column(conn, "deepchat_sessions", "temperature", "REAL");
    ensure_column(conn, "deepchat_sessions", "top_p", "REAL");
    ensure_column(conn, "deepchat_sessions", "context_length", "INTEGER");
    ensure_column(conn, "deepchat_sessions", "max_tokens", "INTEGER");
    ensure_column(conn, "deepchat_sessions", "thinking_budget", "INTEGER");
    ensure_column(conn, "deepchat_sessions", "reasoning_effort", "TEXT");
    ensure_column(conn, "deepchat_sessions", "reasoning_visibility", "TEXT");
    ensure_column(conn, "deepchat_sessions", "verbosity", "TEXT");
    ensure_column(conn, "deepchat_sessions", "summary_text", "TEXT");
    ensure_column(
        conn,
        "deepchat_sessions",
        "summary_cursor_order_seq",
        "INTEGER NOT NULL DEFAULT 1",
    );
    ensure_column(conn, "deepchat_sessions", "summary_updated_at", "INTEGER");
    // Older summaries could include a truncated transcript but claim the full range.
    ensure_column(
        conn,
        "deepchat_sessions",
        "summary_verified",
        "INTEGER NOT NULL DEFAULT 0",
    );
    ensure_column(conn, "deepchat_dim_events", "request_base", "TEXT");
    ensure_column(conn, "deepchat_messages", "dim_context", "TEXT");
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS delete_dim_history AFTER DELETE ON deepchat_sessions
         BEGIN
            DELETE FROM deepchat_dim_events WHERE dim_id =
                (SELECT dim_id FROM deepchat_dim_sessions WHERE session_id = OLD.id);
            DELETE FROM deepchat_dim_sessions WHERE session_id = OLD.id;
         END;",
    )
    .map_err(|e| e.to_string())?;
    for (name, operation, row) in [
        ("delete", "DELETE", "OLD"),
        ("edit", "UPDATE OF content, role, order_seq, status", "OLD"),
        ("insert", "INSERT", "NEW"),
    ] {
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS invalidate_dim_{name} AFTER {operation} ON deepchat_messages
             BEGIN
                UPDATE deepchat_dim_sessions SET invalidated = 1
                WHERE session_id = {row}.session_id AND through_order >= {row}.order_seq;
             END;
             CREATE TRIGGER IF NOT EXISTS invalidate_summary_{name} AFTER {operation} ON deepchat_messages
             BEGIN
                UPDATE deepchat_sessions SET summary_verified = 0, summary_text = NULL,
                    summary_cursor_order_seq = 1, summary_updated_at = NULL
                WHERE id = {row}.session_id AND summary_verified = 1 AND summary_cursor_order_seq >= {row}.order_seq;
             END;"
        )).map_err(|e| e.to_string())?;
    }
    ensure_column(conn, "deepchat_sessions", "timeout_ms", "INTEGER");
    ensure_column(
        conn,
        "deepchat_sessions",
        "force_interleaved_thinking_compat",
        "INTEGER",
    );
    ensure_column(
        conn,
        "deepchat_sessions",
        "image_generation_options_json",
        "TEXT",
    );
    ensure_column(
        conn,
        "deepchat_sessions",
        "video_generation_options_json",
        "TEXT",
    );
    ensure_column(
        conn,
        "deepchat_sessions",
        "memory_cursor_order_seq",
        "INTEGER",
    );

    // deepchat_pending_inputs columns matching Electron 1.2.x
    ensure_column(conn, "deepchat_pending_inputs", "consumed_at", "INTEGER");
    ensure_column(conn, "deepchat_pending_inputs", "blocking_json", "TEXT");
    ensure_column(
        conn,
        "deepchat_pending_inputs",
        "message_ids_json",
        "TEXT NOT NULL DEFAULT '[]'",
    );
    ensure_column(
        conn,
        "deepchat_pending_inputs",
        "assistant_message_id",
        "TEXT",
    );
    ensure_column(
        conn,
        "deepchat_pending_inputs",
        "retry_required_at",
        "INTEGER",
    );

    // deepchat_message_traces columns matching Electron 1.2.x
    ensure_column(
        conn,
        "deepchat_message_traces",
        "request_seq",
        "INTEGER NOT NULL DEFAULT 1",
    );
    ensure_column(conn, "deepchat_message_traces", "logical_round", "INTEGER");
    ensure_column(
        conn,
        "deepchat_message_traces",
        "physical_attempt",
        "INTEGER",
    );

    // agents optional columns
    ensure_column(conn, "agents", "source", "TEXT NOT NULL DEFAULT 'builtin'");
    ensure_column(conn, "agents", "avatar_json", "TEXT");
    ensure_column(conn, "agents", "state_json", "TEXT");

    // agent_memory_audit optional columns
    ensure_column(conn, "agent_memory_audit", "memory_ref_id", "TEXT");
    Ok(())
}

/// Replaces the Electron `agent_memory_fts` index, whose columns differ, with the current one and
/// fills it from `agent_memory`. `CREATE ... IF NOT EXISTS` keeps the old table, and every query
/// and insert on it fails.
fn rebuild_legacy_memory_fts(conn: &Connection) -> rusqlite::Result<()> {
    let columns = table_columns(conn, "agent_memory_fts");
    if columns.is_empty() || columns.contains("memory_id") {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    // Electron 1.0.x kept the index in step with triggers on `agent_memory`. The meta row describes
    // the dropped index.
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS agent_memory_fts_ai;
         DROP TRIGGER IF EXISTS agent_memory_fts_ad;
         DROP TRIGGER IF EXISTS agent_memory_fts_au;
         DROP TABLE agent_memory_fts;
         DROP TABLE IF EXISTS agent_memory_fts_meta;
         CREATE VIRTUAL TABLE agent_memory_fts USING fts5(
            memory_id UNINDEXED,
            agent_scope,
            content,
            tokenize='unicode61'
         );
         INSERT INTO agent_memory_fts (memory_id, agent_scope, content)
         SELECT id, agent_id, content FROM agent_memory
         WHERE lifecycle_state = 'active' AND superseded_by IS NULL
           AND kind NOT IN ('persona', 'working');",
    )?;
    tx.commit()
}

/// Read-only check reporting whether `app_db/agent.db` already exists, can be opened without a
/// password, and already recorded the `nsh_legacy_json_v1` migration marker.
/// Returns `false` (fail-closed) when the database does not exist, is encrypted/locked, or has
/// not completed legacy JSON import yet.
pub fn is_legacy_json_migration_completed(user_data_dir: &Path) -> bool {
    let db_path = main_db_path(user_data_dir);
    if !db_path.is_file() {
        return false;
    }
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(&db_path, flags) else {
        return false;
    };
    conn.query_row(
        "SELECT 1 FROM config_migrations WHERE id = 'nsh_legacy_json_v1'",
        [],
        |_| Ok(true),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Idempotently imports legacy Electron 1.2.x JSON config files (`app-settings.json`, `config.json`,
/// `mcp-settings.json`, `model-config.json`, `custom_prompts.json`, `system_prompts.json`,
/// `knowledge-configs.json`, `acp_agents.json`, `plugin-settings.json`, `provider_models/*.json`,
/// `chatgpt-auth/credentials.json`, `xai-grok-auth/credentials.json`) into SQLite when present.
///
/// Rolls back and leaves the migration marker unset if any legacy credential cannot be decrypted
/// (e.g. unmigrated Electron `safeStorage` ciphertext or `dcn1` mismatch), so startup/import can
/// retry safely without corrupting credentials.
pub fn migrate_legacy_electron_json_configs(
    user_data_dir: &Path,
    conn: &Connection,
    master_key: Option<&[u8; 32]>,
) -> Result<(), String> {
    let marker = "nsh_legacy_json_v1";
    let already_done: bool = conn
        .query_row(
            "SELECT 1 FROM config_migrations WHERE id = ?1",
            params![marker],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false);
    if already_done {
        return Ok(());
    }

    conn.execute_batch("SAVEPOINT nsh_legacy_json_v1")
        .map_err(|e| format!("failed starting legacy json import savepoint: {e}"))?;
    match migrate_legacy_electron_json_configs_inner(user_data_dir, conn, master_key, marker) {
        Ok(()) => {
            conn.execute_batch("RELEASE SAVEPOINT nsh_legacy_json_v1")
                .map_err(|e| format!("failed committing legacy json import savepoint: {e}"))?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT nsh_legacy_json_v1; RELEASE SAVEPOINT nsh_legacy_json_v1;",
            );
            Err(err)
        }
    }
}

fn migrate_legacy_electron_json_configs_inner(
    user_data_dir: &Path,
    conn: &Connection,
    master_key: Option<&[u8; 32]>,
    marker: &str,
) -> Result<(), String> {
    let now = now_ms();

    // 1. app-settings.json (Electron 1.2.x primary settings file) & fallback config.json
    for cfg_name in ["config.json", "app-settings.json"] {
        let p = user_data_dir.join(cfg_name);
        if let Ok(raw) = fs::read_to_string(&p)
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
        {
            for (k, v) in map {
                if k == "floatingButtonEnabled" {
                    // Gracefully ignore retired floating button switch
                    continue;
                }
                if k == "providers" {
                    if let Some(arr) = v.as_array() {
                        for (idx, prov) in arr.iter().enumerate() {
                            import_legacy_provider_entry(conn, prov, idx as i64, master_key, now)?;
                        }
                    }
                    continue;
                }
                if get_app_setting(conn, &k).is_none() {
                    let sensitive = k.to_ascii_lowercase().contains("secret")
                        || k.to_ascii_lowercase().contains("credential");
                    let stored_val = if sensitive {
                        if let Some(s) = v.as_str() {
                            let plain = try_decrypt_secret(master_key, s).map_err(|e| {
                                format!(
                                    "legacy setting '{k}' in {cfg_name} could not be decrypted: {e}"
                                )
                            })?;
                            json!(encrypt_secret(master_key, &plain))
                        } else {
                            let resolved = decrypt_or_validate_legacy_value(
                                    master_key, &v, true,
                                )
                                .map_err(|e| {
                                    format!("legacy setting '{k}' in {cfg_name} contains undecryptable secret: {e}")
                                })?;
                            json!(encrypt_secret(master_key, &resolved.to_string()))
                        }
                    } else {
                        decrypt_or_validate_legacy_value(master_key, &v, false).map_err(
                                |e| {
                                    format!("legacy setting '{k}' in {cfg_name} contains undecryptable secret: {e}")
                                },
                            )?
                    };
                    let _ = set_app_setting(conn, &k, &stored_val, sensitive);
                }
            }
        }
    }

    // 2. custom_prompts.json
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("custom_prompts.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(prompts) = v.get("prompts")
        && get_app_setting(conn, "customPrompts").is_none()
    {
        let _ = set_app_setting(conn, "customPrompts", prompts, false);
    }

    // 3. system_prompts.json
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("system_prompts.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(prompts) = v.get("prompts")
        && get_app_setting(conn, "systemPrompts").is_none()
    {
        let _ = set_app_setting(conn, "systemPrompts", prompts, false);
    }

    // 4. knowledge-configs.json
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("knowledge-configs.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(configs) = v.get("knowledgeConfigs")
        && get_app_setting(conn, "knowledgeConfigs").is_none()
    {
        let _ = set_app_setting(conn, "knowledgeConfigs", configs, false);
    }

    // 5. mcp-settings.json -> mcp_servers + mcp_settings
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("mcp-settings.json"))
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(Value::Object(servers)) = map.get("mcpServers") {
            for (idx, (name, cfg)) in servers.iter().enumerate() {
                if crate::mcp::is_plugin_owned_mcp_config(name, cfg) {
                    continue;
                }
                let _ = conn.execute(
                        "INSERT OR IGNORE INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?4)",
                        params![name, cfg.to_string(), idx as i64, now],
                    );
            }
        }
        for setting_key in [
            "mcpEnabled",
            "autoDetectNpmRegistry",
            "npmRegistryCache",
            "removedBuiltInServers",
        ] {
            if let Some(val) = map.get(setting_key) {
                let _ = conn.execute(
                        "INSERT OR IGNORE INTO mcp_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
                        params![setting_key, val.to_string(), now],
                    );
            }
        }
    }

    // 6. acp_agents.json
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("acp_agents.json"))
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(enabled) = map.get("enabled")
            && get_app_setting(conn, "acp.enabled").is_none()
        {
            let _ = set_app_setting(conn, "acp.enabled", enabled, false);
        }
        if let Some(manual) = map.get("manualAgents")
            && get_app_setting(conn, "acp.manualAgents").is_none()
        {
            let _ = set_app_setting(conn, "acp.manualAgents", manual, false);
        }
        if let Some(shared) = map.get("sharedMcpSelections")
            && get_app_setting(conn, "acp.sharedMcpSelections").is_none()
        {
            let _ = set_app_setting(conn, "acp.sharedMcpSelections", shared, false);
        }
        if let Some(reg_states) = map.get("registryStates")
            && get_app_setting(conn, "acp.registryStates").is_none()
        {
            let _ = set_app_setting(conn, "acp.registryStates", reg_states, false);
        }
        if let Some(install_states) = map.get("installStates")
            && get_app_setting(conn, "acp.installStates").is_none()
        {
            let _ = set_app_setting(conn, "acp.installStates", install_states, false);
        }
    }

    // 7. model-config.json
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("model-config.json"))
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
    {
        for (cache_key, entry) in map {
            if cache_key == "__meta__" {
                continue;
            }
            let pid = entry
                .get("providerId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mid = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let source = entry
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("user");
            if !mid.is_empty() {
                let _ = conn.execute(
                        "INSERT OR IGNORE INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                        params![cache_key, pid, mid, source, entry.to_string(), now],
                    );
            }
        }
    }

    // 8. provider_models/*.json
    let pm_dir = user_data_dir.join("provider_models");
    if let Ok(entries) = fs::read_dir(&pm_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let provider_id = stem.strip_prefix("models_").unwrap_or(stem);
            if provider_id.is_empty() {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path)
                && let Ok(val) = serde_json::from_str::<Value>(&raw)
            {
                let models = val
                    .get("models")
                    .and_then(Value::as_array)
                    .or_else(|| val.as_array());
                if let Some(arr) = models {
                    for (idx, m) in arr.iter().enumerate() {
                        let mid = m.get("id").and_then(Value::as_str).unwrap_or("");
                        if mid.is_empty() {
                            continue;
                        }
                        let name = m.get("name").and_then(Value::as_str).unwrap_or(mid);
                        let group = m.get("group").and_then(Value::as_str).unwrap_or("default");
                        let source = if m.get("isCustom").and_then(Value::as_bool).unwrap_or(false)
                        {
                            "custom"
                        } else {
                            "provider"
                        };
                        let _ = conn.execute(
                                "INSERT OR IGNORE INTO provider_models (provider_id, model_id, source, name, group_name, sort_order, model_json, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                                params![provider_id, mid, source, name, group, idx as i64, m.to_string(), now],
                            );
                    }
                }
            }
        }
    }

    // 9. plugin-settings.json
    if let Ok(raw) = fs::read_to_string(user_data_dir.join("plugin-settings.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && get_app_setting(conn, "pluginSettings.legacy").is_none()
    {
        let _ = set_app_setting(conn, "pluginSettings.legacy", &v, false);
    }

    // 10. Legacy OAuth credentials (`chatgpt-auth/credentials.json`, `xai-grok-auth/credentials.json`)
    for (pid, rel) in [
        ("chatgpt", "chatgpt-auth/credentials.json"),
        ("xai-grok", "xai-grok-auth/credentials.json"),
    ] {
        let p = user_data_dir.join(rel);
        if let Ok(raw) = fs::read_to_string(&p) {
            let parsed_oauth = match serde_json::from_str::<Value>(&raw) {
                Ok(v) => {
                    if let Some(wrapped) = v
                        .get("encryptedPayload")
                        .or_else(|| v.get("ciphertext"))
                        .or_else(|| v.get("wrapped"))
                        .and_then(Value::as_str)
                    {
                        let decrypted_raw = try_decrypt_secret(master_key, wrapped).map_err(|e| {
                            format!("legacy OAuth credentials for '{pid}' could not be decrypted: {e}")
                        })?;
                        let parsed = serde_json::from_str::<Value>(&decrypted_raw).map_err(|e| {
                            format!("legacy OAuth credentials for '{pid}' did not decrypt to valid JSON: {e}")
                        })?;
                        Some(
                            decrypt_or_validate_legacy_value(master_key, &parsed, true).map_err(
                                |e| {
                                    format!("legacy OAuth credentials for '{pid}' contain undecryptable secret: {e}")
                                },
                            )?,
                        )
                    } else {
                        Some(
                            decrypt_or_validate_legacy_value(master_key, &v, true).map_err(
                                |e| {
                                    format!("legacy OAuth credentials for '{pid}' contain undecryptable secret: {e}")
                                },
                            )?,
                        )
                    }
                }
                Err(_) => {
                    let decrypted_raw = try_decrypt_secret(master_key, &raw).map_err(|e| {
                        format!("legacy OAuth credentials for '{pid}' could not be decrypted: {e}")
                    })?;
                    match serde_json::from_str::<Value>(&decrypted_raw) {
                        Ok(parsed) => Some(
                            decrypt_or_validate_legacy_value(master_key, &parsed, true).map_err(
                                |e| {
                                    format!("legacy OAuth credentials for '{pid}' contain undecryptable secret: {e}")
                                },
                            )?,
                        ),
                        Err(_) => None,
                    }
                }
            };
            if let Some(parsed) = parsed_oauth
                && parsed
                    .get("accessToken")
                    .or_else(|| parsed.get("access_token"))
                    .is_some()
            {
                let enc = encrypt_secret(master_key, &parsed.to_string());
                let _ = conn.execute(
                        "INSERT OR IGNORE INTO oauth_sessions (provider_id, state, encrypted_tokens, metadata_json, expires_at, updated_at)
                         VALUES (?1, 'authenticated', ?2, '{}', NULL, ?3)",
                        params![pid, enc, now],
                    );
            }
        }
    }

    conn.execute(
        "INSERT OR IGNORE INTO config_migrations (id, applied_at) VALUES (?1, ?2)",
        params![marker, now],
    )
    .map_err(|e| format!("failed recording legacy json import marker: {e}"))?;
    Ok(())
}

/// One-time safe cleanup removing stale plugin-owned MCP rows from SQLite `mcp_servers` so
/// plugin-managed servers never leak into generic MCP Settings.
/// Only removes rows explicitly classified as plugin-owned by `is_plugin_owned_mcp_config`;
/// unparseable or ambiguous rows are preserved.
pub fn cleanup_stale_plugin_mcp_rows(conn: &Connection) {
    let marker = "nsh_cleanup_plugin_mcp_v1";
    let already_done: bool = conn
        .query_row(
            "SELECT 1 FROM config_migrations WHERE id = ?1",
            params![marker],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false);
    if already_done {
        return;
    }

    let mut to_delete: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name, config_json FROM mcp_servers")
        && let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    {
        for (name, raw) in rows.flatten() {
            let is_plugin_owned = serde_json::from_str::<Value>(&raw)
                .ok()
                .is_some_and(|cfg| crate::mcp::is_plugin_owned_mcp_config(&name, &cfg));
            if is_plugin_owned {
                to_delete.push(name);
            }
        }
    }
    for name in to_delete {
        let _ = conn.execute("DELETE FROM mcp_servers WHERE name = ?1", params![name]);
    }
    let _ = conn.execute(
        "INSERT OR IGNORE INTO config_migrations (id, applied_at) VALUES (?1, ?2)",
        params![marker, now_ms()],
    );
}

fn import_legacy_provider_entry(
    conn: &Connection,
    prov: &Value,
    sort_order: i64,
    master_key: Option<&[u8; 32]>,
    now: i64,
) -> Result<(), String> {
    let Some(id) = prov
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let name = prov.get("name").and_then(Value::as_str).unwrap_or(id);
    let api_type = prov
        .get("apiType")
        .and_then(Value::as_str)
        .unwrap_or("openai-compatible");
    let base_url = prov.get("baseUrl").and_then(Value::as_str).unwrap_or("");
    let enabled = prov
        .get("enable")
        .or_else(|| prov.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let custom = prov.get("custom").and_then(Value::as_bool).unwrap_or(false);
    let cap_pid = prov.get("capabilityProviderId").and_then(Value::as_str);
    let raw_key = prov.get("apiKey").and_then(Value::as_str).unwrap_or("");
    let plain_key = try_decrypt_secret(master_key, raw_key).map_err(|e| {
        format!("provider '{id}' apiKey could not be decrypted during legacy import: {e}")
    })?;
    let enc_key = if plain_key.is_empty() {
        String::new()
    } else {
        encrypt_secret(master_key, &plain_key)
    };
    // Never leak plaintext apiKey into provider_json!
    let mut sanitized = prov.clone();
    if let Some(obj) = sanitized.as_object_mut() {
        obj.remove("apiKey");
    }
    let sanitized =
        decrypt_or_validate_legacy_value(master_key, &sanitized, false).map_err(|e| {
            format!("provider '{id}' contains undecryptable legacy secret during import: {e}")
        })?;
    let _ = conn.execute(
        "INSERT OR IGNORE INTO providers (id, name, api_type, api_key, base_url, enabled, custom, capability_provider_id, sort_order, provider_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
        params![
            id,
            name,
            api_type,
            enc_key,
            base_url,
            if enabled { 1 } else { 0 },
            if custom { 1 } else { 0 },
            cap_pid,
            sort_order,
            sanitized.to_string(),
            now,
        ],
    );
    Ok(())
}

// Native databases originally stored the prompt and result in payload_json and
// summary. Keep those columns when upgrading, and preserve Electron turn IDs,
// receipts and foreign keys. Only new turns can be bound to a Dim parent.
fn ensure_delegation_schema(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let turns = table_columns(&tx, "live_delegation_turns");
    if !turns.contains("turn_id") {
        tx.execute_batch(
            "ALTER TABLE live_delegation_turns ADD COLUMN turn_id TEXT;
             ALTER TABLE live_delegation_turns ADD COLUMN kind TEXT;
             ALTER TABLE live_delegation_turns ADD COLUMN prompt TEXT;
             ALTER TABLE live_delegation_turns ADD COLUMN result_summary TEXT;
             ALTER TABLE live_delegation_turns ADD COLUMN started_at INTEGER;
             ALTER TABLE live_delegation_turns ADD COLUMN completed_at INTEGER;
             CREATE UNIQUE INDEX idx_live_delegation_turn_id ON live_delegation_turns(turn_id);
             UPDATE live_delegation_turns SET
                 turn_id=delegation_id||'-turn-'||seq,
                 kind=CASE WHEN seq=1 THEN 'initial' ELSE 'follow_up' END,
                 prompt=coalesce(nullif(CASE WHEN json_valid(payload_json)
                     THEN json_extract(payload_json,'$.prompt') END,''),'Delegated task'),
                 result_summary=summary,
                 started_at=CASE WHEN status!='queued' THEN created_at END,
                 completed_at=CASE WHEN status IN ('completed','cancelled','failed','interrupted')
                     THEN updated_at END;",
        )?;
    }
    for (column, ty) in [
        ("tape_receipt_json", "TEXT"),
        ("effect_state", "TEXT NOT NULL DEFAULT 'none'"),
        ("effect_evidence_json", "TEXT"),
        ("result_ref_json", "TEXT"),
        ("evaluation_json", "TEXT"),
        ("evaluation_ref_json", "TEXT"),
        ("dim_request_id", "TEXT"),
        ("parent_message_id", "TEXT"),
    ] {
        if !turns.contains(column) {
            tx.execute_batch(&format!(
                "ALTER TABLE live_delegation_turns ADD COLUMN {column} {ty}"
            ))?;
        }
    }
    // Earlier native hosts could leave several turns marked active. Only
    // the latest can be resumed or interrupted. Keep all prompts, effects and
    // results, and never mint a report for an obsolete, unbound turn.
    tx.execute_batch(
        "UPDATE live_delegation_turns AS old
         SET status='interrupted', completed_at=coalesce(completed_at, updated_at)
         WHERE old.dim_request_id IS NULL
           AND old.status IN ('queued','running','waiting_permission','waiting_question')
           AND EXISTS (SELECT 1 FROM live_delegation_turns newer
                       WHERE newer.delegation_id=old.delegation_id AND newer.seq>old.seq);",
    )?;
    // Electron's consumed_by_turn_id references a child turn, not a Dim run.
    if !table_columns(&tx, "live_delegation_events").contains("consumed_by_dim_run") {
        tx.execute_batch("ALTER TABLE live_delegation_events ADD COLUMN consumed_by_dim_run TEXT")?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_pending_child_reports
         ON live_delegation_events(parent_session_id, event_id)
         WHERE direction='child_to_parent';",
    )?;
    tx.commit()
}

/// Idempotent full DeepChat schema DDL strictly matching Electron 1.2.x (`schemaCatalog.ts`).
pub fn ensure_core_schema(conn: &Connection) -> Result<(), String> {
    let ddl = r#"
        CREATE TABLE IF NOT EXISTS app_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            sensitive INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS config_migrations (
            id TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS settings_activity (
            id TEXT PRIMARY KEY,
            category TEXT NOT NULL,
            action TEXT NOT NULL,
            target_type TEXT NOT NULL,
            target_id TEXT,
            target_label TEXT NOT NULL DEFAULT '',
            route_name TEXT,
            route_params_json TEXT NOT NULL DEFAULT '{}',
            summary_key TEXT NOT NULL,
            summary_params_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS legacy_import_status (
            import_key TEXT PRIMARY KEY,
            status TEXT NOT NULL CHECK(status IN ('idle', 'running', 'completed', 'failed', 'skipped')),
            source_db_path TEXT NOT NULL,
            started_at INTEGER DEFAULT NULL,
            finished_at INTEGER DEFAULT NULL,
            imported_sessions INTEGER NOT NULL DEFAULT 0,
            imported_messages INTEGER NOT NULL DEFAULT 0,
            imported_search_results INTEGER NOT NULL DEFAULT 0,
            error TEXT DEFAULT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS providers (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            api_type TEXT NOT NULL,
            api_key TEXT NOT NULL DEFAULT '',
            base_url TEXT NOT NULL DEFAULT '',
            enabled INTEGER NOT NULL DEFAULT 0,
            custom INTEGER NOT NULL DEFAULT 0,
            capability_provider_id TEXT,
            sort_order INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER,
            provider_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_providers_sort_order ON providers(sort_order);

        CREATE TABLE IF NOT EXISTS provider_models (
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            source TEXT NOT NULL DEFAULT 'provider',
            name TEXT NOT NULL,
            group_name TEXT NOT NULL DEFAULT 'default',
            sort_order INTEGER NOT NULL DEFAULT 0,
            model_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (provider_id, model_id, source)
        );
        CREATE INDEX IF NOT EXISTS idx_provider_models_provider ON provider_models(provider_id, sort_order);

        CREATE TABLE IF NOT EXISTS model_configs (
            cache_key TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            source TEXT,
            config_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS model_status (
            status_key TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS provider_catalog_state (
            provider_id TEXT PRIMARY KEY,
            revision INTEGER NOT NULL DEFAULT 0,
            fetched_at INTEGER,
            source TEXT,
            last_refresh_reason TEXT,
            last_error_code TEXT,
            last_error_at INTEGER,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agents (
            id TEXT PRIMARY KEY,
            agent_type TEXT NOT NULL DEFAULT 'deepchat',
            source TEXT NOT NULL DEFAULT 'builtin',
            name TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            protected INTEGER NOT NULL DEFAULT 0,
            description TEXT,
            icon TEXT,
            avatar_json TEXT,
            config_json TEXT,
            state_json TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agent_catalog_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_projects (
            path TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            icon TEXT,
            last_accessed_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_environments (
            path TEXT PRIMARY KEY,
            session_count INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_environment_preferences (
            path TEXT PRIMARY KEY,
            status TEXT NOT NULL DEFAULT 'active'
              CHECK (status IN ('active', 'archived', 'removed')),
            sort_order INTEGER NOT NULL DEFAULT 2147483647,
            archived_at INTEGER,
            removed_at INTEGER,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS new_sessions (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            title TEXT NOT NULL,
            project_dir TEXT,
            is_pinned INTEGER DEFAULT 0,
            is_draft INTEGER NOT NULL DEFAULT 0,
            active_skills TEXT NOT NULL DEFAULT '[]',
            disabled_agent_tools TEXT NOT NULL DEFAULT '[]',
            subagent_enabled INTEGER NOT NULL DEFAULT 0,
            session_kind TEXT NOT NULL DEFAULT 'regular',
            parent_session_id TEXT,
            subagent_meta_json TEXT,
            orchestration_policy TEXT NOT NULL DEFAULT 'explicit',
            tool_mode_override TEXT,
            revision INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_new_sessions_agent ON new_sessions(agent_id);
        CREATE INDEX IF NOT EXISTS idx_new_sessions_updated ON new_sessions(updated_at DESC);

        CREATE TABLE IF NOT EXISTS session_reference_epochs (
            session_id TEXT PRIMARY KEY,
            epoch TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS deepchat_sessions (
            id TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            permission_mode TEXT NOT NULL DEFAULT 'full_access',
            system_prompt TEXT,
            temperature REAL,
            top_p REAL,
            context_length INTEGER,
            max_tokens INTEGER,
            thinking_budget INTEGER,
            reasoning_effort TEXT,
            reasoning_visibility TEXT,
            verbosity TEXT,
            summary_text TEXT,
            summary_cursor_order_seq INTEGER NOT NULL DEFAULT 1,
            summary_updated_at INTEGER,
            summary_verified INTEGER NOT NULL DEFAULT 0,
            timeout_ms INTEGER,
            force_interleaved_thinking_compat INTEGER,
            image_generation_options_json TEXT,
            video_generation_options_json TEXT,
            memory_cursor_order_seq INTEGER
        );

        CREATE TABLE IF NOT EXISTS deepchat_messages (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            order_seq INTEGER NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            status TEXT DEFAULT 'pending',
            is_context_edge INTEGER DEFAULT 0,
            metadata TEXT DEFAULT '{}',
            dim_context TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_deepchat_messages_session ON deepchat_messages(session_id, order_seq);

        CREATE TABLE IF NOT EXISTS deepchat_skill_drafts (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            files TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_skill_draft_message ON deepchat_skill_drafts(message_id);

        CREATE TABLE IF NOT EXISTS deepchat_dim_sessions (
            session_id TEXT PRIMARY KEY,
            dim_id TEXT NOT NULL UNIQUE,
            config TEXT NOT NULL,
            through_order INTEGER NOT NULL DEFAULT 0,
            head INTEGER NOT NULL DEFAULT 0,
            invalidated INTEGER NOT NULL DEFAULT 0,
            open_run TEXT
        );
        CREATE TABLE IF NOT EXISTS deepchat_dim_events (
            dim_id TEXT NOT NULL,
            branch TEXT NOT NULL,
            sequence INTEGER NOT NULL,
            event_id TEXT NOT NULL,
            run_id TEXT,
            input_order INTEGER,
            request_base TEXT,
            record BLOB NOT NULL,
            PRIMARY KEY(dim_id, branch, sequence),
            UNIQUE(dim_id, branch, event_id)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS idx_dim_run ON deepchat_dim_events(dim_id, run_id);
        CREATE TABLE IF NOT EXISTS deepchat_assistant_blocks (
            message_id TEXT NOT NULL,
            block_index INTEGER NOT NULL,
            block_type TEXT NOT NULL,
            status TEXT NOT NULL,
            text_content TEXT,
            tool_call_id TEXT,
            tool_name TEXT,
            tool_params TEXT,
            tool_response TEXT,
            action_type TEXT,
            image_mime_type TEXT,
            reasoning_start_at INTEGER,
            reasoning_end_at INTEGER,
            extra_json TEXT,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (message_id, block_index)
        );

        CREATE TABLE IF NOT EXISTS deepchat_message_traces (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            provider_id TEXT NOT NULL DEFAULT '',
            model_id TEXT NOT NULL DEFAULT '',
            request_seq INTEGER NOT NULL DEFAULT 1,
            endpoint TEXT NOT NULL DEFAULT '',
            headers_json TEXT NOT NULL DEFAULT '{}',
            body_json TEXT NOT NULL DEFAULT '{}',
            truncated INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            logical_round INTEGER,
            physical_attempt INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_message_traces_msg ON deepchat_message_traces(message_id);

        CREATE TABLE IF NOT EXISTS deepchat_message_search_results (
            id TEXT PRIMARY KEY,
            message_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            results_json TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS deepchat_pending_inputs (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            mode TEXT NOT NULL DEFAULT 'queue',
            state TEXT NOT NULL DEFAULT 'pending',
            payload_json TEXT NOT NULL,
            queue_order INTEGER,
            claimed_at INTEGER,
            consumed_at INTEGER,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            blocking_json TEXT,
            message_ids_json TEXT NOT NULL DEFAULT '[]',
            assistant_message_id TEXT,
            retry_required_at INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_pending_inputs_session ON deepchat_pending_inputs(session_id, queue_order);

        CREATE TABLE IF NOT EXISTS deepchat_usage_stats (
            usage_id TEXT PRIMARY KEY,
            message_id TEXT,
            usage_category TEXT NOT NULL DEFAULT 'chat',
            compaction_attempt_id TEXT,
            provider_call_id TEXT,
            provider_call_seq INTEGER,
            session_id TEXT NOT NULL,
            usage_date TEXT NOT NULL,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            input_tokens INTEGER,
            output_tokens INTEGER,
            total_tokens INTEGER,
            cached_input_tokens INTEGER,
            cache_write_input_tokens INTEGER,
            source TEXT NOT NULL DEFAULT 'live',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_usage_stats_date ON deepchat_usage_stats(usage_date);

        CREATE TABLE IF NOT EXISTS deepchat_tape_entries (
            session_id TEXT NOT NULL,
            entry_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            name TEXT,
            source_type TEXT,
            source_id TEXT,
            source_seq INTEGER,
            provenance_key TEXT,
            payload_json TEXT NOT NULL DEFAULT '{}',
            meta_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            PRIMARY KEY (session_id, entry_id)
        );
        CREATE INDEX IF NOT EXISTS idx_tape_entries_session ON deepchat_tape_entries(session_id, entry_id);

        CREATE TABLE IF NOT EXISTS deepchat_session_metadata (
            session_id TEXT PRIMARY KEY,
            source TEXT NOT NULL DEFAULT 'manual',
            metadata_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS live_delegations (
            delegation_id TEXT PRIMARY KEY,
            parent_session_id TEXT NOT NULL,
            child_session_id TEXT UNIQUE,
            slot_id TEXT NOT NULL DEFAULT 'default',
            target_agent_id TEXT NOT NULL DEFAULT 'deepchat',
            title TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'running',
            last_turn_seq INTEGER NOT NULL DEFAULT 0,
            last_summary TEXT,
            last_error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            revision INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_live_delegations_parent ON live_delegations(parent_session_id, updated_at DESC);

        CREATE TABLE IF NOT EXISTS live_delegation_turns (
            turn_id TEXT PRIMARY KEY,
            delegation_id TEXT NOT NULL REFERENCES live_delegations(delegation_id) ON DELETE CASCADE,
            seq INTEGER NOT NULL,
            kind TEXT NOT NULL,
            prompt TEXT NOT NULL,
            status TEXT NOT NULL,
            result_summary TEXT,
            error TEXT,
            tape_receipt_json TEXT,
            created_at INTEGER NOT NULL,
            started_at INTEGER,
            updated_at INTEGER NOT NULL,
            completed_at INTEGER,
            effect_state TEXT NOT NULL DEFAULT 'none',
            effect_evidence_json TEXT,
            result_ref_json TEXT,
            evaluation_json TEXT,
            evaluation_ref_json TEXT,
            UNIQUE (delegation_id, seq)
        );

        CREATE TABLE IF NOT EXISTS live_delegation_events (
            event_id INTEGER PRIMARY KEY AUTOINCREMENT,
            delegation_id TEXT NOT NULL,
            parent_session_id TEXT NOT NULL DEFAULT '',
            direction TEXT NOT NULL DEFAULT 'outbound',
            kind TEXT NOT NULL DEFAULT 'event',
            content TEXT NOT NULL DEFAULT '',
            related_turn_id TEXT REFERENCES live_delegation_turns(turn_id) ON DELETE SET NULL,
            consumed_by_turn_id TEXT REFERENCES live_delegation_turns(turn_id) ON DELETE SET NULL,
            created_at INTEGER NOT NULL,
            evaluation_json TEXT,
            evaluation_ref_json TEXT
        );

        CREATE TABLE IF NOT EXISTS agent_memory (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            user_scope TEXT,
            scope_type TEXT NOT NULL DEFAULT 'agent',
            scope_id TEXT,
            kind TEXT NOT NULL DEFAULT 'semantic',
            category TEXT,
            content TEXT NOT NULL,
            importance REAL NOT NULL DEFAULT 0.5,
            status TEXT NOT NULL DEFAULT 'embedded',
            lifecycle_state TEXT NOT NULL DEFAULT 'active',
            embedding_state TEXT NOT NULL DEFAULT 'ready',
            source_session TEXT,
            source_entry_ids TEXT,
            superseded_by TEXT,
            confidence REAL,
            temporal_kind TEXT NOT NULL DEFAULT 'atemporal',
            valid_from INTEGER,
            valid_until INTEGER,
            temporal_confidence REAL,
            temporal_precision TEXT,
            temporal_timezone TEXT,
            conflict_state TEXT,
            conflict_with TEXT,
            persona_state TEXT,
            is_anchor INTEGER NOT NULL DEFAULT 0,
            provenance_key TEXT,
            created_at INTEGER NOT NULL,
            last_accessed INTEGER,
            access_count INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_agent_memory_agent_created ON agent_memory(agent_id, status, created_at DESC);

        CREATE VIRTUAL TABLE IF NOT EXISTS agent_memory_fts USING fts5(
            memory_id UNINDEXED,
            agent_scope,
            content,
            tokenize='unicode61'
        );

        CREATE TABLE IF NOT EXISTS agent_memory_tombstone (
            agent_id TEXT NOT NULL,
            identity_kind TEXT NOT NULL CHECK (identity_kind IN ('provenance', 'content')),
            identity_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            reason TEXT NOT NULL CHECK (reason IN ('selective_delete', 'agent_clear')),
            PRIMARY KEY (agent_id, identity_kind, identity_hash)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS agent_memory_audit (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            event_type TEXT NOT NULL,
            actor_type TEXT NOT NULL DEFAULT 'system',
            session_id TEXT,
            input_refs_json TEXT NOT NULL DEFAULT '{}',
            output_refs_json TEXT NOT NULL DEFAULT '{}',
            model_provider_id TEXT,
            model_id TEXT,
            status TEXT NOT NULL DEFAULT 'succeeded',
            reason TEXT,
            created_at INTEGER NOT NULL,
            memory_ref_id TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_memory_audit_agent ON agent_memory_audit(agent_id, created_at DESC);

        CREATE TABLE IF NOT EXISTS agent_memory_directive (
            agent_id TEXT NOT NULL,
            id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('instruction', 'suppress_topic')),
            status TEXT NOT NULL CHECK (status IN ('draft', 'active', 'rejected')),
            source TEXT NOT NULL CHECK (source IN ('explicit_user', 'manual', 'derived_suggestion')),
            content TEXT NOT NULL,
            normalized_topic TEXT,
            identity_hash TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (agent_id, id),
            UNIQUE (agent_id, kind, identity_hash)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS mcp_servers (
            name TEXT PRIMARY KEY,
            config_json TEXT NOT NULL,
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mcp_settings (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS cron_jobs (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT,
            enabled INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'disabled',
            cron_expr TEXT NOT NULL DEFAULT '',
            timezone TEXT NOT NULL DEFAULT 'UTC',
            agent_id TEXT,
            next_run_at INTEGER,
            misfire_policy TEXT NOT NULL DEFAULT 'skip',
            max_catch_up_runs INTEGER,
            schedule_error TEXT,
            task_prompt TEXT NOT NULL DEFAULT '',
            task_system_instruction TEXT,
            task_output_mode TEXT NOT NULL DEFAULT 'final_message',
            model_policy TEXT NOT NULL DEFAULT 'follow_agent',
            tool_policy TEXT NOT NULL DEFAULT 'follow_agent',
            permission_policy TEXT NOT NULL DEFAULT 'follow_agent',
            session_mode TEXT NOT NULL DEFAULT 'new_session',
            reuse_session_id TEXT,
            runtime_json TEXT NOT NULL DEFAULT '{}',
            agent_snapshot_json TEXT,
            delivery_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS cron_job_runs (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            session_id TEXT,
            scheduled_at INTEGER NOT NULL DEFAULT 0,
            queued_at INTEGER NOT NULL DEFAULT 0,
            started_at INTEGER,
            completed_at INTEGER,
            status TEXT NOT NULL DEFAULT 'queued',
            reason TEXT NOT NULL DEFAULT 'scheduled',
            output_message_id TEXT,
            output_preview TEXT,
            error TEXT,
            claimed_at INTEGER,
            claim_owner TEXT,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_cron_runs_job_started ON cron_job_runs(job_id, created_at DESC);

        CREATE TABLE IF NOT EXISTS cron_job_deliveries (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            run_id TEXT NOT NULL,
            target_type TEXT NOT NULL DEFAULT 'remote',
            target_json TEXT NOT NULL DEFAULT '{}',
            status TEXT NOT NULL DEFAULT 'sent',
            remote_message_id TEXT,
            error TEXT,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS acp_sessions (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            workdir TEXT,
            remote_session_id TEXT,
            fingerprint TEXT,
            status TEXT NOT NULL DEFAULT 'idle',
            config_json TEXT NOT NULL DEFAULT '{}',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS acp_turns (
            id TEXT PRIMARY KEY,
            acp_session_id TEXT NOT NULL DEFAULT '',
            conversation_id TEXT NOT NULL DEFAULT '',
            user_message_id TEXT,
            status TEXT NOT NULL DEFAULT 'active',
            stop_reason TEXT,
            started_at INTEGER NOT NULL DEFAULT 0,
            completed_at INTEGER,
            prompt TEXT NOT NULL DEFAULT '',
            response_json TEXT NOT NULL DEFAULT '{}'
        );

        CREATE TABLE IF NOT EXISTS sync_tombstones (
            entity_type TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            device_id TEXT NOT NULL,
            deleted_at INTEGER NOT NULL,
            PRIMARY KEY (entity_type, entity_id)
        );

        CREATE TABLE IF NOT EXISTS sync_host_devices (
            device_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            token_hash TEXT NOT NULL,
            writable INTEGER NOT NULL DEFAULT 0,
            revoked INTEGER NOT NULL DEFAULT 0,
            expires_at INTEGER,
            requested_write INTEGER NOT NULL DEFAULT 0,
            last_seen_at INTEGER,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS sync_host_audit (
            id TEXT PRIMARY KEY,
            device_id TEXT,
            action TEXT NOT NULL,
            status TEXT NOT NULL,
            detail TEXT,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS oauth_sessions (
            provider_id TEXT PRIMARY KEY,
            state TEXT NOT NULL,
            encrypted_tokens TEXT NOT NULL DEFAULT '',
            metadata_json TEXT NOT NULL DEFAULT '{}',
            expires_at INTEGER,
            updated_at INTEGER NOT NULL
        );
        "#;

    for raw_stmt in ddl.split(';') {
        let stmt = raw_stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        let upper = stmt.to_ascii_uppercase();
        if upper.starts_with("CREATE INDEX") {
            let _ = conn.execute_batch(&format!("{stmt};"));
        } else {
            conn.execute_batch(&format!("{stmt};"))
                .map_err(|e| format!("failed ensuring core schema ({e}): {stmt}"))?;
        }
    }

    ensure_delegation_schema(conn)
        .map_err(|e| format!("failed ensuring delegation schema: {e}"))?;
    crate::sessions::ensure_html_render_panels_table(conn)?;
    // Apply the same cleanup to single, bulk, draft, and synchronized deletions.
    crate::scheduler::ensure_scheduled_triggers_table(conn)?;
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS delete_skill_drafts AFTER DELETE ON deepchat_messages
         BEGIN
             DELETE FROM deepchat_skill_drafts WHERE message_id = OLD.id;
         END;
         CREATE TRIGGER IF NOT EXISTS delete_session_reference_epoch AFTER DELETE ON new_sessions
         BEGIN
             DELETE FROM session_reference_epochs WHERE session_id = OLD.id;
         END;
         CREATE TRIGGER IF NOT EXISTS delete_session_dependents AFTER DELETE ON new_sessions
         BEGIN
             DELETE FROM deepchat_html_render_panels WHERE session_id = OLD.id;
             DELETE FROM scheduled_triggers WHERE session_id = OLD.id;
         END;",
    )
    .map_err(|e| format!("failed ensuring session cleanup: {e}"))?;
    crate::skills::purge_expired_drafts(conn)?;

    // Seed built-in default DeepChat agent if none exists.
    let now = now_ms();
    let _ = conn.execute(
        "INSERT OR IGNORE INTO agents (id, agent_type, source, name, enabled, protected, description, icon, config_json, created_at, updated_at)
         VALUES ('deepchat', 'deepchat', 'builtin', 'DeepChat', 1, 1, 'Default DeepChat assistant', 'bot', '{}', ?1, ?1)",
        params![now],
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_delegation_upgrade_preserves_history_without_replaying_reports() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE live_delegation_turns (
                delegation_id TEXT NOT NULL, seq INTEGER NOT NULL, status TEXT NOT NULL,
                summary TEXT, error TEXT, payload_json TEXT NOT NULL DEFAULT '{}',
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                PRIMARY KEY (delegation_id, seq)
            );
            INSERT INTO live_delegation_turns VALUES
                ('d', 1, 'completed', 'done', NULL, '{"prompt":"check"}', 12, 16),
                ('d', 2, 'queued', NULL, NULL, '{"prompt":"more"}', 17, 17),
                ('busy', 1, 'running', 'partial', NULL, '{"prompt":"first"}', 20, 22),
                ('busy', 2, 'running', NULL, NULL, '{"prompt":"second"}', 25, 25);"#,
        )
        .unwrap();
        ensure_core_schema(&db).unwrap();
        db.execute(
            "INSERT INTO live_delegation_events
             (delegation_id, parent_session_id, direction, kind, related_turn_id, created_at)
             VALUES ('d','parent','child_to_parent','turn_completed','d-turn-1',16)",
            [],
        )
        .unwrap();
        ensure_core_schema(&db).unwrap();
        let preserved: bool = db
            .query_row(
                "SELECT count(*) = 2 FROM live_delegation_turns
             WHERE parent_message_id IS NULL AND dim_request_id IS NULL AND (
                (seq=1 AND turn_id='d-turn-1' AND prompt='check' AND kind='initial'
                  AND result_summary='done' AND completed_at=16) OR
                (seq=2 AND turn_id='d-turn-2' AND prompt='more' AND kind='follow_up'
                  AND started_at IS NULL AND completed_at IS NULL))",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(preserved);
        let reconciled: bool = db
            .query_row(
                "SELECT count(*)=2 FROM live_delegation_turns WHERE delegation_id='busy' AND
             ((seq=1 AND status='interrupted' AND completed_at=22 AND result_summary='partial')
              OR (seq=2 AND status='running' AND completed_at IS NULL))",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(reconciled);
    }

    #[test]
    fn electron_memory_index_is_rebuilt_once_on_open() {
        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageRuntime::start(tmp.path().to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, None).unwrap();
        let sql = |sql: &str| {
            with_main_db(&storage, &handle, |conn| {
                conn.execute_batch(sql).map_err(|e| e.to_string())
            })
            .unwrap()
        };
        let indexed = || {
            with_main_db(&storage, &handle, |conn| {
                conn.query_row(
                    "SELECT group_concat(memory_id) FROM agent_memory_fts
                     WHERE agent_scope = 'a' AND agent_memory_fts MATCH 'tea'",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .map_err(|e| e.to_string())
            })
            .unwrap()
        };
        sql("DROP TABLE agent_memory_fts;
             CREATE VIRTUAL TABLE agent_memory_fts USING fts5(
                content, agent_id, content='agent_memory', content_rowid='rowid',
                tokenize='trigram'
             );
             CREATE TRIGGER agent_memory_fts_ai AFTER INSERT ON agent_memory BEGIN
                INSERT INTO agent_memory_fts(rowid, content, agent_id)
                VALUES (new.rowid, new.content, new.agent_id);
             END;
             INSERT INTO agent_memory
                (id, agent_id, kind, content, lifecycle_state, superseded_by, created_at)
             VALUES ('kept', 'a', 'semantic', 'likes green tea', 'active', NULL, 1),
                    ('archived', 'a', 'semantic', 'likes tea', 'archived', NULL, 1),
                    ('replaced', 'a', 'semantic', 'likes tea', 'active', 'kept', 1),
                    ('persona', 'a', 'persona', 'likes tea', 'active', NULL, 1);");

        open_main_db_handle(&storage, None, None).unwrap();
        assert_eq!(indexed().as_deref(), Some("kept"));

        // The old trigger is gone, and a current index is left as it is.
        sql(
            "INSERT INTO agent_memory (id, agent_id, content, created_at)
             VALUES ('later', 'a', 'likes black tea', 2);",
        );
        open_main_db_handle(&storage, None, None).unwrap();
        assert_eq!(indexed().as_deref(), Some("kept"));
    }

    fn make_binary_dcn1(key: &[u8; 32], plaintext: &str) -> String {
        let cipher = Aes256Gcm::new_from_slice(key).unwrap();
        let nonce_bytes = [7u8; 12];
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
            .unwrap();
        let mut out = Vec::from(DCN1_MAGIC.as_slice());
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        BASE64.encode(out)
    }

    fn make_fake_electron_v10_blob() -> String {
        let mut raw = Vec::from(b"v10".as_slice());
        raw.extend_from_slice(&[0xab; 32]);
        BASE64.encode(raw)
    }

    fn make_fake_windows_dpapi_blob() -> String {
        let mut raw = Vec::from(WINDOWS_DPAPI_HEADER);
        raw.extend_from_slice(&[0xcd; 32]);
        BASE64.encode(raw)
    }

    fn has_migration_marker(conn: &Connection, marker: &str) -> bool {
        conn.query_row(
            "SELECT 1 FROM config_migrations WHERE id = ?1",
            params![marker],
            |_| Ok(true),
        )
        .optional()
        .unwrap()
        .unwrap_or(false)
    }

    #[test]
    fn legacy_import_preserves_unicode_across_secret_prefix_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        ensure_core_schema(&conn).unwrap();

        // The byte lengths of "enc:" and "safeStorage:" fall inside 任 in these values.
        let prompts = json!([{"name": "新任务", "content": "Summarize 任务"}]);
        fs::write(
            dir.path().join("app-settings.json"),
            json!({"customPrompts": prompts}).to_string(),
        )
        .unwrap();

        migrate_legacy_electron_json_configs(dir.path(), &conn, None).unwrap();
        assert_eq!(get_app_setting(&conn, "customPrompts"), Some(prompts));
        assert!(has_migration_marker(&conn, "nsh_legacy_json_v1"));
    }

    #[test]
    fn refuses_undecryptable_legacy_and_dcn1_secrets_and_leaves_import_pending_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        ensure_core_schema(&conn).unwrap();

        let current_key = [0x11u8; 32];
        let wrong_key = [0x22u8; 32];

        // Verify strict rejection across all legacy/undecryptable encodings.
        assert!(try_decrypt_secret(Some(&current_key), &make_fake_electron_v10_blob()).is_err());
        assert!(try_decrypt_secret(Some(&current_key), &make_fake_windows_dpapi_blob()).is_err());
        assert!(try_decrypt_secret(Some(&current_key), "safeStorage:ZmFrZQ==").is_err());
        assert!(
            try_decrypt_secret(
                Some(&current_key),
                &format!("enc:{}", BASE64.encode([0x55u8; 24]))
            )
            .is_err()
        );
        let wrong_dcn1 = encrypt_secret(Some(&wrong_key), "sk-secret");
        assert!(try_decrypt_secret(Some(&current_key), &wrong_dcn1).is_err());
        assert!(try_decrypt_secret(None, &make_binary_dcn1(&current_key, "sk-secret")).is_err());
        assert_eq!(
            try_decrypt_secret(Some(&current_key), "sk-plain-key").unwrap(),
            "sk-plain-key"
        );

        // 1. Unmigrated Electron v10 ciphertext in app-settings.json must abort import, never
        //    store ciphertext in providers, and leave nsh_legacy_json_v1 unset.
        let legacy_v10 = make_fake_electron_v10_blob();
        fs::write(
            dir.path().join("app-settings.json"),
            json!({
                "providers": [{
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": legacy_v10,
                    "enable": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        let err = migrate_legacy_electron_json_configs(dir.path(), &conn, Some(&current_key))
            .unwrap_err();
        assert!(
            err.contains("safeStorage") || err.contains("could not be decrypted"),
            "unexpected err: {err}"
        );
        let prov_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM providers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(prov_count, 0);
        assert!(!has_migration_marker(&conn, "nsh_legacy_json_v1"));

        // 2. Undecryptable dcn1: ciphertext (encrypted under wrong key) must also abort import
        //    and leave nsh_legacy_json_v1 unset.
        fs::write(
            dir.path().join("app-settings.json"),
            json!({
                "providers": [{
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": wrong_dcn1,
                    "enable": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            migrate_legacy_electron_json_configs(dir.path(), &conn, Some(&current_key)).is_err()
        );
        let prov_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM providers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(prov_count, 0);
        assert!(!has_migration_marker(&conn, "nsh_legacy_json_v1"));

        // 3. Undecryptable legacy OAuth payload must also roll back everything (including valid
        //    providers written earlier in the same import) and leave nsh_legacy_json_v1 unset.
        let valid_dcn1_key = make_binary_dcn1(&current_key, "sk-recovered-real-key");
        fs::write(
            dir.path().join("app-settings.json"),
            json!({
                "providers": [{
                    "id": "openai",
                    "name": "OpenAI",
                    "apiType": "openai",
                    "apiKey": valid_dcn1_key,
                    "enable": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("chatgpt-auth")).unwrap();
        fs::write(
            dir.path().join("chatgpt-auth/credentials.json"),
            json!({
                "storage": "safeStorage",
                "encryptedPayload": make_fake_electron_v10_blob()
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            migrate_legacy_electron_json_configs(dir.path(), &conn, Some(&current_key)).is_err()
        );
        let prov_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM providers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(prov_count, 0);
        assert!(!has_migration_marker(&conn, "nsh_legacy_json_v1"));

        // 4. Once OAuth credentials are migrated to decryptable dcn1, retrying imports both
        //    provider and OAuth credentials cleanly and records nsh_legacy_json_v1.
        let oauth_payload =
            make_binary_dcn1(&current_key, r#"{"accessToken":"tok-recovered-123"}"#);
        fs::write(
            dir.path().join("chatgpt-auth/credentials.json"),
            json!({
                "storage": "safeStorage",
                "encryptedPayload": oauth_payload
            })
            .to_string(),
        )
        .unwrap();
        migrate_legacy_electron_json_configs(dir.path(), &conn, Some(&current_key)).unwrap();
        assert!(has_migration_marker(&conn, "nsh_legacy_json_v1"));

        let stored_api_key: String = conn
            .query_row(
                "SELECT api_key FROM providers WHERE id = 'openai'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(stored_api_key.starts_with(ENC_PREFIX));
        assert_eq!(
            decrypt_secret(Some(&current_key), &stored_api_key),
            "sk-recovered-real-key"
        );

        let stored_oauth: String = conn
            .query_row(
                "SELECT encrypted_tokens FROM oauth_sessions WHERE provider_id = 'chatgpt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let decrypted_oauth: Value =
            serde_json::from_str(&decrypt_secret(Some(&current_key), &stored_oauth)).unwrap();
        assert_eq!(decrypted_oauth["accessToken"], "tok-recovered-123");
    }

    #[test]
    fn preserves_user_feishu_tools_and_ambiguous_rows_during_mcp_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        ensure_core_schema(&conn).unwrap();

        // Legacy mcp-settings.json contains a user-configured stdio server named `feishu-tools`
        // (no source/ownerPluginId) alongside a genuinely plugin-owned server.
        fs::write(
            dir.path().join("mcp-settings.json"),
            json!({
                "mcpServers": {
                    "feishu-tools": {
                        "type": "stdio",
                        "command": "/usr/local/bin/my-feishu-tools",
                        "args": ["--serve"],
                        "enabled": true
                    },
                    "plugin-managed-feishu": {
                        "type": "stdio",
                        "command": "node",
                        "args": ["feishu.js"],
                        "source": "plugin",
                        "ownerPluginId": "com.deepchat.plugins.feishu"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        migrate_legacy_electron_json_configs(dir.path(), &conn, None).unwrap();

        // Seed existing SQLite mcp_servers rows to exercise cleanup_stale_plugin_mcp_rows:
        // - user's `feishu-tools` row already imported above
        // - genuinely plugin-owned rows (ownerPluginId / source = "plugin")
        // - an unparseable/ambiguous row named `cua-driver` (must NOT be deleted by bare name)
        let now = now_ms();
        conn.execute(
            "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
             VALUES (?1, ?2, 10, ?3, ?3)",
            params![
                "stale-owner-plugin",
                json!({
                    "type": "stdio",
                    "command": "node",
                    "ownerPluginId": "com.deepchat.plugins.feishu"
                })
                .to_string(),
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
             VALUES (?1, ?2, 11, ?3, ?3)",
            params![
                "stale-source-plugin",
                json!({
                    "type": "stdio",
                    "command": "node",
                    "source": "plugin"
                })
                .to_string(),
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
             VALUES (?1, ?2, 12, ?3, ?3)",
            params!["cua-driver", "{not-valid-json", now],
        )
        .unwrap();

        cleanup_stale_plugin_mcp_rows(&conn);

        let mut stmt = conn
            .prepare("SELECT name FROM mcp_servers ORDER BY name")
            .unwrap();
        let names: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();

        assert!(
            names.contains(&"feishu-tools".to_string()),
            "user-configured feishu-tools server must be preserved, found: {names:?}"
        );
        assert!(
            names.contains(&"cua-driver".to_string()),
            "unparseable/ambiguous mcp_servers row must not be deleted by bare name, found: {names:?}"
        );
        assert!(
            !names.contains(&"plugin-managed-feishu".to_string()),
            "plugin-owned legacy entry must not be imported, found: {names:?}"
        );
        assert!(
            !names.contains(&"stale-owner-plugin".to_string()),
            "ownerPluginId-tagged row must be cleaned up, found: {names:?}"
        );
        assert!(
            !names.contains(&"stale-source-plugin".to_string()),
            "source=plugin row must be cleaned up, found: {names:?}"
        );
    }
}
