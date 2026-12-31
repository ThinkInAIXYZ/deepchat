use crate::backup;
use crate::connection::{
    StorageRegistry, json_to_sql_value, row_to_json_array, row_to_json_object,
};
use crate::security::DatabaseSecurityManager;
use crate::vector_store::VectorAndKnowledgeRegistry;
use rand::RngCore;
use rusqlite::params_from_iter;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

fn read_proxy_frame<R: Read>(reader: &mut R) -> std::io::Result<Value> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid StorageProxy frame length: {len}"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn write_proxy_frame<W: Write>(writer: &mut W, value: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let len = (bytes.len() as u32).to_be_bytes();
    writer.write_all(&len)?;
    writer.write_all(&bytes)?;
    writer.flush()
}

/// Authenticated loopback TCP server enforcing the Single-Writer rule for Wave 2–4:
/// All SQLite, SQLCipher, Vector, Knowledge, Security, and Backup operations from unmigrated
/// Node domains execute synchronously through this Rust server.
pub struct StorageProxyServer {
    addr: String,
    token: String,
    running: Arc<AtomicBool>,
    pub vectors: Arc<VectorAndKnowledgeRegistry>,
}

impl StorageProxyServer {
    pub fn start(
        _user_data_dir: PathBuf,
        registry: Arc<StorageRegistry>,
        security: Arc<DatabaseSecurityManager>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("failed to bind StorageProxyServer: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed setting nonblocking: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .to_string();

        let mut token_bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut token_bytes);
        let token: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();

        let running = Arc::new(AtomicBool::new(true));
        let vectors = Arc::new(VectorAndKnowledgeRegistry::default());

        let loop_running = Arc::clone(&running);
        let loop_token = token.clone();
        let loop_reg = Arc::clone(&registry);
        let loop_sec = Arc::clone(&security);
        let loop_vec = Arc::clone(&vectors);

        thread::Builder::new()
            .name("deepchat-storage-proxy-accept".into())
            .spawn(move || {
                while loop_running.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            let c_token = loop_token.clone();
                            let c_reg = Arc::clone(&loop_reg);
                            let c_sec = Arc::clone(&loop_sec);
                            let c_vec = Arc::clone(&loop_vec);
                            let c_running = Arc::clone(&loop_running);
                            thread::Builder::new()
                                .name("deepchat-storage-proxy-conn".into())
                                .spawn(move || {
                                    handle_connection(
                                        stream, &c_token, &c_reg, &c_sec, &c_vec, &c_running,
                                    );
                                })
                                .ok();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            addr,
            token,
            running,
            vectors,
        })
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn handle_connection(
    mut stream: TcpStream,
    expected_token: &str,
    registry: &StorageRegistry,
    security: &DatabaseSecurityManager,
    vectors: &VectorAndKnowledgeRegistry,
    running: &AtomicBool,
) {
    // First frame must authenticate with the per-boot 256-bit token.
    let Ok(hello) = read_proxy_frame(&mut stream) else {
        return;
    };
    let provided = hello.get("token").and_then(Value::as_str).unwrap_or("");
    if provided != expected_token {
        let _ = write_proxy_frame(
            &mut stream,
            &json!({ "ok": false, "error": "UNAUTHORIZED" }),
        );
        return;
    }
    if write_proxy_frame(&mut stream, &json!({ "ok": true })).is_err() {
        return;
    }

    while running.load(Ordering::SeqCst) {
        let frame = match read_proxy_frame(&mut stream) {
            Ok(f) => f,
            Err(_) => break,
        };
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let outcome = dispatch_proxy_method(method, &params, registry, security, vectors);
        let reply = match outcome {
            Ok(result) => json!({ "ok": true, "result": result }),
            Err(error) => json!({ "ok": false, "error": error }),
        };
        if write_proxy_frame(&mut stream, &reply).is_err() {
            break;
        }
    }
}

pub fn dispatch_proxy_method(
    method: &str,
    params: &Value,
    registry: &StorageRegistry,
    security: &DatabaseSecurityManager,
    vectors: &VectorAndKnowledgeRegistry,
) -> Result<Value, String> {
    if method.starts_with("vector.") || method.starts_with("knowledge.") {
        return vectors.handle_rpc(method, params);
    }
    if method.starts_with("backup.") {
        return backup::handle_rpc(method, params);
    }
    if method.starts_with("security.") {
        return security.handle_rpc(method, params);
    }

    match method {
        "db.open" => {
            let db_path = params
                .get("dbPath")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.open requires dbPath".to_string())?;
            let password = params.get("password").and_then(Value::as_str);
            let handle_id = registry
                .open(Path::new(db_path), password)
                .map_err(|e| e.to_string())?;
            Ok(json!({ "handleId": handle_id }))
        }
        "db.close" => {
            let handle_id = params.get("handleId").and_then(Value::as_str).unwrap_or("");
            Ok(json!({ "closed": registry.close(handle_id) }))
        }
        "db.exec" => {
            let handle_id = params
                .get("handleId")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.exec requires handleId".to_string())?;
            let sql = params
                .get("sql")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.exec requires sql".to_string())?;
            let managed = registry.get(handle_id)?;
            let conn = managed.conn.lock().map_err(|_| "db lock poisoned")?;
            conn.execute_batch(sql).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true }))
        }
        "db.run" => {
            let handle_id = params
                .get("handleId")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.run requires handleId".to_string())?;
            let sql = params
                .get("sql")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.run requires sql".to_string())?;
            let args = extract_sql_params(params);
            let managed = registry.get(handle_id)?;
            let conn = managed.conn.lock().map_err(|_| "db lock poisoned")?;
            let changes = conn
                .execute(sql, params_from_iter(args.iter()))
                .map_err(|e| e.to_string())?;
            let last_insert_rowid = conn.last_insert_rowid();
            Ok(json!({
                "changes": changes,
                "lastInsertRowid": last_insert_rowid,
            }))
        }
        "db.get" | "db.all" => {
            let handle_id = params
                .get("handleId")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{method} requires handleId"))?;
            let sql = params
                .get("sql")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{method} requires sql"))?;
            let pluck = params
                .get("pluck")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw = params.get("raw").and_then(Value::as_bool).unwrap_or(false);
            let args = extract_sql_params(params);
            let managed = registry.get(handle_id)?;
            let conn = managed.conn.lock().map_err(|_| "db lock poisoned")?;
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let col_names: Vec<String> = stmt.column_names().map(str::to_string).collect();
            let col_count = col_names.len();
            let mut rows = stmt
                .query(params_from_iter(args.iter()))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let item = if pluck {
                    if col_count > 0 {
                        crate::connection::sql_value_ref_to_json(
                            row.get_ref(0).map_err(|e| e.to_string())?,
                        )
                    } else {
                        Value::Null
                    }
                } else if raw {
                    row_to_json_array(row, col_count).map_err(|e| e.to_string())?
                } else {
                    row_to_json_object(row, &col_names).map_err(|e| e.to_string())?
                };
                out.push(item);
                if method == "db.get" {
                    break;
                }
            }
            if method == "db.get" {
                Ok(json!({ "row": out.into_iter().next() }))
            } else {
                Ok(json!({ "rows": out }))
            }
        }
        "db.pragma" => {
            let handle_id = params
                .get("handleId")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.pragma requires handleId".to_string())?;
            let pragma = params
                .get("pragma")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.pragma requires pragma".to_string())?;
            let simple = params
                .get("simple")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let managed = registry.get(handle_id)?;
            let conn = managed.conn.lock().map_err(|_| "db lock poisoned")?;
            let sql = format!("PRAGMA {pragma}");
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let col_names: Vec<String> = stmt.column_names().map(str::to_string).collect();
            if col_names.is_empty() {
                stmt.execute([]).map_err(|e| e.to_string())?;
                return Ok(json!({ "rows": [] }));
            }
            let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                if simple {
                    let val = crate::connection::sql_value_ref_to_json(
                        row.get_ref(0).map_err(|e| e.to_string())?,
                    );
                    return Ok(json!({ "simple": val }));
                }
                out.push(row_to_json_object(row, &col_names).map_err(|e| e.to_string())?);
            }
            Ok(json!({ "rows": out }))
        }
        "db.inTransaction" => {
            let handle_id = params.get("handleId").and_then(Value::as_str).unwrap_or("");
            let managed = registry.get(handle_id)?;
            let conn = managed.conn.lock().map_err(|_| "db lock poisoned")?;
            Ok(json!({ "inTransaction": !conn.is_autocommit() }))
        }
        "db.backup" => {
            let handle_id = params
                .get("handleId")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.backup requires handleId".to_string())?;
            let dest_path = params
                .get("destPath")
                .and_then(Value::as_str)
                .ok_or_else(|| "db.backup requires destPath".to_string())?;
            let managed = registry.get(handle_id)?;
            let src_conn = managed.conn.lock().map_err(|_| "db lock poisoned")?;
            let mut dst_conn = rusqlite::Connection::open(dest_path).map_err(|e| e.to_string())?;
            let backup = rusqlite::backup::Backup::new(&src_conn, &mut dst_conn)
                .map_err(|e| e.to_string())?;
            backup
                .run_to_completion(100, Duration::from_millis(5), None)
                .map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true }))
        }
        _ => Err(format!("unsupported StorageProxy method: {method}")),
    }
}

fn extract_sql_params(params: &Value) -> Vec<rusqlite::types::Value> {
    params
        .get("params")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(json_to_sql_value).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_proxy_enforces_auth_and_runs_sqlcipher_crud() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(StorageRegistry::new());
        let security = Arc::new(DatabaseSecurityManager::new(
            dir.path().to_path_buf(),
            Arc::clone(&registry),
        ));
        let server =
            StorageProxyServer::start(dir.path().to_path_buf(), Arc::clone(&registry), security)
                .unwrap();

        // Bad token is rejected
        {
            let mut bad = TcpStream::connect(server.addr()).unwrap();
            write_proxy_frame(&mut bad, &json!({ "token": "bad-token" })).unwrap();
            let ack = read_proxy_frame(&mut bad).unwrap();
            assert_eq!(ack["ok"], false);
        }

        // Valid token opens encrypted DB and runs CRUD
        let mut client = TcpStream::connect(server.addr()).unwrap();
        write_proxy_frame(&mut client, &json!({ "token": server.token() })).unwrap();
        let ack = read_proxy_frame(&mut client).unwrap();
        assert_eq!(ack["ok"], true);

        let db_path = dir.path().join("proxy_test.db");
        write_proxy_frame(
            &mut client,
            &json!({
                "method": "db.open",
                "params": { "dbPath": db_path.to_string_lossy(), "password": "secret-pass" }
            }),
        )
        .unwrap();
        let open_res = read_proxy_frame(&mut client).unwrap();
        assert_eq!(open_res["ok"], true);
        let handle = open_res["result"]["handleId"].as_str().unwrap().to_string();

        write_proxy_frame(
            &mut client,
            &json!({
                "method": "db.exec",
                "params": { "handleId": handle, "sql": "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)" }
            }),
        )
        .unwrap();
        assert_eq!(read_proxy_frame(&mut client).unwrap()["ok"], true);

        write_proxy_frame(
            &mut client,
            &json!({
                "method": "db.run",
                "params": { "handleId": handle, "sql": "INSERT INTO items (name) VALUES (?)", "params": ["测试数据"] }
            }),
        )
        .unwrap();
        let run_res = read_proxy_frame(&mut client).unwrap();
        assert_eq!(run_res["result"]["changes"], 1);

        write_proxy_frame(
            &mut client,
            &json!({
                "method": "db.all",
                "params": { "handleId": handle, "sql": "SELECT id, name FROM items" }
            }),
        )
        .unwrap();
        let all_res = read_proxy_frame(&mut client).unwrap();
        assert_eq!(all_res["result"]["rows"][0]["name"], "测试数据");

        server.shutdown();
        registry.close_all();
    }
}
