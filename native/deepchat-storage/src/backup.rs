use crate::connection::{is_plaintext_sqlite_file, open_sqlite_connection};
use rusqlite::{Connection, params, params_from_iter};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAX_BACKUP_ENTRIES: usize = 100_000;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

pub const ELECTRON_AGENT_DB_ZIP_PATH: &str = "database/agent.db";
pub const ELECTRON_CHAT_DB_ZIP_PATH: &str = "database/chat.db";
pub const ELECTRON_APP_SETTINGS_ZIP_PATH: &str = "configs/app-settings.json";
pub const ELECTRON_CUSTOM_PROMPTS_ZIP_PATH: &str = "configs/custom_prompts.json";
pub const ELECTRON_SYSTEM_PROMPTS_ZIP_PATH: &str = "configs/system_prompts.json";
pub const ELECTRON_MCP_SETTINGS_ZIP_PATH: &str = "configs/mcp-settings.json";

const MACHINE_LOCAL_APP_SETTINGS: &[&str] = &[
    "cloudSyncConfig",
    "cloudSyncSecret",
    "cloudSyncWebdavSecret",
    "agentCommandShell",
    "obsidianVaultPath",
    "sync.cloudConfig",
    "sync.deviceId",
    "sync.peerToken",
    "sync.peerHostUrl",
    "sync.peerState",
    "sync.hostConfig",
    "sync.lastBackupTime",
    "nowledgeMemPlugin",
    "nowledgeMem",
];

const EXCLUDED_IMPORT_TABLES: &[&str] = &[
    "agent_memory_fts",
    "agent_memory_fts_data",
    "agent_memory_fts_idx",
    "agent_memory_fts_content",
    "agent_memory_fts_docsize",
    "agent_memory_fts_config",
    "agent_memory_fts_meta",
    "agent_memory_clear_job",
    "sync_host_devices",
    "sync_host_audit",
    "oauth_sessions",
];

pub fn sanitize_entry_path(name: &str) -> Result<String, String> {
    let normalized = name.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains('\0')
        || normalized.contains(':')
    {
        return Err("sync.error.noValidBackup".into());
    }
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return Err("sync.error.noValidBackup".into());
    }
    Ok(parts.join("/"))
}

pub fn backup_filename(timestamp_ms: i64) -> String {
    format!("backup-{timestamp_ms}.zip")
}

pub fn parse_backup_timestamp(file_name: &str) -> Option<i64> {
    let stem = file_name.strip_suffix(".zip")?;
    let digits = stem
        .strip_prefix("backup-")
        .or_else(|| stem.strip_prefix("deepchat-backup-"))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i64>().ok()
}

/// Flushes all committed WAL frames into the main SQLite database file so a file copy
/// is self-contained and transactionally consistent.
pub fn checkpoint_wal_truncate(conn: &Connection) -> Result<(), String> {
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .map_err(|e| format!("failed WAL checkpoint before backup: {e}"))
}

#[derive(Debug, Clone)]
pub enum BackupSource {
    Data(Vec<u8>),
    File(PathBuf),
}

#[derive(Debug, Clone)]
pub struct BackupEntrySpec {
    pub name: String,
    pub source: BackupSource,
}

/// Streams entries into a ZIP64 archive atomically (writes to `.tmp`, fsyncs, then renames).
pub fn write_backup_archive(target_zip: &Path, entries: &[BackupEntrySpec]) -> Result<(), String> {
    if entries.len() > MAX_BACKUP_ENTRIES {
        return Err("Backup contains too many entries".into());
    }
    if let Some(parent) = target_zip.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = PathBuf::from(format!(
        "{}.tmp.{}",
        target_zip.display(),
        std::process::id()
    ));
    let file = File::create(&tmp).map_err(|e| format!("failed creating backup zip: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }

    let mut writer = ZipWriter::new(file);
    let mut seen = HashSet::new();
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o600)
        .large_file(true);

    let mut copy_buf = vec![0u8; 64 * 1024];
    for entry in entries {
        let clean_name = sanitize_entry_path(&entry.name)?;
        if !seen.insert(clean_name.clone()) {
            let _ = std::fs::remove_file(&tmp);
            return Err("Duplicate backup entry".into());
        }
        writer
            .start_file(&clean_name, opts)
            .map_err(|e| format!("failed starting zip entry {clean_name}: {e}"))?;
        match &entry.source {
            BackupSource::Data(bytes) => {
                writer
                    .write_all(bytes)
                    .map_err(|e| format!("failed writing zip entry {clean_name}: {e}"))?;
            }
            BackupSource::File(path) => {
                let mut src = File::open(path)
                    .map_err(|e| format!("failed opening source {}: {e}", path.display()))?;
                loop {
                    let n = src.read(&mut copy_buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    writer
                        .write_all(&copy_buf[..n])
                        .map_err(|e| format!("failed streaming zip entry {clean_name}: {e}"))?;
                }
            }
        }
    }

    let finished_file = writer
        .finish()
        .map_err(|e| format!("failed finalizing backup zip: {e}"))?;
    let _ = finished_file.sync_all();
    drop(finished_file);

    std::fs::rename(&tmp, target_zip).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("failed committing backup zip: {e}")
    })?;
    Ok(())
}

/// Safely extracts a backup ZIP archive with strict traversal protection and CRC32 checks.
pub fn extract_backup_archive(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("failed opening backup zip: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|_| "sync.error.noValidBackup".to_string())?;
    if archive.len() > MAX_BACKUP_ENTRIES {
        return Err("sync.error.noValidBackup".into());
    }
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    let mut copy_buf = vec![0u8; 64 * 1024];

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|_| "sync.error.noValidBackup".to_string())?;
        let raw_name = entry
            .name()
            .map_err(|_| "sync.error.noValidBackup".to_string())?
            .into_owned();
        let clean = sanitize_entry_path(&raw_name)?;
        if !seen.insert(clean.clone()) {
            return Err("sync.error.noValidBackup".into());
        }
        let dest = target_dir.join(&clean);
        if entry.is_dir() || raw_name.ends_with('/') {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = File::create(&dest).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
        }
        loop {
            let n = entry.read(&mut copy_buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&copy_buf[..n]).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn read_backup_manifest(zip_path: &Path) -> Option<Value> {
    let file = File::open(zip_path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    if archive.len() > MAX_BACKUP_ENTRIES {
        return None;
    }
    let mut entry = archive.by_name("manifest.json").ok()?;
    if entry.size() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).ok()?;
    let parsed: Value = serde_json::from_slice(&buf).ok()?;
    if parsed.is_object() {
        Some(parsed)
    } else {
        None
    }
}

/// Locates the primary SQLite database inside an extracted Electron or native backup directory.
pub fn locate_extracted_db(extract_dir: &Path) -> Option<(&'static str, PathBuf)> {
    let candidates = [
        ("agent", extract_dir.join(ELECTRON_AGENT_DB_ZIP_PATH)),
        ("agent", extract_dir.join("app_db/agent.db")),
        ("agent", extract_dir.join("agent.db")),
        ("chat", extract_dir.join(ELECTRON_CHAT_DB_ZIP_PATH)),
        ("chat", extract_dir.join("chat.db")),
    ];
    for (kind, path) in candidates {
        if path.is_file() {
            return Some((kind, path));
        }
    }
    None
}

fn export_portable_app_settings_json(conn: &Connection, user_data_dir: &Path) -> Vec<u8> {
    let mut map = Map::new();
    // Seed from existing on-disk app-settings.json if present
    if let Ok(raw) = std::fs::read_to_string(user_data_dir.join("app-settings.json"))
        && let Ok(Value::Object(existing)) = serde_json::from_str::<Value>(&raw)
    {
        for (k, v) in existing {
            if !is_machine_local_setting(&k) {
                map.insert(k, v);
            }
        }
    }
    // Overlay authoritative portable settings from SQLite `app_settings`
    if let Ok(mut stmt) =
        conn.prepare("SELECT key, value_json FROM app_settings WHERE sensitive = 0")
        && let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    {
        for (k, raw_v) in rows.flatten() {
            if is_machine_local_setting(&k) {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(&raw_v) {
                map.insert(k, val);
            }
        }
    }
    serde_json::to_vec_pretty(&Value::Object(map)).unwrap_or_else(|_| b"{}".to_vec())
}

pub fn is_machine_local_setting(key: &str) -> bool {
    MACHINE_LOCAL_APP_SETTINGS.contains(&key)
        || key.starts_with("sync.")
        || key.starts_with("nowledgeMem.")
        || key.contains("Secret")
        || key.contains("Token")
}

/// Creates an Electron 1.2.x compatible ZIP64 backup archive (`database/agent.db`,
/// `configs/*.json`, `manifest.json`) after flushing WAL via `PRAGMA wal_checkpoint(TRUNCATE)`.
pub fn create_electron_backup(
    user_data_dir: &Path,
    target_zip: &Path,
    conn: &Connection,
    host_id: &str,
    database_encrypted: bool,
    timestamp_ms: i64,
) -> Result<u64, String> {
    // 1. Flush WAL into main agent.db so the copied database file is transactionally complete
    checkpoint_wal_truncate(conn)?;

    let db_path = user_data_dir.join("app_db").join("agent.db");
    let mut entries = Vec::new();
    let mut file_names = Vec::new();

    if db_path.is_file() {
        entries.push(BackupEntrySpec {
            name: ELECTRON_AGENT_DB_ZIP_PATH.into(),
            source: BackupSource::File(db_path),
        });
        file_names.push(ELECTRON_AGENT_DB_ZIP_PATH.to_string());
    }

    let app_settings_bytes = export_portable_app_settings_json(conn, user_data_dir);
    entries.push(BackupEntrySpec {
        name: ELECTRON_APP_SETTINGS_ZIP_PATH.into(),
        source: BackupSource::Data(app_settings_bytes),
    });
    file_names.push(ELECTRON_APP_SETTINGS_ZIP_PATH.to_string());

    for (disk_name, zip_name) in [
        ("custom_prompts.json", ELECTRON_CUSTOM_PROMPTS_ZIP_PATH),
        ("system_prompts.json", ELECTRON_SYSTEM_PROMPTS_ZIP_PATH),
        ("mcp-settings.json", ELECTRON_MCP_SETTINGS_ZIP_PATH),
    ] {
        let disk_path = user_data_dir.join(disk_name);
        if disk_path.is_file() {
            entries.push(BackupEntrySpec {
                name: zip_name.into(),
                source: BackupSource::File(disk_path),
            });
            file_names.push(zip_name.to_string());
        }
    }

    let mut manifest = json!({
        "version": 2,
        "createdAt": timestamp_ms,
        "configStorage": "sqlite",
        "configSchemaVersion": 1,
        "databaseEncrypted": database_encrypted,
        "hostId": host_id,
        "files": file_names,
    });
    if database_encrypted {
        manifest["databaseCipher"] = json!("sqlcipher");
    }
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap_or_else(|_| b"{}".to_vec());
    entries.push(BackupEntrySpec {
        name: "manifest.json".into(),
        source: BackupSource::Data(manifest_bytes),
    });

    write_backup_archive(target_zip, &entries)?;
    let size = std::fs::metadata(target_zip).map(|m| m.len()).unwrap_or(0);
    Ok(size)
}

/// Captures a pre-restore rollback snapshot of `agent.db` after WAL checkpoint.
pub fn snapshot_db_before_restore(
    db_path: &Path,
    rollback_dir: &Path,
    conn: &Connection,
) -> Result<PathBuf, String> {
    checkpoint_wal_truncate(conn)?;
    std::fs::create_dir_all(rollback_dir).map_err(|e| e.to_string())?;
    let snapshot_path = rollback_dir.join("agent.db.pre-restore");
    if db_path.is_file() {
        std::fs::copy(db_path, &snapshot_path)
            .map_err(|e| format!("failed creating pre-restore rollback snapshot: {e}"))?;
    }
    Ok(snapshot_path)
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn list_table_columns(conn: &Connection, table: &str) -> Vec<(String, i64)> {
    let sql = format!("PRAGMA table_info({})", quote_ident(table));
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(5)?))) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

/// Imports SQLite tables from an extracted Electron or native `agent.db` into the active
/// main database connection inside a single atomic transaction (with automatic rollback on error).
/// Returns `(total_rows_imported, imported_sessions_count)`.
pub fn import_sqlite_tables_incremental(
    source_db_path: &Path,
    source_password: Option<&str>,
    target_conn: &Connection,
    overwrite: bool,
) -> Result<(usize, usize), String> {
    if !is_plaintext_sqlite_file(source_db_path)
        && source_password.filter(|p| !p.is_empty()).is_none()
    {
        return Err("sync.error.encryptedBackupPasswordMissing".into());
    }

    let source_conn =
        open_sqlite_connection(source_db_path, source_password, true).map_err(|e| {
            let msg = e.to_string();
            if msg.contains("not a database") || msg.contains("malformed") || msg.contains("key") {
                "sync.error.encryptedBackupPasswordMissing".to_string()
            } else {
                format!("failed opening backup db: {msg}")
            }
        })?;

    let mut src_tables_stmt = source_conn
        .prepare(
            "SELECT name, sql FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )
        .map_err(|e| e.to_string())?;
    let all_src_tables: Vec<(String, String)> = src_tables_stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();

    let virtual_tables: Vec<String> = all_src_tables
        .iter()
        .filter(|(_, sql)| {
            sql.trim_start()
                .to_ascii_uppercase()
                .starts_with("CREATE VIRTUAL TABLE")
        })
        .map(|(n, _)| n.clone())
        .collect();

    let target_tables: HashSet<String> = {
        let mut stmt = target_conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };

    let importable_tables: Vec<String> = all_src_tables
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| {
            !EXCLUDED_IMPORT_TABLES.contains(&name.as_str())
                && !name.starts_with("_sync_")
                && !virtual_tables
                    .iter()
                    .any(|vt| name == vt || name.starts_with(&format!("{vt}_")))
                && target_tables.contains(name)
        })
        .collect();

    let tx = target_conn
        .unchecked_transaction()
        .map_err(|e| format!("failed starting restore transaction: {e}"))?;

    let mut total_imported = 0usize;
    let mut imported_sessions = 0usize;

    for table in &importable_tables {
        let src_cols = list_table_columns(&source_conn, table);
        let dst_cols = list_table_columns(&tx, table);
        if dst_cols.is_empty() || src_cols.is_empty() {
            continue;
        }
        let dst_names: HashSet<&str> = dst_cols.iter().map(|(n, _)| n.as_str()).collect();
        let common: Vec<String> = src_cols
            .iter()
            .map(|(n, _)| n.clone())
            .filter(|n| dst_names.contains(n.as_str()))
            .collect();
        if common.is_empty() {
            continue;
        }

        let wrapped = quote_ident(table);
        if overwrite {
            if table == "app_settings" {
                let _ = tx.execute(
                    "DELETE FROM app_settings WHERE sensitive = 0 AND key NOT LIKE 'sync.%' AND key NOT IN ('cloudSyncConfig','cloudSyncSecret','cloudSyncWebdavSecret','agentCommandShell','obsidianVaultPath')",
                    [],
                );
            } else {
                let _ = tx.execute(&format!("DELETE FROM {wrapped}"), []);
            }
        }

        let select_cols = common
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = (0..common.len())
            .map(|_| "?")
            .collect::<Vec<_>>()
            .join(", ");
        let insert_verb = if overwrite {
            "INSERT OR REPLACE"
        } else {
            "INSERT OR IGNORE"
        };
        let insert_sql =
            format!("{insert_verb} INTO {wrapped} ({select_cols}) VALUES ({placeholders})");

        let key_col_idx = if table == "app_settings" {
            common.iter().position(|c| c == "key")
        } else {
            None
        };

        let mut select_stmt = source_conn
            .prepare(&format!("SELECT {select_cols} FROM {wrapped}"))
            .map_err(|e| format!("failed reading backup table {table}: {e}"))?;
        let mut insert_stmt = tx
            .prepare(&insert_sql)
            .map_err(|e| format!("failed preparing insert for {table}: {e}"))?;

        let mut rows = select_stmt.query([]).map_err(|e| e.to_string())?;
        let mut table_inserted = 0usize;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let mut vals = Vec::with_capacity(common.len());
            for i in 0..common.len() {
                let v: rusqlite::types::Value = row.get(i).unwrap_or(rusqlite::types::Value::Null);
                vals.push(v);
            }
            if let Some(kidx) = key_col_idx
                && let rusqlite::types::Value::Text(ref k) = vals[kidx]
                && is_machine_local_setting(k)
            {
                continue;
            }
            if let Ok(changes) = insert_stmt.execute(params_from_iter(vals.iter()))
                && changes > 0
            {
                table_inserted += changes;
            }
        }
        total_imported += table_inserted;
        if table == "new_sessions" {
            imported_sessions += table_inserted;
        }
    }

    // Rebuild agent_memory_fts index for imported memories
    if target_tables.contains("agent_memory") && target_tables.contains("agent_memory_fts") {
        let _ = tx.execute("DELETE FROM agent_memory_fts", []);
        let _ = tx.execute(
            "INSERT INTO agent_memory_fts (memory_id, agent_scope, content)
             SELECT id, agent_id, content FROM agent_memory
             WHERE lifecycle_state = 'active' AND superseded_by IS NULL",
            [],
        );
    }

    tx.commit()
        .map_err(|e| format!("failed committing restore transaction: {e}"))?;
    Ok((total_imported, imported_sessions))
}

/// Restores portable JSON configs (`configs/app-settings.json`, `configs/custom_prompts.json`,
/// `configs/system_prompts.json`) into `app_settings` & `user_data_dir`, preserving machine-local keys.
pub fn restore_configs_from_extracted(
    extract_dir: &Path,
    user_data_dir: &Path,
    conn: &Connection,
    overwrite: bool,
) -> usize {
    let mut restored = 0usize;
    let app_settings_path = extract_dir.join(ELECTRON_APP_SETTINGS_ZIP_PATH);
    if let Ok(raw) = std::fs::read_to_string(&app_settings_path)
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        for (k, v) in map {
            if is_machine_local_setting(&k) {
                continue;
            }
            let sql = if overwrite {
                "INSERT OR REPLACE INTO app_settings (key, value_json, sensitive, updated_at) VALUES (?1, ?2, 0, ?3)"
            } else {
                "INSERT OR IGNORE INTO app_settings (key, value_json, sensitive, updated_at) VALUES (?1, ?2, 0, ?3)"
            };
            if conn
                .execute(sql, params![k, v.to_string(), now])
                .unwrap_or(0)
                > 0
            {
                restored += 1;
            }
        }
    }

    for (zip_rel, disk_name) in [
        (ELECTRON_CUSTOM_PROMPTS_ZIP_PATH, "custom_prompts.json"),
        (ELECTRON_SYSTEM_PROMPTS_ZIP_PATH, "system_prompts.json"),
    ] {
        let src = extract_dir.join(zip_rel);
        let dst = user_data_dir.join(disk_name);
        if src.is_file() && (overwrite || !dst.exists()) && std::fs::copy(&src, &dst).is_ok() {
            restored += 1;
        }
    }
    restored
}

pub fn handle_rpc(method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "backup.writeArchive" => {
            let target = params
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.writeArchive requires target".to_string())?;
            let raw_entries = params
                .get("entries")
                .and_then(Value::as_array)
                .ok_or_else(|| "backup.writeArchive requires entries".to_string())?;
            let mut entries = Vec::with_capacity(raw_entries.len());
            for item in raw_entries {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "backup entry missing name".to_string())?
                    .to_string();
                let source = if let Some(file_path) = item.get("file").and_then(Value::as_str) {
                    BackupSource::File(PathBuf::from(file_path))
                } else if let Some(b64) = item.get("dataBase64").and_then(Value::as_str) {
                    use base64::Engine as _;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64)
                        .map_err(|e| e.to_string())?;
                    BackupSource::Data(bytes)
                } else {
                    return Err("backup entry requires file or dataBase64".into());
                };
                entries.push(BackupEntrySpec { name, source });
            }
            write_backup_archive(Path::new(target), &entries)?;
            Ok(json!({ "ok": true }))
        }
        "backup.extractArchive" => {
            let file = params
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.extractArchive requires file".to_string())?;
            let directory = params
                .get("directory")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.extractArchive requires directory".to_string())?;
            extract_backup_archive(Path::new(file), Path::new(directory))?;
            Ok(json!({ "ok": true }))
        }
        "backup.readManifest" => {
            let file = params
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| "backup.readManifest requires file".to_string())?;
            let manifest = read_backup_manifest(Path::new(file));
            Ok(json!({ "manifest": manifest }))
        }
        _ => Err(format!("unsupported backup method: {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_archive_roundtrip_and_traversal_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let src_file = dir.path().join("agent.db");
        std::fs::write(&src_file, b"SQLite format 3\0payload").unwrap();
        let zip_path = dir.path().join("backup-12345.zip");

        write_backup_archive(
            &zip_path,
            &[
                BackupEntrySpec {
                    name: "manifest.json".into(),
                    source: BackupSource::Data(br#"{"version":2,"app":"DeepChat"}"#.to_vec()),
                },
                BackupEntrySpec {
                    name: ELECTRON_AGENT_DB_ZIP_PATH.into(),
                    source: BackupSource::File(src_file),
                },
            ],
        )
        .unwrap();

        let manifest = read_backup_manifest(&zip_path).unwrap();
        assert_eq!(manifest["app"], "DeepChat");

        let out_dir = dir.path().join("extracted");
        extract_backup_archive(&zip_path, &out_dir).unwrap();
        let (kind, found_db) = locate_extracted_db(&out_dir).unwrap();
        assert_eq!(kind, "agent");
        assert_eq!(
            std::fs::read(found_db).unwrap(),
            b"SQLite format 3\0payload"
        );

        assert!(sanitize_entry_path("../escape.txt").is_err());
        assert!(sanitize_entry_path("/etc/passwd").is_err());
        assert_eq!(
            parse_backup_timestamp("backup-1700000000000.zip"),
            Some(1700000000000)
        );
        assert_eq!(parse_backup_timestamp("deepchat-backup-999.zip"), Some(999));
    }
}
