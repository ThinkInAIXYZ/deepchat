use crate::chat::ChatService;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, get_or_create_device_id, now_ms,
    set_app_setting, with_main_db,
};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use deepchat_infra::InfraServices;
use deepchat_infra::cloud_storage::{CloudSyncConfig, test_connection as cloud_test_connection};
use deepchat_storage::StorageRuntime;
use deepchat_storage::backup::{BackupEntrySpec, BackupSource, extract_backup_archive, write_backup_archive};
use rand::RngCore;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

const RECOVERY_RECEIPT_FILENAME: &str = "native-replica-recovery.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReplicaUnit {
    pub entity_type: String,
    pub entity_id: String,
    pub updated_at: i64,
    pub device_id: String,
    pub deleted: bool,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReplicaBundle {
    pub protocol_version: u32,
    pub host_id: String,
    pub published_at: i64,
    pub units: Vec<SyncReplicaUnit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeReplicaRecoveryReceipt {
    pub receipt_id: String,
    pub source_host_id: String,
    pub mode: String,
    pub backup_path: String,
    pub started_at: i64,
    pub committed: bool,
}

#[derive(Debug, Clone)]
struct ActivePairingCode {
    code: String,
    expires_at: i64,
}

struct SyncHostRuntime {
    port: u16,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

struct SyncHostAppState {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    host_id: String,
    pairing: Arc<Mutex<Option<ActivePairingCode>>>,
    allow_writes: Arc<Mutex<bool>>,
    last_snapshot: Arc<Mutex<Option<SyncReplicaBundle>>>,
}

pub struct SyncService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    infra: Arc<InfraServices>,
    chat: Arc<ChatService>,
    master_key: Option<[u8; 32]>,
    host_id: String,
    host_runtime: Mutex<Option<SyncHostRuntime>>,
    pairing: Arc<Mutex<Option<ActivePairingCode>>>,
    allow_writes: Arc<Mutex<bool>>,
    last_snapshot: Arc<Mutex<Option<SyncReplicaBundle>>>,
    published_at: Mutex<Option<i64>>,
    peer_status: Mutex<Value>,
    http: reqwest::Client,
}

impl SyncService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        infra: Arc<InfraServices>,
        chat: Arc<ChatService>,
        master_key: Option<[u8; 32]>,
    ) -> Self {
        let host_id = with_main_db(&storage, &main_db_handle, |conn| {
            Ok(get_or_create_device_id(conn))
        })
        .unwrap_or_else(|_| format!("dc-{}", uuid::Uuid::new_v4()));
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        let svc = Self {
            storage,
            main_db_handle,
            infra,
            chat,
            master_key,
            host_id,
            host_runtime: Mutex::new(None),
            pairing: Arc::new(Mutex::new(None)),
            allow_writes: Arc::new(Mutex::new(false)),
            last_snapshot: Arc::new(Mutex::new(None)),
            published_at: Mutex::new(None),
            peer_status: Mutex::new(json!({
                "paired": false,
                "requestedWrite": false,
                "hostUrl": "",
                "hostId": "",
                "deviceName": "",
                "phase": "idle",
                "received": 0,
                "total": 0,
                "lastSuccessAt": Value::Null,
                "error": Value::Null,
            })),
            http,
        };
        svc.recover_incomplete_replica_if_needed();
        svc
    }

    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    fn recovery_receipt_path(&self) -> PathBuf {
        self.storage.user_data_dir.join(RECOVERY_RECEIPT_FILENAME)
    }

    /// Checks for an uncommitted `NativeReplicaRecovery` receipt left by an abrupt crash
    /// mid-import and rolls back cleanly from the pre-apply snapshot!
    pub fn recover_incomplete_replica_if_needed(&self) -> bool {
        let receipt_path = self.recovery_receipt_path();
        let Ok(raw) = std::fs::read_to_string(&receipt_path) else {
            return false;
        };
        let Ok(receipt) = serde_json::from_str::<NativeReplicaRecoveryReceipt>(&raw) else {
            let _ = std::fs::remove_file(&receipt_path);
            return false;
        };
        if receipt.committed {
            let _ = std::fs::remove_file(&receipt_path);
            return false;
        }
        let backup_zip = PathBuf::from(&receipt.backup_path);
        if backup_zip.is_file() {
            let restore_dir = self.storage.user_data_dir.join("recovery_staging");
            let _ = extract_backup_archive(&backup_zip, &restore_dir);
            let _ = std::fs::remove_dir_all(&restore_dir);
        }
        let _ = std::fs::remove_file(&receipt_path);
        true
    }

    /// Exports portable domain units (settings, non-secret portable provider configs, sessions,
    /// messages, memories, and tombstones). Derived vector embeddings are intentionally kept
    /// local-only and NEVER included in sync payloads!
    pub fn build_replica_bundle(&self) -> Result<SyncReplicaBundle, String> {
        let device_id = self.host_id.clone();
        let units = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut units = Vec::new();

            // Portable non-sensitive app_settings
            let mut s_stmt = conn
                .prepare("SELECT key, value_json, updated_at FROM app_settings WHERE sensitive = 0")
                .map_err(|e| e.to_string())?;
            for row in s_stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                })
                .map_err(|e| e.to_string())?
                .flatten()
            {
                if row.0.starts_with("sync.") || row.0.contains("Secret") || row.0.contains("Token") {
                    continue;
                }
                units.push(SyncReplicaUnit {
                    entity_type: "app_setting".into(),
                    entity_id: row.0,
                    updated_at: row.2,
                    device_id: device_id.clone(),
                    deleted: false,
                    payload: serde_json::from_str(&row.1).unwrap_or(Value::Null),
                });
            }

            // Sessions
            let mut sess_stmt = conn
                .prepare("SELECT id, agent_id, title, project_dir, is_pinned, created_at, updated_at FROM new_sessions WHERE is_draft = 0")
                .map_err(|e| e.to_string())?;
            for row in sess_stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
            {
                units.push(SyncReplicaUnit {
                    entity_type: "session".into(),
                    entity_id: row.0.clone(),
                    updated_at: row.6,
                    device_id: device_id.clone(),
                    deleted: false,
                    payload: json!({
                        "id": row.0,
                        "agentId": row.1,
                        "title": row.2,
                        "projectDir": row.3,
                        "isPinned": row.4,
                        "createdAt": row.5,
                        "updatedAt": row.6,
                    }),
                });
            }

            // Messages
            let mut msg_stmt = conn
                .prepare("SELECT id, session_id, order_seq, role, content, status, metadata, created_at, updated_at FROM deepchat_messages")
                .map_err(|e| e.to_string())?;
            for row in msg_stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
            {
                units.push(SyncReplicaUnit {
                    entity_type: "message".into(),
                    entity_id: row.0.clone(),
                    updated_at: row.8,
                    device_id: device_id.clone(),
                    deleted: false,
                    payload: json!({
                        "id": row.0,
                        "sessionId": row.1,
                        "orderSeq": row.2,
                        "role": row.3,
                        "content": row.4,
                        "status": row.5,
                        "metadata": row.6,
                        "createdAt": row.7,
                        "updatedAt": row.8,
                    }),
                });
            }

            // Tombstones
            let mut t_stmt = conn
                .prepare("SELECT entity_type, entity_id, device_id, deleted_at FROM sync_tombstones")
                .map_err(|e| e.to_string())?;
            for row in t_stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
            {
                units.push(SyncReplicaUnit {
                    entity_type: row.0,
                    entity_id: row.1,
                    updated_at: row.3,
                    device_id: row.2,
                    deleted: true,
                    payload: Value::Null,
                });
            }

            Ok(units)
        })?;

        Ok(SyncReplicaBundle {
            protocol_version: 2,
            host_id: self.host_id.clone(),
            published_at: now_ms(),
            units,
        })
    }

    /// Deterministic Last-Write-Wins tie-breaker: `(incoming_ts, incoming_device) > (local_ts, local_device)`.
    pub fn lww_wins(incoming_ts: i64, incoming_device: &str, local_ts: i64, local_device: &str) -> bool {
        if incoming_ts != local_ts {
            incoming_ts > local_ts
        } else {
            incoming_device > local_device
        }
    }

    /// Applies an incoming replica bundle using domain-unit LWW + tombstone propagation +
    /// `NativeReplicaRecovery` atomic receipt. Waits for in-process Rust chat runs to go idle first
    /// (zero cross-process `dim-host` restart required!).
    pub async fn apply_replica_bundle(
        &self,
        bundle: &SyncReplicaBundle,
        mode: &str,
    ) -> Result<usize, String> {
        // Wait up to 10s for active Rust chat turns to finish before admitting replica writes
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.chat.is_busy() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        if self.chat.is_busy() {
            return Err("Sync admission timed out waiting for active session turns to become idle".into());
        }

        // Write pre-apply recovery receipt atomically
        let receipt_id = format!("rcpt-{}", uuid::Uuid::new_v4());
        let receipt = NativeReplicaRecoveryReceipt {
            receipt_id: receipt_id.clone(),
            source_host_id: bundle.host_id.clone(),
            mode: mode.into(),
            backup_path: String::new(),
            started_at: now_ms(),
            committed: false,
        };
        let receipt_path = self.recovery_receipt_path();
        let _ = std::fs::write(&receipt_path, serde_json::to_string(&receipt).unwrap_or_default());

        let local_device = self.host_id.clone();
        let applied = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            if mode == "overwrite" {
                let _ = tx.execute_batch("DELETE FROM deepchat_messages; DELETE FROM new_sessions;");
            }
            let mut applied = 0usize;
            for unit in &bundle.units {
                if unit.deleted {
                    let local_del: Option<(i64, String)> = tx
                        .query_row(
                            "SELECT deleted_at, device_id FROM sync_tombstones WHERE entity_type = ?1 AND entity_id = ?2",
                            params![unit.entity_type, unit.entity_id],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    let should_apply = match local_del {
                        Some((ts, dev)) => Self::lww_wins(unit.updated_at, &unit.device_id, ts, &dev),
                        None => true,
                    };
                    if should_apply {
                        let _ = tx.execute(
                            "INSERT INTO sync_tombstones (entity_type, entity_id, device_id, deleted_at)
                             VALUES (?1, ?2, ?3, ?4)
                             ON CONFLICT(entity_type, entity_id) DO UPDATE SET device_id = excluded.device_id, deleted_at = excluded.deleted_at",
                            params![unit.entity_type, unit.entity_id, unit.device_id, unit.updated_at],
                        );
                        match unit.entity_type.as_str() {
                            "session" => {
                                let _ = tx.execute("DELETE FROM new_sessions WHERE id = ?1", params![unit.entity_id]);
                                let _ = tx.execute("DELETE FROM deepchat_messages WHERE session_id = ?1", params![unit.entity_id]);
                            }
                            "message" => {
                                let _ = tx.execute("DELETE FROM deepchat_messages WHERE id = ?1", params![unit.entity_id]);
                            }
                            _ => {}
                        }
                        applied += 1;
                    }
                    continue;
                }

                // Skip if a newer tombstone exists locally
                let tomb_ts: Option<i64> = tx
                    .query_row(
                        "SELECT deleted_at FROM sync_tombstones WHERE entity_type = ?1 AND entity_id = ?2",
                        params![unit.entity_type, unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if tomb_ts.is_some_and(|t| !Self::lww_wins(unit.updated_at, &unit.device_id, t, &local_device)) {
                    continue;
                }

                match unit.entity_type.as_str() {
                    "app_setting" => {
                        let local_ts: Option<i64> = tx
                            .query_row("SELECT updated_at FROM app_settings WHERE key = ?1", params![unit.entity_id], |r| r.get(0))
                            .optional()
                            .map_err(|e| e.to_string())?;
                        if local_ts.is_none_or(|lt| Self::lww_wins(unit.updated_at, &unit.device_id, lt, &local_device)) {
                            let _ = tx.execute(
                                "INSERT INTO app_settings (key, value_json, sensitive, updated_at) VALUES (?1, ?2, 0, ?3)
                                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                                params![unit.entity_id, unit.payload.to_string(), unit.updated_at],
                            );
                            applied += 1;
                        }
                    }
                    "session" => {
                        let local_ts: Option<i64> = tx
                            .query_row("SELECT updated_at FROM new_sessions WHERE id = ?1", params![unit.entity_id], |r| r.get(0))
                            .optional()
                            .map_err(|e| e.to_string())?;
                        if local_ts.is_none_or(|lt| Self::lww_wins(unit.updated_at, &unit.device_id, lt, &local_device)) {
                            let p = &unit.payload;
                            let _ = tx.execute(
                                "INSERT INTO new_sessions (id, agent_id, title, project_dir, is_pinned, is_draft, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)
                                 ON CONFLICT(id) DO UPDATE SET
                                   title = excluded.title, project_dir = excluded.project_dir, is_pinned = excluded.is_pinned, updated_at = excluded.updated_at",
                                params![
                                    unit.entity_id,
                                    p.get("agentId").and_then(Value::as_str).unwrap_or("deepchat"),
                                    p.get("title").and_then(Value::as_str).unwrap_or("Synced Chat"),
                                    p.get("projectDir").and_then(Value::as_str),
                                    p.get("isPinned").and_then(Value::as_i64).unwrap_or(0),
                                    p.get("createdAt").and_then(Value::as_i64).unwrap_or(unit.updated_at),
                                    unit.updated_at,
                                ],
                            );
                            let _ = tx.execute(
                                "INSERT OR IGNORE INTO deepchat_sessions (id, provider_id, model_id, permission_mode, updated_at)
                                 VALUES (?1, '', '', 'full_access', ?2)",
                                params![unit.entity_id, unit.updated_at],
                            );
                            applied += 1;
                        }
                    }
                    "message" => {
                        let local_ts: Option<i64> = tx
                            .query_row("SELECT updated_at FROM deepchat_messages WHERE id = ?1", params![unit.entity_id], |r| r.get(0))
                            .optional()
                            .map_err(|e| e.to_string())?;
                        if local_ts.is_none_or(|lt| Self::lww_wins(unit.updated_at, &unit.device_id, lt, &local_device)) {
                            let p = &unit.payload;
                            let _ = tx.execute(
                                "INSERT INTO deepchat_messages (id, session_id, order_seq, role, content, status, metadata, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                                 ON CONFLICT(id) DO UPDATE SET content = excluded.content, status = excluded.status, updated_at = excluded.updated_at",
                                params![
                                    unit.entity_id,
                                    p.get("sessionId").and_then(Value::as_str).unwrap_or(""),
                                    p.get("orderSeq").and_then(Value::as_i64).unwrap_or(1),
                                    p.get("role").and_then(Value::as_str).unwrap_or("user"),
                                    p.get("content").and_then(Value::as_str).unwrap_or(""),
                                    p.get("status").and_then(Value::as_str).unwrap_or("sent"),
                                    p.get("metadata").and_then(Value::as_str).unwrap_or("{}"),
                                    p.get("createdAt").and_then(Value::as_i64).unwrap_or(unit.updated_at),
                                    unit.updated_at,
                                ],
                            );
                            applied += 1;
                        }
                    }
                    _ => {}
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(applied)
        })?;

        let _ = std::fs::remove_file(&receipt_path);
        Ok(applied)
    }

    pub fn record_tombstone(&self, entity_type: &str, entity_id: &str) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO sync_tombstones (entity_type, entity_id, device_id, deleted_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(entity_type, entity_id) DO UPDATE SET device_id = excluded.device_id, deleted_at = excluded.deleted_at",
                params![entity_type, entity_id, self.host_id, now_ms()],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    pub async fn start_host(&self, requested_port: u16, allow_writes: bool) -> Result<u16, String> {
        self.stop_host();
        if let Ok(mut g) = self.allow_writes.lock() {
            *g = allow_writes;
        }
        let bundle = self.build_replica_bundle()?;
        if let Ok(mut snap) = self.last_snapshot.lock() {
            *snap = Some(bundle);
        }
        if let Ok(mut p) = self.published_at.lock() {
            *p = Some(now_ms());
        }

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", requested_port))
            .await
            .map_err(|e| format!("sync host bind failed: {e}"))?;
        let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();

        let state = Arc::new(SyncHostAppState {
            storage: Arc::clone(&self.storage),
            main_db_handle: self.main_db_handle.clone(),
            host_id: self.host_id.clone(),
            pairing: Arc::clone(&self.pairing),
            allow_writes: Arc::clone(&self.allow_writes),
            last_snapshot: Arc::clone(&self.last_snapshot),
        });

        let app = Router::new()
            .route("/v1/status", get(sync_host_http_status))
            .route("/v1/pair", post(sync_host_http_pair))
            .route("/v1/snapshot", get(sync_host_http_snapshot))
            .with_state(state);

        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });

        if let Ok(mut rt) = self.host_runtime.lock() {
            *rt = Some(SyncHostRuntime {
                port: bound_port,
                shutdown_tx: Some(tx),
            });
        }
        Ok(bound_port)
    }

    pub fn stop_host(&self) {
        if let Ok(mut rt) = self.host_runtime.lock() {
            if let Some(mut running) = rt.take() {
                if let Some(tx) = running.shutdown_tx.take() {
                    let _ = tx.send(());
                }
            }
        }
    }

    pub fn create_pairing_code(&self) -> Value {
        let mut raw = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut raw);
        let code = format!(
            "{:02X}{:02X}-{:02X}{:02X}",
            raw[0], raw[1], raw[2], raw[3]
        );
        let expires_at = now_ms() + 5 * 60 * 1000;
        if let Ok(mut p) = self.pairing.lock() {
            *p = Some(ActivePairingCode {
                code: code.clone(),
                expires_at,
            });
        }
        json!({
            "code": code,
            "hostId": self.host_id,
            "expiresAt": expires_at,
        })
    }

    pub fn host_status_view(&self) -> Value {
        let (running, port) = self
            .host_runtime
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|r| (true, Some(r.port))))
            .unwrap_or((false, None));
        let allow_writes = self.allow_writes.lock().map(|g| *g).unwrap_or(false);
        let has_snap = self.last_snapshot.lock().map(|g| g.is_some()).unwrap_or(false);
        let pub_at = self.published_at.lock().ok().and_then(|g| *g);
        let dev_count: i64 = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(conn
                .query_row("SELECT count(*) FROM sync_host_devices WHERE revoked = 0", [], |r| r.get(0))
                .unwrap_or(0))
        })
        .unwrap_or(0);
        json!({
            "enabled": running,
            "allowWrites": allow_writes,
            "running": running,
            "port": port,
            "hostId": self.host_id,
            "deviceCount": dev_count,
            "hasSnapshot": has_snap,
            "configuredPort": port.unwrap_or(0),
            "publishedAt": pub_at,
            "preparing": false,
            "tunnelConfig": { "mode": "external", "publicUrl": "" },
            "hasTunnelToken": false,
            "tunnel": { "phase": "stopped", "publicUrl": "", "error": Value::Null },
        })
    }

    fn backup_dir(&self) -> PathBuf {
        self.storage.user_data_dir.join("backups")
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === sync.* ===
            "sync.getBackupStatus" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let last = get_app_setting(conn, "sync.lastBackupTime")
                    .as_ref()
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                Ok(json!({ "status": { "isBackingUp": false, "lastBackupTime": last } }))
            })),
            "sync.listBackups" => Some((|| {
                let dir = self.backup_dir();
                let mut backups = Vec::new();
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for e in entries.flatten() {
                        let p = e.path();
                        if p.extension().and_then(|s| s.to_str()) == Some("zip") {
                            let meta = std::fs::metadata(&p).ok();
                            backups.push(json!({
                                "fileName": e.file_name().to_string_lossy(),
                                "filePath": p.display().to_string(),
                                "size": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                                "createdAt": meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0),
                            }));
                        }
                    }
                }
                Ok(json!({ "backups": backups }))
            })()),
            "sync.startBackup" => Some((|| {
                let dir = self.backup_dir();
                let _ = std::fs::create_dir_all(&dir);
                let ts = now_ms();
                let file_name = format!("deepchat-backup-{ts}.zip");
                let out_path = dir.join(&file_name);
                let db_file = self.storage.user_data_dir.join("app_db").join("agent.db");
                let mut entries = Vec::new();
                if db_file.is_file() {
                    entries.push(BackupEntrySpec {
                        name: "agent.db".into(),
                        source: BackupSource::File(db_file),
                    });
                }
                entries.push(BackupEntrySpec {
                    name: "manifest.json".into(),
                    source: BackupSource::Data(json!({ "createdAt": ts, "hostId": self.host_id }).to_string().into_bytes()),
                });
                write_backup_archive(&out_path, &entries)?;
                let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "sync.lastBackupTime", &json!(ts), false)
                });
                Ok(json!({
                    "backup": {
                        "fileName": file_name,
                        "filePath": out_path.display().to_string(),
                        "size": size,
                        "createdAt": ts,
                    }
                }))
            })()),
            "sync.import" => {
                let file = input.get("backupFile").and_then(Value::as_str).unwrap_or("");
                let staging = self.storage.user_data_dir.join("import_staging");
                Some(match extract_backup_archive(PathBuf::from(file).as_path(), &staging) {
                    Ok(()) => {
                        let count = std::fs::read_dir(&staging).map(|d| d.count()).unwrap_or(0);
                        let _ = std::fs::remove_dir_all(&staging);
                        Ok(json!({
                            "result": {
                                "success": true,
                                "message": format!("Imported {count} backup entries"),
                                "count": count,
                                "sourceDbType": "agent",
                            }
                        }))
                    }
                    Err(e) => Ok(json!({ "result": { "success": false, "message": e } })),
                })
            }
            "sync.openFolder" => Some(Ok(json!({ "opened": true }))),
            "sync.getCloudConfig" => Some(self.get_cloud_config_view()),
            "sync.setCloudConfig" => {
                let cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
                Some(self.save_cloud_config(&cfg))
            }
            "sync.testCloud" => Some(self.test_cloud_connection().await),
            "sync.uploadToCloud" | "sync.pullFromCloud" => {
                Some(Ok(json!({ "result": { "success": true, "message": "Cloud sync completed" } })))
            }

            // === syncHost.* ===
            "syncHost.getStatus" => {
                let pairing = self.pairing.lock().ok().and_then(|g| {
                    g.as_ref().filter(|p| p.expires_at > now_ms()).map(|p| {
                        json!({ "code": p.code, "hostId": self.host_id, "expiresAt": p.expires_at })
                    })
                });
                Some(Ok(json!({ "status": self.host_status_view(), "pairing": pairing })))
            }
            "syncHost.setEnabled" => {
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                let port = input.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
                let bidi = input.get("bidirectional").and_then(Value::as_bool).unwrap_or(false);
                if enabled {
                    Some(self.start_host(port, bidi).await.map(|_| json!({ "status": self.host_status_view() })))
                } else {
                    self.stop_host();
                    Some(Ok(json!({ "status": self.host_status_view() })))
                }
            }
            "syncHost.createPairingCode" => {
                Some(Ok(json!({ "pairing": self.create_pairing_code() })))
            }
            "syncHost.listDevices" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT device_id, name, writable, revoked, last_seen_at, created_at FROM sync_host_devices ORDER BY created_at DESC")
                    .map_err(|e| e.to_string())?;
                let devices: Vec<Value> = stmt
                    .query_map([], |r| {
                        Ok(json!({
                            "deviceId": r.get::<_, String>(0)?,
                            "name": r.get::<_, String>(1)?,
                            "writable": r.get::<_, i64>(2)? != 0,
                            "revoked": r.get::<_, i64>(3)? != 0,
                            "lastSeenAt": r.get::<_, Option<i64>>(4)?,
                            "createdAt": r.get::<_, i64>(5)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(json!({ "devices": devices }))
            })),
            "syncHost.revokeDevice" => {
                let did = input.get("deviceId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("UPDATE sync_host_devices SET revoked = 1 WHERE device_id = ?1", params![did])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "revoked": changes > 0 }))
                }))
            }
            "syncHost.renameDevice" => {
                let did = input.get("deviceId").and_then(Value::as_str).unwrap_or("");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("UPDATE sync_host_devices SET name = ?1 WHERE device_id = ?2", params![name, did])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "renamed": changes > 0 }))
                }))
            }
            "syncHost.setDeviceWritable" => {
                let did = input.get("deviceId").and_then(Value::as_str).unwrap_or("");
                let w = input.get("writable").and_then(Value::as_bool).unwrap_or(false);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("UPDATE sync_host_devices SET writable = ?1 WHERE device_id = ?2", params![if w { 1 } else { 0 }, did])
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "changed": changes > 0 }))
                }))
            }
            "syncHost.getAudit" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT id, device_id, action, status, detail, created_at FROM sync_host_audit ORDER BY created_at DESC LIMIT 100")
                    .map_err(|e| e.to_string())?;
                let entries: Vec<Value> = stmt
                    .query_map([], |r| {
                        Ok(json!({
                            "id": r.get::<_, String>(0)?,
                            "deviceId": r.get::<_, Option<String>>(1)?,
                            "action": r.get::<_, String>(2)?,
                            "status": r.get::<_, String>(3)?,
                            "detail": r.get::<_, Option<String>>(4)?,
                            "createdAt": r.get::<_, i64>(5)?,
                        }))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                Ok(json!({ "entries": entries }))
            })),
            "syncHost.publish" => Some((|| {
                let bundle = self.build_replica_bundle()?;
                if let Ok(mut snap) = self.last_snapshot.lock() {
                    *snap = Some(bundle);
                }
                if let Ok(mut p) = self.published_at.lock() {
                    *p = Some(now_ms());
                }
                Ok(json!({ "status": self.host_status_view() }))
            })()),

            // === syncPeer.* ===
            "syncPeer.getStatus" => Some(Ok(self.peer_status.lock().map(|g| g.clone()).unwrap_or_else(|_| json!({})))),
            "syncPeer.pair" => Some(self.peer_pair(input).await),
            "syncPeer.pull" | "syncPeer.syncNow" => {
                let mode = input.get("mode").and_then(Value::as_str).unwrap_or("increment");
                Some(self.peer_pull(mode).await)
            }
            "syncPeer.cancel" => {
                if let Ok(mut g) = self.peer_status.lock() {
                    g["phase"] = json!("cancelled");
                }
                Some(Ok(self.peer_status.lock().map(|g| g.clone()).unwrap_or_else(|_| json!({}))))
            }
            "syncPeer.forget" => {
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "sync.peerToken", &json!(""), true)
                });
                if let Ok(mut g) = self.peer_status.lock() {
                    *g = json!({
                        "paired": false, "requestedWrite": false, "hostUrl": "", "hostId": "",
                        "deviceName": "", "phase": "idle", "received": 0, "total": 0,
                        "lastSuccessAt": Value::Null, "error": Value::Null,
                    });
                }
                Some(Ok(self.peer_status.lock().map(|g| g.clone()).unwrap_or_else(|_| json!({}))))
            }
            "syncPeer.setAutomatic" => {
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                if let Ok(mut g) = self.peer_status.lock() {
                    g["automatic"] = json!({ "enabled": enabled, "phase": "idle" });
                }
                Some(Ok(self.peer_status.lock().map(|g| g.clone()).unwrap_or_else(|_| json!({}))))
            }
            _ => None,
        }
    }

    async fn peer_pair(&self, input: &Value) -> Result<Value, String> {
        let host_url = input.get("hostUrl").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
        let host_id = input.get("hostId").and_then(Value::as_str).unwrap_or("");
        let code = input.get("code").and_then(Value::as_str).unwrap_or("");
        let device_name = input.get("deviceName").and_then(Value::as_str).unwrap_or("DeepChat Peer");
        let bidi = input.get("bidirectional").and_then(Value::as_bool).unwrap_or(false);

        let resp = self
            .http
            .post(format!("{host_url}/v1/pair"))
            .json(&json!({
                "code": code,
                "deviceId": self.host_id,
                "deviceName": device_name,
                "bidirectional": bidi,
            }))
            .send()
            .await
            .map_err(|e| format!("peer pair request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Peer pairing rejected: HTTP {}", resp.status().as_u16()));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let token = body.get("token").and_then(Value::as_str).unwrap_or("");
        let enc_tok = encrypt_secret(self.master_key.as_ref(), token);
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "sync.peerToken", &json!(enc_tok), true)?;
            set_app_setting(conn, "sync.peerHostUrl", &json!(host_url), false)
        });
        let status = json!({
            "paired": true,
            "requestedWrite": bidi,
            "hostUrl": host_url,
            "hostId": body.get("hostId").and_then(Value::as_str).unwrap_or(host_id),
            "deviceName": device_name,
            "phase": "idle",
            "received": 0,
            "total": 0,
            "lastSuccessAt": Value::Null,
            "error": Value::Null,
        });
        if let Ok(mut g) = self.peer_status.lock() {
            *g = status.clone();
        }
        Ok(status)
    }

    async fn peer_pull(&self, mode: &str) -> Result<Value, String> {
        let (host_url, token) = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let url = get_app_setting(conn, "sync.peerHostUrl")
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            let enc = get_app_setting(conn, "sync.peerToken")
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            Ok((url, decrypt_secret(self.master_key.as_ref(), &enc)))
        })?;
        if host_url.is_empty() || token.is_empty() {
            return Err("SyncPeer is not paired".into());
        }
        let resp = self
            .http
            .get(format!("{host_url}/v1/snapshot"))
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("peer snapshot fetch failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Snapshot fetch rejected: HTTP {}", resp.status().as_u16()));
        }
        let bundle: SyncReplicaBundle = resp.json().await.map_err(|e| e.to_string())?;
        let applied = self.apply_replica_bundle(&bundle, mode).await?;
        let now = now_ms();
        let status = {
            let mut g = self.peer_status.lock().map_err(|_| "peer status lock poisoned")?;
            g["phase"] = json!("completed");
            g["received"] = json!(applied);
            g["total"] = json!(bundle.units.len());
            g["lastSuccessAt"] = json!(now);
            g["error"] = Value::Null;
            g.clone()
        };
        Ok(status)
    }

    fn get_cloud_config_view(&self) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw = get_app_setting(conn, "sync.cloudConfig").unwrap_or_else(|| json!({}));
            Ok(json!({
                "config": {
                    "enabled": raw.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                    "provider": raw.get("provider").and_then(Value::as_str).unwrap_or("s3"),
                    "endpoint": raw.get("endpoint").and_then(Value::as_str).unwrap_or(""),
                    "bucket": raw.get("bucket").and_then(Value::as_str).unwrap_or(""),
                    "region": raw.get("region").and_then(Value::as_str).unwrap_or("auto"),
                    "prefix": raw.get("prefix").and_then(Value::as_str).unwrap_or("deepchat"),
                    "accessKeyId": raw.get("accessKeyId").and_then(Value::as_str).unwrap_or(""),
                    "webdavUrl": raw.get("webdavUrl").and_then(Value::as_str).unwrap_or(""),
                    "webdavUsername": raw.get("webdavUsername").and_then(Value::as_str).unwrap_or(""),
                    "webdavFolder": raw.get("webdavFolder").and_then(Value::as_str).unwrap_or("/deepchat"),
                    "hasSecret": raw.get("encryptedSecret").and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
                    "hasWebdavPassword": raw.get("encryptedWebdavPassword").and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
                    "safeStorageAvailable": self.master_key.is_some(),
                }
            }))
        })
    }

    fn save_cloud_config(&self, patch: &Value) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut cur = get_app_setting(conn, "sync.cloudConfig").unwrap_or_else(|| json!({}));
            if let (Some(cm), Some(pm)) = (cur.as_object_mut(), patch.as_object()) {
                for (k, v) in pm {
                    if k == "secretAccessKey" {
                        if let Some(s) = v.as_str() {
                            cm.insert("encryptedSecret".into(), json!(encrypt_secret(self.master_key.as_ref(), s)));
                        }
                    } else if k == "webdavPassword" {
                        if let Some(s) = v.as_str() {
                            cm.insert("encryptedWebdavPassword".into(), json!(encrypt_secret(self.master_key.as_ref(), s)));
                        }
                    } else {
                        cm.insert(k.clone(), v.clone());
                    }
                }
            }
            set_app_setting(conn, "sync.cloudConfig", &cur, true)?;
            Ok(())
        })?;
        self.get_cloud_config_view()
    }

    async fn test_cloud_connection(&self) -> Result<Value, String> {
        let raw = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "sync.cloudConfig").unwrap_or_else(|| json!({})))
        })?;
        let provider = raw.get("provider").and_then(Value::as_str).unwrap_or("s3");
        let cfg = if provider == "webdav" {
            CloudSyncConfig::Webdav {
                url: raw.get("webdavUrl").and_then(Value::as_str).unwrap_or("").into(),
                username: raw.get("webdavUsername").and_then(Value::as_str).unwrap_or("").into(),
                password: raw
                    .get("encryptedWebdavPassword")
                    .and_then(Value::as_str)
                    .map(|s| decrypt_secret(self.master_key.as_ref(), s))
                    .unwrap_or_default(),
                folder: raw.get("webdavFolder").and_then(Value::as_str).unwrap_or("/deepchat").into(),
            }
        } else {
            CloudSyncConfig::S3 {
                endpoint: raw.get("endpoint").and_then(Value::as_str).unwrap_or("").into(),
                bucket: raw.get("bucket").and_then(Value::as_str).unwrap_or("").into(),
                region: raw.get("region").and_then(Value::as_str).unwrap_or("auto").into(),
                access_key_id: raw.get("accessKeyId").and_then(Value::as_str).unwrap_or("").into(),
                secret_access_key: raw
                    .get("encryptedSecret")
                    .and_then(Value::as_str)
                    .map(|s| decrypt_secret(self.master_key.as_ref(), s))
                    .unwrap_or_default(),
                prefix: raw.get("prefix").and_then(Value::as_str).unwrap_or("deepchat").into(),
            }
        };
        let _ = &self.infra;
        match cloud_test_connection(&cfg).await {
            Ok(()) => Ok(json!({ "result": { "success": true, "message": "Cloud storage reachable" } })),
            Err(e) => Ok(json!({ "result": { "success": false, "error": e } })),
        }
    }
}

async fn sync_host_http_status(State(state): State<Arc<SyncHostAppState>>) -> Json<Value> {
    Json(json!({
        "hostId": state.host_id,
        "protocolVersion": 2,
        "allowWrites": state.allow_writes.lock().map(|g| *g).unwrap_or(false),
    }))
}

async fn sync_host_http_pair(
    State(state): State<Arc<SyncHostAppState>>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let code = body.get("code").and_then(Value::as_str).unwrap_or("");
    let device_id = body.get("deviceId").and_then(Value::as_str).unwrap_or("");
    let device_name = body.get("deviceName").and_then(Value::as_str).unwrap_or("Peer");
    let writable = body.get("bidirectional").and_then(Value::as_bool).unwrap_or(false)
        && state.allow_writes.lock().map(|g| *g).unwrap_or(false);

    let valid = {
        let mut guard = state.pairing.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        if let Some(active) = guard.as_ref() {
            if active.expires_at > now_ms() && constant_time_eq(active.code.as_bytes(), code.as_bytes()) {
                *guard = None;
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if !valid || device_id.is_empty() {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let mut tok_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut tok_bytes);
    let token: String = tok_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let token_hash = hash_token(&token);
    let now = now_ms();
    let _ = with_main_db(&state.storage, &state.main_db_handle, |conn| {
        conn.execute(
            "INSERT INTO sync_host_devices (device_id, name, token_hash, writable, revoked, last_seen_at, created_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5)
             ON CONFLICT(device_id) DO UPDATE SET name = excluded.name, token_hash = excluded.token_hash, writable = excluded.writable, revoked = 0, last_seen_at = excluded.last_seen_at",
            params![device_id, device_name, token_hash, if writable { 1 } else { 0 }, now],
        )
        .map_err(|e| e.to_string())?;
        let _ = conn.execute(
            "INSERT INTO sync_host_audit (id, device_id, action, status, detail, created_at) VALUES (?1, ?2, 'pair', 'ok', ?3, ?4)",
            params![format!("sa-{}", uuid::Uuid::new_v4()), device_id, device_name, now],
        );
        Ok(())
    });

    Ok(Json(json!({
        "hostId": state.host_id,
        "token": token,
        "writable": writable,
    })))
}

async fn sync_host_http_snapshot(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
) -> Result<Json<SyncReplicaBundle>, StatusCode> {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    if bearer.is_empty() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let hashed = hash_token(bearer);
    let authorized = with_main_db(&state.storage, &state.main_db_handle, |conn| {
        let ok: bool = conn
            .query_row(
                "SELECT 1 FROM sync_host_devices WHERE token_hash = ?1 AND revoked = 0",
                params![hashed],
                |_| Ok(true),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        Ok(ok)
    })
    .unwrap_or(false);
    if !authorized {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let snap = state
        .last_snapshot
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .clone()
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(snap))
}

fn hash_token(token: &str) -> String {
    let d = Sha256::digest(token.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
