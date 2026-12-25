use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value as JsonValue, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SQLCIPHER_COMPATIBILITY_VERSION: i32 = 4;
pub const SQLITE_MAGIC_HEADER: &[u8] = b"SQLite format 3\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageOpenError {
    OrphanWal(PathBuf),
    WrongKeyOrCorrupt(String),
    Other(String),
}

impl std::fmt::Display for StorageOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OrphanWal(p) => write!(
                f,
                "ORPHAN_WAL: Refusing to create \"{}\" because a leftover WAL sidecar exists",
                p.display()
            ),
            Self::WrongKeyOrCorrupt(msg) => write!(f, "{msg}"),
            Self::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for StorageOpenError {}

pub fn sqlite_wal_path(db_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}-wal", db_path.display()))
}

pub fn sqlite_shm_path(db_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}-shm", db_path.display()))
}

pub fn has_orphan_wal_sidecar(db_path: &Path) -> bool {
    !db_path.exists() && sqlite_wal_path(db_path).exists()
}

pub fn is_plaintext_sqlite_file(db_path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(db_path) else {
        return false;
    };
    bytes.len() >= SQLITE_MAGIC_HEADER.len()
        && &bytes[..SQLITE_MAGIC_HEADER.len()] == SQLITE_MAGIC_HEADER
}

fn quote_sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Opens a SQLite / SQLCipher 4 database matching DeepChat's `better-sqlite3-multiple-ciphers`
/// configuration (`cipher_compatibility = 4`, WAL, `synchronous = NORMAL`, `cache_size = -65536`).
pub fn open_sqlite_connection(
    db_path: &Path,
    password: Option<&str>,
    readonly: bool,
) -> Result<Connection, StorageOpenError> {
    if !readonly {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| StorageOpenError::Other(format!("failed to create db dir: {e}")))?;
        }
        if has_orphan_wal_sidecar(db_path) {
            return Err(StorageOpenError::OrphanWal(db_path.to_path_buf()));
        }
    }

    let flags = if readonly {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };

    let conn = Connection::open_with_flags(db_path, flags)
        .map_err(|e| StorageOpenError::Other(format!("failed to open sqlite db: {e}")))?;

    if let Some(pass) = password.filter(|p| !p.is_empty()) {
        // Apply SQLCipher 4 compatibility before reading any page.
        // Note: `PRAGMA key` must be executed first, then `PRAGMA cipher_compatibility = 4`
        // to match `better-sqlite3-multiple-ciphers` (`cipher='sqlcipher'`, `legacy=4`).
        let key_sql = format!("PRAGMA key = {};", quote_sql_string(pass));
        conn.execute_batch(&key_sql)
            .map_err(|e| StorageOpenError::WrongKeyOrCorrupt(format!("SQLCipher key failed: {e}")))?;
        conn.execute_batch(&format!(
            "PRAGMA cipher_compatibility = {SQLCIPHER_COMPATIBILITY_VERSION};"
        ))
        .map_err(|e| {
            StorageOpenError::WrongKeyOrCorrupt(format!("SQLCipher compatibility pragma failed: {e}"))
        })?;
    }

    // Verify the database is readable immediately (catches wrong password or corrupted header).
    conn.query_row("SELECT count(*) FROM sqlite_master;", [], |r| r.get::<_, i64>(0))
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("not a database")
                || msg.contains("malformed")
                || msg.contains("SQLITE_NOTADB")
                || msg.contains("SQLITE_CORRUPT")
            {
                StorageOpenError::WrongKeyOrCorrupt(msg)
            } else {
                StorageOpenError::Other(msg)
            }
        })?;

    if !readonly {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -65536;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| StorageOpenError::Other(format!("failed configuring SQLite pragmas: {e}")))?;
    } else {
        let _ = conn.execute_batch("PRAGMA busy_timeout = 5000;");
    }

    // Register DeepChat's custom deterministic SQLite scalar functions so all triggers & search
    // queries execute natively inside Rust `deepchat-storage`.
    register_deepchat_scalar_functions(&conn);

    Ok(conn)
}

fn register_deepchat_scalar_functions(conn: &Connection) {
    use base64::Engine as _;
    use rusqlite::functions::FunctionFlags;
    use sha2::{Digest, Sha256};

    let _ = conn.create_scalar_function(
        "deepchat_sync_notify",
        0,
        FunctionFlags::SQLITE_UTF8,
        |_ctx| Ok(0i64),
    );

    let _ = conn.create_scalar_function(
        "agent_memory_fts_scope",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let raw: Option<String> = ctx.get(0).ok();
            let input = raw.unwrap_or_default();
            let digest = Sha256::digest(input.as_bytes());
            let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
            Ok(b64.chars().take(4).collect::<String>())
        },
    );

    let _ = conn.create_scalar_function(
        "deepchat_session_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let val = ctx.get_raw(0);
            match val {
                ValueRef::Text(bytes) => {
                    let s = String::from_utf8_lossy(bytes);
                    Ok(Some(s.to_lowercase().to_uppercase()))
                }
                _ => Ok(None::<String>),
            }
        },
    );

    let _ = conn.create_scalar_function(
        "deepchat_reference_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let val = ctx.get_raw(0);
            match val {
                ValueRef::Text(bytes) => Ok(Some(String::from_utf8_lossy(bytes).to_lowercase())),
                _ => Ok(None::<String>),
            }
        },
    );

    let _ = conn.create_scalar_function(
        "deepchat_reference_match_index",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let (ValueRef::Text(tb), ValueRef::Text(lb)) = (ctx.get_raw(0), ctx.get_raw(1)) else {
                return Ok(None::<i64>);
            };
            let text = String::from_utf8_lossy(tb);
            let lowered = String::from_utf8_lossy(lb);
            let folded_text = text.to_lowercase();
            let Some(folded_at) = folded_text.find(lowered.as_ref()) else {
                return Ok(Some(0i64));
            };
            let mut folded = 0usize;
            let mut position = 0i64;
            for ch in text.chars() {
                let next = folded + ch.to_lowercase().to_string().len();
                if next > folded_at {
                    break;
                }
                folded = next;
                position += 1;
            }
            Ok(Some(position + 1))
        },
    );
}

/// Converts a JSON parameter from RPC / proxy into a rusqlite `SqlValue`.
/// Supports special `{ "$blobBase64": "..." }` encoding for binary BLOB columns.
pub fn json_to_sql_value(val: &JsonValue) -> SqlValue {
    match val {
        JsonValue::Null => SqlValue::Null,
        JsonValue::Bool(b) => SqlValue::Integer(if *b { 1 } else { 0 }),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                SqlValue::Integer(i)
            } else if let Some(u) = n.as_u64() {
                SqlValue::Integer(u as i64)
            } else if let Some(f) = n.as_f64() {
                SqlValue::Real(f)
            } else {
                SqlValue::Null
            }
        }
        JsonValue::String(s) => SqlValue::Text(s.clone()),
        JsonValue::Object(map) => {
            if let Some(b64) = map.get("$blobBase64").and_then(JsonValue::as_str) {
                use base64::Engine as _;
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    return SqlValue::Blob(bytes);
                }
            }
            SqlValue::Text(val.to_string())
        }
        JsonValue::Array(_) => SqlValue::Text(val.to_string()),
    }
}

pub fn sql_value_ref_to_json(val: ValueRef<'_>) -> JsonValue {
    match val {
        ValueRef::Null => JsonValue::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(bytes) => json!(String::from_utf8_lossy(bytes)),
        ValueRef::Blob(bytes) => {
            use base64::Engine as _;
            json!({ "$blobBase64": base64::engine::general_purpose::STANDARD.encode(bytes) })
        }
    }
}

pub fn row_to_json_object(row: &rusqlite::Row<'_>, col_names: &[String]) -> rusqlite::Result<JsonValue> {
    let mut obj = Map::with_capacity(col_names.len());
    for (idx, name) in col_names.iter().enumerate() {
        let val = row.get_ref(idx)?;
        obj.insert(name.clone(), sql_value_ref_to_json(val));
    }
    Ok(JsonValue::Object(obj))
}

pub fn row_to_json_array(row: &rusqlite::Row<'_>, col_count: usize) -> rusqlite::Result<JsonValue> {
    let mut arr = Vec::with_capacity(col_count);
    for idx in 0..col_count {
        arr.push(sql_value_ref_to_json(row.get_ref(idx)?));
    }
    Ok(JsonValue::Array(arr))
}

/// Manages single-writer Rust SQLite connections keyed by handle ID and canonical path.
/// Ensures only ONE writer connection exists per database path in the entire process tree.
pub struct ManagedDb {
    pub path: PathBuf,
    pub password: Option<String>,
    pub conn: Mutex<Connection>,
}

pub struct StorageRegistry {
    by_handle: Mutex<HashMap<String, Arc<ManagedDb>>>,
    by_path: Mutex<HashMap<PathBuf, String>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl Default for StorageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageRegistry {
    pub fn new() -> Self {
        Self {
            by_handle: Mutex::new(HashMap::new()),
            by_path: Mutex::new(HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn open(&self, db_path: &Path, password: Option<&str>) -> Result<String, StorageOpenError> {
        let canonical_key = normalize_db_key(db_path);
        // Reuse existing single-writer handle if already open for this path!
        if let Ok(path_map) = self.by_path.lock() {
            if let Some(existing_id) = path_map.get(&canonical_key) {
                if let Ok(handles) = self.by_handle.lock() {
                    if handles.contains_key(existing_id) {
                        return Ok(existing_id.clone());
                    }
                }
            }
        }

        let conn = open_sqlite_connection(db_path, password, false)?;
        let id = format!(
            "db-{}",
            self.next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        let managed = Arc::new(ManagedDb {
            path: db_path.to_path_buf(),
            password: password.map(String::from),
            conn: Mutex::new(conn),
        });
        if let Ok(mut handles) = self.by_handle.lock() {
            handles.insert(id.clone(), managed);
        }
        if let Ok(mut path_map) = self.by_path.lock() {
            path_map.insert(canonical_key, id.clone());
        }
        Ok(id)
    }

    pub fn get(&self, handle_id: &str) -> Result<Arc<ManagedDb>, String> {
        self.by_handle
            .lock()
            .map_err(|_| "storage registry poisoned".to_string())?
            .get(handle_id)
            .cloned()
            .ok_or_else(|| format!("database handle not found: {handle_id}"))
    }

    pub fn close(&self, handle_id: &str) -> bool {
        let removed = self
            .by_handle
            .lock()
            .ok()
            .and_then(|mut map| map.remove(handle_id));
        if let Some(managed) = removed {
            let key = normalize_db_key(&managed.path);
            if let Ok(mut path_map) = self.by_path.lock() {
                if path_map.get(&key).map(String::as_str) == Some(handle_id) {
                    path_map.remove(&key);
                }
            }
            // Drop connection cleanly after WAL checkpoint best-effort
            if let Ok(conn) = managed.conn.lock() {
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
            }
            true
        } else {
            false
        }
    }

    pub fn close_by_path(&self, db_path: &Path) {
        let key = normalize_db_key(db_path);
        let handle_id = self
            .by_path
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&key));
        if let Some(id) = handle_id {
            self.close(&id);
        }
    }

    pub fn close_all(&self) {
        let ids: Vec<String> = self
            .by_handle
            .lock()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        for id in ids {
            self.close(&id);
        }
    }
}

fn normalize_db_key(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            if let Some(name) = path.file_name() {
                return canon_parent.join(name);
            }
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_real_1_2_x_better_sqlite3_multiple_ciphers_sqlcipher4_fixture() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join("legacy_1_2_sqlcipher4.db");
        assert!(
            fixture.exists(),
            "missing legacy SQLCipher 4 fixture at {}",
            fixture.display()
        );
        // Copy to tempdir so test never mutates git fixture
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("agent.db");
        std::fs::copy(&fixture, &copy).unwrap();

        // Wrong password must fail cleanly
        let bad = open_sqlite_connection(&copy, Some("wrong-pass"), false);
        assert!(matches!(bad, Err(StorageOpenError::WrongKeyOrCorrupt(_))));

        // Correct password opens and reads legacy UTF-8 rows seamlessly
        let conn = open_sqlite_connection(&copy, Some("deepchat-1.2-test-pass"), false).unwrap();
        let theme: String = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = 'theme'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(theme, "dark");

        let title: String = conn
            .query_row(
                "SELECT title FROM deepchat_sessions WHERE id = 'sess-legacy-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title, "历史加密对话");
    }

    #[test]
    fn detects_orphan_wal_sidecar_before_creating_empty_db() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("agent.db");
        std::fs::write(sqlite_wal_path(&db_path), b"orphan-wal-bytes").unwrap();
        let err = open_sqlite_connection(&db_path, None, false).unwrap_err();
        assert!(matches!(err, StorageOpenError::OrphanWal(_)));
        assert!(!db_path.exists());
    }
}
