use crate::connection::{
    SQLCIPHER_COMPATIBILITY_VERSION, StorageRegistry, has_orphan_wal_sidecar,
    is_plaintext_sqlite_file, open_sqlite_connection, sqlite_shm_path, sqlite_wal_path,
};
use crate::schema_compat::{SchemaRepairReport, repair_database_schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSecurityMetadata {
    pub version: u32,
    pub enabled: bool,
    pub cipher: String,
    pub password_storage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapped_password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safe_storage_backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_migration_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_migration_direction: Option<String>,
}

impl Default for DatabaseSecurityMetadata {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: false,
            cipher: "sqlcipher".to_string(),
            password_storage: "none".to_string(),
            wrapped_password: None,
            safe_storage_backend: None,
            last_migration_at: None,
            last_migration_direction: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSecurityStatus {
    pub enabled: bool,
    pub cipher: String,
    pub safe_storage_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safe_storage_backend: Option<String>,
    pub password_storage: String,
    pub manual_unlock_required: bool,
    pub migration_in_progress: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_migration_at: Option<u64>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn quarantine_database_files(db_path: &Path) -> Result<PathBuf, String> {
    let ts = now_ms();
    let quarantine_dir = PathBuf::from(format!("{}.corrupt.{ts}", db_path.display()));
    std::fs::create_dir_all(&quarantine_dir)
        .map_err(|e| format!("failed to create quarantine dir: {e}"))?;
    for src in [
        db_path.to_path_buf(),
        sqlite_wal_path(db_path),
        sqlite_shm_path(db_path),
    ] {
        if src.exists() {
            if let Some(name) = src.file_name() {
                std::fs::rename(&src, quarantine_dir.join(name))
                    .map_err(|e| format!("failed moving {} to quarantine: {e}", src.display()))?;
            }
        }
    }
    Ok(quarantine_dir)
}

/// Safely migrates a SQLite database between plaintext and SQLCipher 4 encrypted formats
/// (or rekeys to a new password) using `sqlcipher_export` onto a staged sibling file with
/// atomic swap and automatic rollback if anything fails.
pub fn migrate_database_encryption(
    db_path: &Path,
    from_password: Option<&str>,
    to_password: Option<&str>,
) -> Result<(), String> {
    if has_orphan_wal_sidecar(db_path) {
        return Err(format!("ORPHAN_WAL: {}", db_path.display()));
    }
    let staged = PathBuf::from(format!("{}.migrating.{}", db_path.display(), now_ms()));
    let _ = std::fs::remove_file(&staged);

    // Open source database cleanly and checkpoint WAL
    let src_conn = open_sqlite_connection(db_path, from_password, false)
        .map_err(|e| format!("failed to open source DB for migration: {e}"))?;
    let _ = src_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

    let staged_escaped = staged.to_string_lossy().replace('\'', "''");
    let key_clause = match to_password.filter(|p| !p.is_empty()) {
        Some(pass) => format!("'{}'", pass.replace('\'', "''")),
        None => "''".to_string(),
    };

    let attach_sql = if to_password.filter(|p| !p.is_empty()).is_some() {
        format!(
            "ATTACH DATABASE '{staged_escaped}' AS target KEY {key_clause};
             PRAGMA target.cipher_compatibility = {SQLCIPHER_COMPATIBILITY_VERSION};
             SELECT sqlcipher_export('target');
             DETACH DATABASE target;"
        )
    } else {
        format!(
            "ATTACH DATABASE '{staged_escaped}' AS target KEY '';
             SELECT sqlcipher_export('target');
             DETACH DATABASE target;"
        )
    };

    if let Err(err) = src_conn.execute_batch(&attach_sql) {
        let _ = std::fs::remove_file(&staged);
        return Err(format!("sqlcipher_export failed: {err}"));
    }
    drop(src_conn);

    // Verify the newly exported staged DB opens with target password before swapping!
    let verify_conn = open_sqlite_connection(&staged, to_password, false).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        format!("staged DB verification failed: {e}")
    })?;
    let _ = verify_conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    drop(verify_conn);

    // Atomic replacement (backup original until swap succeeds)
    let backup = PathBuf::from(format!("{}.premigrate.{}", db_path.display(), now_ms()));
    if db_path.exists() {
        std::fs::rename(db_path, &backup)
            .map_err(|e| format!("failed staging original DB backup: {e}"))?;
    }
    let _ = std::fs::remove_file(sqlite_wal_path(db_path));
    let _ = std::fs::remove_file(sqlite_shm_path(db_path));

    if let Err(err) = std::fs::rename(&staged, db_path) {
        // Rollback original DB immediately!
        if backup.exists() {
            let _ = std::fs::rename(&backup, db_path);
        }
        let _ = std::fs::remove_file(&staged);
        return Err(format!("failed swapping migrated DB into place: {err}"));
    }

    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_file(sqlite_wal_path(&staged));
    let _ = std::fs::remove_file(sqlite_shm_path(&staged));
    Ok(())
}

pub struct DatabaseSecurityManager {
    user_data_dir: PathBuf,
    registry: Arc<StorageRegistry>,
}

impl DatabaseSecurityManager {
    pub fn new(user_data_dir: PathBuf, registry: Arc<StorageRegistry>) -> Self {
        Self {
            user_data_dir,
            registry,
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.user_data_dir.join("app_db").join("agent.db")
    }

    fn metadata_file(&self) -> PathBuf {
        self.user_data_dir.join("database-security.json")
    }

    pub fn load_metadata(&self) -> DatabaseSecurityMetadata {
        let path = self.metadata_file();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return DatabaseSecurityMetadata::default();
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return DatabaseSecurityMetadata::default();
        };
        if let Some(inner) = val.get("metadata") {
            if let Ok(meta) = serde_json::from_value::<DatabaseSecurityMetadata>(inner.clone()) {
                return meta;
            }
        }
        serde_json::from_value::<DatabaseSecurityMetadata>(val).unwrap_or_default()
    }

    pub fn get_status(&self) -> DatabaseSecurityStatus {
        let mut meta = self.load_metadata();
        let db_path = self.db_path();
        if meta.enabled && db_path.exists() && is_plaintext_sqlite_file(&db_path) {
            meta.enabled = false;
            meta.password_storage = "none".into();
        }
        let safe_storage_available = true;
        let manual_unlock_required = meta.enabled
            && (meta.password_storage != "safeStorage" || meta.wrapped_password.is_none());
        DatabaseSecurityStatus {
            enabled: meta.enabled,
            cipher: "sqlcipher".into(),
            safe_storage_available,
            safe_storage_backend: meta
                .safe_storage_backend
                .or_else(|| Some("nsh-keyring".into())),
            password_storage: meta.password_storage,
            manual_unlock_required,
            migration_in_progress: false,
            last_migration_at: meta.last_migration_at,
        }
    }

    pub fn repair_main_schema(&self, password: Option<&str>) -> Result<SchemaRepairReport, String> {
        let db_path = self.db_path();
        let handle = self
            .registry
            .open(&db_path, password)
            .map_err(|e| e.to_string())?;
        let managed = self.registry.get(&handle)?;
        let conn = managed
            .conn
            .lock()
            .map_err(|_| "db connection lock poisoned".to_string())?;
        repair_database_schema(&conn, Some(&db_path))
    }

    pub fn handle_rpc(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "security.getStatus" => Ok(json!({ "status": self.get_status() })),
            "security.migrateEncryption" => {
                let db_path = params
                    .get("dbPath")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.db_path());
                let from_password = params.get("fromPassword").and_then(Value::as_str);
                let to_password = params.get("toPassword").and_then(Value::as_str);
                self.registry.close_by_path(&db_path);
                migrate_database_encryption(&db_path, from_password, to_password)?;
                Ok(json!({ "ok": true }))
            }
            "security.repairSchema" => {
                let password = params.get("password").and_then(Value::as_str);
                let report = self.repair_main_schema(password)?;
                Ok(json!({ "report": report }))
            }
            "security.quarantine" => {
                let db_path = params
                    .get("dbPath")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.db_path());
                self.registry.close_by_path(&db_path);
                let dir = quarantine_database_files(&db_path)?;
                Ok(json!({ "quarantineDir": dir.to_string_lossy() }))
            }
            _ => Err(format!("unsupported security method: {method}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_to_encrypted_rekey_and_back_to_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("agent.db");
        {
            let conn = open_sqlite_connection(&db_path, None, false).unwrap();
            conn.execute_batch(
                "CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT);
                 INSERT INTO kv VALUES ('greeting', '你好 SQLCipher');",
            )
            .unwrap();
        }
        assert!(is_plaintext_sqlite_file(&db_path));

        // 1. Encrypt plaintext DB -> SQLCipher 4
        migrate_database_encryption(&db_path, None, Some("pass-v1")).unwrap();
        assert!(!is_plaintext_sqlite_file(&db_path));
        {
            let conn = open_sqlite_connection(&db_path, Some("pass-v1"), false).unwrap();
            let val: String = conn
                .query_row("SELECT v FROM kv WHERE k='greeting'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(val, "你好 SQLCipher");
        }

        // 2. Rekey pass-v1 -> pass-v2
        migrate_database_encryption(&db_path, Some("pass-v1"), Some("pass-v2")).unwrap();
        assert!(open_sqlite_connection(&db_path, Some("pass-v1"), false).is_err());
        {
            let conn = open_sqlite_connection(&db_path, Some("pass-v2"), false).unwrap();
            let val: String = conn
                .query_row("SELECT v FROM kv WHERE k='greeting'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(val, "你好 SQLCipher");
        }

        // 3. Disable encryption -> plaintext
        migrate_database_encryption(&db_path, Some("pass-v2"), None).unwrap();
        assert!(is_plaintext_sqlite_file(&db_path));
        {
            let conn = open_sqlite_connection(&db_path, None, false).unwrap();
            let val: String = conn
                .query_row("SELECT v FROM kv WHERE k='greeting'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(val, "你好 SQLCipher");
        }
    }
}
