use crate::chat::ChatService;
use crate::runtime_ctx::{CoreRuntimeContext, open_os_target};
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, get_or_create_device_id, main_db_path, now_ms,
    set_app_setting, table_columns, with_main_db,
};
use crate::tools::ToolsAndToolchainsService;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use deepchat_infra::InfraServices;
use deepchat_infra::cloud_storage::{
    CloudSyncConfig, download_latest as cloud_download_latest,
    test_connection as cloud_test_connection, upload_backup as cloud_upload_backup,
};
use deepchat_storage::StorageRuntime;
use deepchat_storage::backup::{
    backup_filename, create_electron_backup, extract_backup_archive,
    import_sqlite_tables_incremental, is_machine_local_setting, locate_extracted_db,
    parse_backup_timestamp, read_backup_manifest, restore_configs_from_extracted,
    snapshot_db_before_restore,
};
use deepchat_storage::connection::is_plaintext_sqlite_file;
use rand::RngCore;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;

const RECOVERY_RECEIPT_FILENAME: &str = "native-replica-recovery.json";
const PEER_STATE_SETTING_KEY: &str = "sync.peerState";
const HOST_CONFIG_SETTING_KEY: &str = "sync.hostConfig";
const CLOUD_CONFIG_SETTING_KEY: &str = "sync.cloudConfig";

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostTunnelConfigState {
    mode: String,
    public_url: String,
    #[serde(default)]
    encrypted_token: Option<String>,
    #[serde(default)]
    configured_port: u16,
    #[serde(default)]
    allow_writes: bool,
}

impl Default for HostTunnelConfigState {
    fn default() -> Self {
        Self {
            mode: "external".into(),
            public_url: String::new(),
            encrypted_token: None,
            configured_port: 0,
            allow_writes: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostTunnelStatusState {
    phase: String,
    public_url: String,
    error: Option<String>,
}

impl Default for HostTunnelStatusState {
    fn default() -> Self {
        Self {
            phase: "stopped".into(),
            public_url: String::new(),
            error: None,
        }
    }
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
    app_version: String,
    pairing: Arc<Mutex<Option<ActivePairingCode>>>,
    allow_writes: Arc<Mutex<bool>>,
    last_snapshot: Arc<Mutex<Option<SyncReplicaBundle>>>,
    published_at: Arc<Mutex<Option<i64>>>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
}

pub struct SyncService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    infra: Arc<InfraServices>,
    chat: Arc<ChatService>,
    tools: Arc<ToolsAndToolchainsService>,
    master_key: Option<[u8; 32]>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
    host_id: String,
    host_runtime: Mutex<Option<SyncHostRuntime>>,
    tunnel_process: Mutex<Option<Child>>,
    tunnel_config: Mutex<HostTunnelConfigState>,
    tunnel_status: Arc<Mutex<HostTunnelStatusState>>,
    pairing: Arc<Mutex<Option<ActivePairingCode>>>,
    allow_writes: Arc<Mutex<bool>>,
    last_snapshot: Arc<Mutex<Option<SyncReplicaBundle>>>,
    published_at: Arc<Mutex<Option<i64>>>,
    peer_status: Mutex<Value>,
    is_backing_up: AtomicBool,
    backup_status_phase: Mutex<String>,
    http: reqwest::Client,
}

impl SyncService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        infra: Arc<InfraServices>,
        chat: Arc<ChatService>,
        tools: Arc<ToolsAndToolchainsService>,
        master_key: Option<[u8; 32]>,
    ) -> Self {
        let (host_id, saved_host_cfg, saved_peer) =
            with_main_db(&storage, &main_db_handle, |conn| {
                ensure_sync_aux_columns(conn);
                let hid = get_or_create_device_id(conn);
                let hcfg = get_app_setting(conn, HOST_CONFIG_SETTING_KEY)
                    .and_then(|v| serde_json::from_value::<HostTunnelConfigState>(v).ok())
                    .unwrap_or_default();
                let peer = get_app_setting(conn, PEER_STATE_SETTING_KEY);
                Ok((hid, hcfg, peer))
            })
            .unwrap_or_else(|_| {
                (
                    format!("dc-{}", uuid::Uuid::new_v4()),
                    HostTunnelConfigState::default(),
                    None,
                )
            });

        let initial_peer = normalize_peer_status(saved_peer.unwrap_or_else(default_peer_status));
        let allow_writes = saved_host_cfg.allow_writes;

        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default();

        let svc = Self {
            storage,
            main_db_handle,
            infra,
            chat,
            tools,
            master_key,
            ctx: Arc::new(OnceLock::new()),
            host_id,
            host_runtime: Mutex::new(None),
            tunnel_process: Mutex::new(None),
            tunnel_config: Mutex::new(saved_host_cfg),
            tunnel_status: Arc::new(Mutex::new(HostTunnelStatusState::default())),
            pairing: Arc::new(Mutex::new(None)),
            allow_writes: Arc::new(Mutex::new(allow_writes)),
            last_snapshot: Arc::new(Mutex::new(None)),
            published_at: Arc::new(Mutex::new(None)),
            peer_status: Mutex::new(initial_peer),
            is_backing_up: AtomicBool::new(false),
            backup_status_phase: Mutex::new("idle".into()),
            http,
        };
        svc.recover_incomplete_replica_if_needed();
        svc
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    fn effective_master_key(&self) -> Option<&[u8; 32]> {
        self.master_key
            .as_ref()
            .or_else(|| self.ctx.get().and_then(|c| c.master_key.as_ref()))
    }

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        self.ctx
            .get()
            .map(|c| c.http_client(timeout_secs))
            .unwrap_or_else(|| Ok(self.http.clone()))
    }

    fn emit(&self, name: &str, payload: Value) {
        if let Some(ctx) = self.ctx.get() {
            ctx.emit(name, payload);
        }
    }

    fn emit_device_changed(&self) {
        self.emit("sync.device.changed", json!({ "version": now_ms() }));
    }

    fn emit_backup_status(
        &self,
        next_status: &str,
        last_success: Option<i64>,
        failed: Option<bool>,
        message: Option<&str>,
    ) {
        let previous = self
            .backup_status_phase
            .lock()
            .map(|mut g| {
                let prev = g.clone();
                *g = next_status.to_string();
                prev
            })
            .unwrap_or_else(|_| "idle".into());
        let mut payload = json!({
            "status": next_status,
            "previousStatus": previous,
            "version": now_ms(),
        });
        if let Some(ts) = last_success {
            payload["lastSuccessfulBackupTime"] = json!(ts);
        }
        if let Some(f) = failed {
            payload["failed"] = json!(f);
        }
        if let Some(m) = message.filter(|s| !s.is_empty()) {
            payload["message"] = json!(m);
        }
        self.emit("sync.backup.status.changed", payload);
    }

    fn persist_peer_status(&self, status: &Value) {
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, PEER_STATE_SETTING_KEY, status, false)
        });
    }

    fn persist_host_config(&self, cfg: &HostTunnelConfigState) {
        if let Ok(val) = serde_json::to_value(cfg) {
            let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                set_app_setting(conn, HOST_CONFIG_SETTING_KEY, &val, true)
            });
        }
    }

    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    fn recovery_receipt_path(&self) -> PathBuf {
        self.storage.user_data_dir.join(RECOVERY_RECEIPT_FILENAME)
    }

    fn active_db_password(&self) -> Option<String> {
        self.storage
            .registry
            .get(&self.main_db_handle)
            .ok()
            .and_then(|m| m.password.clone())
    }

    /// Checks for an uncommitted `NativeReplicaRecovery` receipt left by an abrupt crash
    /// mid-import and ACTUALLY restores the pre-apply snapshot into the main SQLite database!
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

        let backup_path = PathBuf::from(&receipt.backup_path);
        let active_pwd = self.active_db_password();
        if backup_path.is_file() {
            let is_zip = backup_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            if is_zip {
                let restore_dir = self
                    .storage
                    .user_data_dir
                    .join(format!("recovery_staging_{}", now_ms()));
                if extract_backup_archive(&backup_path, &restore_dir).is_ok()
                    && let Some((_kind, extracted_db)) = locate_extracted_db(&restore_dir)
                {
                    let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        let _ = import_sqlite_tables_incremental(
                            &extracted_db,
                            active_pwd.as_deref(),
                            conn,
                            true,
                        );
                        restore_configs_from_extracted(
                            &restore_dir,
                            &self.storage.user_data_dir,
                            conn,
                            true,
                        );
                        Ok(())
                    });
                }
                let _ = std::fs::remove_dir_all(&restore_dir);
            } else {
                // Direct raw SQLite rollback snapshot
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = import_sqlite_tables_incremental(
                        &backup_path,
                        active_pwd.as_deref(),
                        conn,
                        true,
                    );
                    Ok(())
                });
            }
            let _ = std::fs::remove_file(&backup_path);
        }
        let _ = std::fs::remove_file(&receipt_path);
        true
    }

    /// Exports portable domain units (settings, non-secret provider metadata, sessions,
    /// messages, assistant blocks, memories, MCP server configs, and tombstones).
    /// Derived vector embeddings and API secrets are NEVER included in sync payloads!
    pub fn build_replica_bundle(&self) -> Result<SyncReplicaBundle, String> {
        build_replica_bundle_from_storage(&self.storage, &self.main_db_handle, &self.host_id)
    }

    /// Deterministic Last-Write-Wins tie-breaker: `(incoming_ts, incoming_device) > (local_ts, local_device)`.
    pub fn lww_wins(
        incoming_ts: i64,
        incoming_device: &str,
        local_ts: i64,
        local_device: &str,
    ) -> bool {
        if incoming_ts != local_ts {
            incoming_ts > local_ts
        } else {
            incoming_device > local_device
        }
    }

    /// Applies an incoming replica bundle using domain-unit LWW + tombstone propagation +
    /// `NativeReplicaRecovery` atomic receipt with real pre-apply backup snapshot.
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
            return Err(
                "Sync admission timed out waiting for active session turns to become idle".into(),
            );
        }

        // Capture real pre-apply backup archive so crash recovery can roll back atomically!
        let ts = now_ms();
        let recovery_dir = self.storage.user_data_dir.join("recovery_backups");
        let _ = std::fs::create_dir_all(&recovery_dir);
        let pre_apply_zip = recovery_dir.join(format!("pre-replica-{ts}.zip"));
        let db_encrypted = self.active_db_password().is_some();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let _ = create_electron_backup(
                &self.storage.user_data_dir,
                &pre_apply_zip,
                conn,
                &self.host_id,
                db_encrypted,
                ts,
            );
            Ok(())
        });

        let receipt_id = format!("rcpt-{}", uuid::Uuid::new_v4());
        let receipt = NativeReplicaRecoveryReceipt {
            receipt_id: receipt_id.clone(),
            source_host_id: bundle.host_id.clone(),
            mode: mode.into(),
            backup_path: pre_apply_zip.display().to_string(),
            started_at: ts,
            committed: false,
        };
        let receipt_path = self.recovery_receipt_path();
        let _ = std::fs::write(
            &receipt_path,
            serde_json::to_string(&receipt).unwrap_or_default(),
        );

        let local_device = self.host_id.clone();
        let applied = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            apply_bundle_to_conn(conn, &local_device, bundle, mode)
        })?;

        let _ = std::fs::remove_file(&receipt_path);
        let _ = std::fs::remove_file(&pre_apply_zip);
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
        let pub_ts = now_ms();
        if let Ok(mut snap) = self.last_snapshot.lock() {
            *snap = Some(bundle);
        }
        if let Ok(mut p) = self.published_at.lock() {
            *p = Some(pub_ts);
        }

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", requested_port))
            .await
            .map_err(|e| format!("sync.tunnel.error.bindFailed: {e}"))?;
        let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();

        let app_version = self
            .ctx
            .get()
            .map(|c| c.app_version.clone())
            .unwrap_or_else(|| "1.2.1".into());

        let state = Arc::new(SyncHostAppState {
            storage: Arc::clone(&self.storage),
            main_db_handle: self.main_db_handle.clone(),
            host_id: self.host_id.clone(),
            app_version,
            pairing: Arc::clone(&self.pairing),
            allow_writes: Arc::clone(&self.allow_writes),
            last_snapshot: Arc::clone(&self.last_snapshot),
            published_at: Arc::clone(&self.published_at),
            ctx: Arc::clone(&self.ctx),
        });

        let app = Router::new()
            // Electron 1.2.x `/sync/v1/*` routes
            .route("/sync/v1/handshake", get(sync_host_http_handshake))
            .route("/sync/v1/status", get(sync_host_http_status))
            .route("/sync/v1/pair", post(sync_host_http_pair))
            .route("/sync/v1/snapshot", get(sync_host_http_snapshot))
            .route("/sync/v1/prepare", post(sync_host_http_prepare))
            .route("/sync/v1/push", post(sync_host_http_push))
            // Legacy `/v1/*` routes preserved for backward compatibility
            .route("/v1/status", get(sync_host_http_status))
            .route("/v1/pair", post(sync_host_http_pair))
            .route("/v1/snapshot", get(sync_host_http_snapshot))
            .route("/v1/push", post(sync_host_http_push))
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

        // Start or configure tunnel according to `self.tunnel_config`
        let tcfg = self
            .tunnel_config
            .lock()
            .map(|mut g| {
                g.configured_port = bound_port;
                g.allow_writes = allow_writes;
                g.clone()
            })
            .unwrap_or_default();
        self.persist_host_config(&tcfg);
        self.configure_host_tunnel(&tcfg, bound_port);
        self.emit_device_changed();
        Ok(bound_port)
    }

    fn configure_host_tunnel(&self, tcfg: &HostTunnelConfigState, bound_port: u16) {
        self.stop_tunnel_process();
        match tcfg.mode.as_str() {
            "quick" | "named" => {
                let Some(bin) = self.resolve_cloudflared_binary() else {
                    if let Ok(mut ts) = self.tunnel_status.lock() {
                        *ts = HostTunnelStatusState {
                            phase: "failed".into(),
                            public_url: tcfg.public_url.clone(),
                            error: Some("sync.tunnel.error.tunnelUnavailable".into()),
                        };
                    }
                    return;
                };
                let mut cmd = Command::new(&bin);
                cmd.args(["tunnel", "--no-autoupdate", "--protocol", "auto"]);
                if tcfg.mode == "named" {
                    let tok = tcfg
                        .encrypted_token
                        .as_deref()
                        .map(|s| decrypt_secret(self.effective_master_key(), s))
                        .unwrap_or_default();
                    if tok.is_empty() {
                        if let Ok(mut ts) = self.tunnel_status.lock() {
                            *ts = HostTunnelStatusState {
                                phase: "failed".into(),
                                public_url: tcfg.public_url.clone(),
                                error: Some("sync.tunnel.error.tokenRequired".into()),
                            };
                        }
                        return;
                    }
                    cmd.arg("run").env("TUNNEL_TOKEN", tok);
                } else {
                    cmd.args(["--url", &format!("http://127.0.0.1:{bound_port}")]);
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());

                if let Ok(mut ts) = self.tunnel_status.lock() {
                    *ts = HostTunnelStatusState {
                        phase: "starting".into(),
                        public_url: tcfg.public_url.clone(),
                        error: None,
                    };
                }

                match cmd.spawn() {
                    Ok(mut child) => {
                        let status_arc = Arc::clone(&self.tunnel_status);
                        let ctx_arc = Arc::clone(&self.ctx);
                        let is_quick = tcfg.mode == "quick";
                        let configured_url = tcfg.public_url.clone();
                        if let Some(stderr) = child.stderr.take() {
                            spawn_cloudflared_log_reader(
                                stderr,
                                Arc::clone(&status_arc),
                                Arc::clone(&ctx_arc),
                                is_quick,
                                configured_url.clone(),
                            );
                        }
                        if let Some(stdout) = child.stdout.take() {
                            spawn_cloudflared_log_reader(
                                stdout,
                                status_arc,
                                ctx_arc,
                                is_quick,
                                configured_url,
                            );
                        }
                        if let Ok(mut proc_slot) = self.tunnel_process.lock() {
                            *proc_slot = Some(child);
                        }
                    }
                    Err(_) => {
                        if let Ok(mut ts) = self.tunnel_status.lock() {
                            *ts = HostTunnelStatusState {
                                phase: "failed".into(),
                                public_url: tcfg.public_url.clone(),
                                error: Some("sync.tunnel.error.tunnelFailed".into()),
                            };
                        }
                    }
                }
            }
            _ => {
                // External mode: immediately shareable so `canShareConnection()` is enabled!
                let effective_url = if tcfg.public_url.trim().is_empty() {
                    format!("http://127.0.0.1:{bound_port}")
                } else {
                    tcfg.public_url.trim().trim_end_matches('/').to_string()
                };
                if let Ok(mut ts) = self.tunnel_status.lock() {
                    *ts = HostTunnelStatusState {
                        phase: "external".into(),
                        public_url: effective_url,
                        error: None,
                    };
                }
            }
        }
    }

    fn resolve_cloudflared_binary(&self) -> Option<PathBuf> {
        self.tools.resolve_binary("cloudflared")
    }

    fn stop_tunnel_process(&self) {
        if let Ok(mut proc_slot) = self.tunnel_process.lock()
            && let Some(mut child) = proc_slot.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn stop_host(&self) {
        self.stop_tunnel_process();
        if let Ok(mut rt) = self.host_runtime.lock()
            && let Some(mut running) = rt.take()
            && let Some(tx) = running.shutdown_tx.take()
        {
            let _ = tx.send(());
        }
        if let Ok(mut p) = self.pairing.lock() {
            *p = None;
        }
        if let Ok(mut ts) = self.tunnel_status.lock() {
            *ts = HostTunnelStatusState::default();
        }
        self.emit_device_changed();
    }

    pub fn create_pairing_code(&self) -> Value {
        let mut raw = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut raw);
        let code = format!("{:02X}{:02X}-{:02X}{:02X}", raw[0], raw[1], raw[2], raw[3]);
        let expires_at = now_ms() + 5 * 60 * 1000;
        if let Ok(mut p) = self.pairing.lock() {
            *p = Some(ActivePairingCode {
                code: code.clone(),
                expires_at,
            });
        }
        self.emit_device_changed();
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
        let has_snap = self
            .last_snapshot
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        let pub_at = self.published_at.lock().ok().and_then(|g| *g);
        let tcfg = self
            .tunnel_config
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let tstat = self
            .tunnel_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let dev_count: i64 = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(conn
                .query_row(
                    "SELECT count(*) FROM sync_host_devices WHERE revoked = 0",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0))
        })
        .unwrap_or(0);
        let configured_port = port.unwrap_or(tcfg.configured_port);
        json!({
            "enabled": running,
            "allowWrites": allow_writes,
            "running": running,
            "port": port,
            "hostId": self.host_id,
            "deviceCount": dev_count,
            "hasSnapshot": has_snap,
            "configuredPort": configured_port,
            "publishedAt": pub_at,
            "preparing": false,
            "tunnelConfig": {
                "mode": tcfg.mode,
                "publicUrl": tcfg.public_url,
            },
            "hasTunnelToken": tcfg.encrypted_token.as_deref().is_some_and(|s| !s.is_empty()),
            "tunnel": {
                "phase": tstat.phase,
                "publicUrl": tstat.public_url,
                "error": tstat.error,
            },
        })
    }

    fn backup_dir(&self) -> PathBuf {
        let configured = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "syncFolderPath").and_then(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            }))
        })
        .ok()
        .flatten();
        configured.unwrap_or_else(|| self.storage.user_data_dir.join("sync"))
    }

    fn list_local_backup_entries(&self) -> Vec<(String, PathBuf, i64, u64)> {
        let primary = self.backup_dir();
        let legacy_dir = self.storage.user_data_dir.join("backups");
        let mut dirs = vec![primary.clone()];
        if legacy_dir != primary && legacy_dir.is_dir() {
            dirs.push(legacy_dir);
        }
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for dir in dirs {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) != Some("zip") {
                        continue;
                    }
                    let fname = e.file_name().to_string_lossy().to_string();
                    if !seen.insert(fname.clone()) {
                        continue;
                    }
                    let meta = std::fs::metadata(&p).ok();
                    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let created_at = parse_backup_timestamp(&fname).unwrap_or_else(|| {
                        meta.and_then(|m| m.modified().ok())
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_millis() as i64)
                            .unwrap_or(0)
                    });
                    out.push((fname, p, created_at, size));
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.2));
        out
    }

    fn resolve_backup_file_path(&self, raw_file: &str) -> Result<PathBuf, String> {
        let trimmed = raw_file.trim();
        if trimmed.is_empty() {
            return Err("sync.error.noValidBackup".into());
        }
        let as_path = PathBuf::from(trimmed);
        if as_path.is_absolute() && as_path.is_file() {
            return Ok(as_path);
        }
        // Reject path traversal when given a relative backup filename
        if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
            return Err("sync.error.noValidBackup".into());
        }
        let primary_candidate = self.backup_dir().join(trimmed);
        if primary_candidate.is_file() {
            return Ok(primary_candidate);
        }
        let legacy_candidate = self.storage.user_data_dir.join("backups").join(trimmed);
        if legacy_candidate.is_file() {
            return Ok(legacy_candidate);
        }
        Err("sync.error.noValidBackup".into())
    }

    fn create_local_backup(&self) -> Result<(String, PathBuf, i64, u64), String> {
        if self.is_backing_up.swap(true, Ordering::SeqCst) {
            return Err("sync.error.backupInProgress".into());
        }
        self.emit("sync.backup.started", json!({ "version": now_ms() }));
        self.emit_backup_status("preparing", None, None, None);

        let dir = self.backup_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.is_backing_up.store(false, Ordering::SeqCst);
            self.emit(
                "sync.backup.error",
                json!({ "error": e.to_string(), "version": now_ms() }),
            );
            self.emit_backup_status("idle", None, Some(true), Some(&e.to_string()));
            return Err(e.to_string());
        }

        let ts = now_ms();
        let file_name = backup_filename(ts);
        let out_path = dir.join(&file_name);
        let db_encrypted = self.active_db_password().is_some();

        self.emit_backup_status("collecting", None, None, None);
        self.emit_backup_status("compressing", None, None, None);

        let res = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let size = create_electron_backup(
                &self.storage.user_data_dir,
                &out_path,
                conn,
                &self.host_id,
                db_encrypted,
                ts,
            )?;
            let _ = set_app_setting(conn, "sync.lastBackupTime", &json!(ts), false);
            Ok(size)
        });

        self.is_backing_up.store(false, Ordering::SeqCst);
        match res {
            Ok(size) => {
                self.emit_backup_status("finalizing", None, None, None);
                self.emit(
                    "sync.backup.completed",
                    json!({ "timestamp": ts, "version": now_ms() }),
                );
                self.emit_backup_status("idle", Some(ts), None, None);
                Ok((file_name, out_path, ts, size))
            }
            Err(e) => {
                self.emit(
                    "sync.backup.error",
                    json!({ "error": e, "version": now_ms() }),
                );
                self.emit_backup_status("idle", None, Some(true), Some(&e));
                Err(e)
            }
        }
    }

    fn import_backup_archive_file(
        &self,
        zip_path: &Path,
        mode: &str,
        legacy_password: Option<&str>,
    ) -> Value {
        let overwrite = mode == "overwrite";
        let mode_label = if overwrite { "overwrite" } else { "increment" };
        self.emit("sync.import.started", json!({ "version": now_ms() }));

        let staging = self
            .storage
            .user_data_dir
            .join(format!("import_staging_{}", now_ms()));
        let rollback_dir = self
            .storage
            .user_data_dir
            .join(format!("import_rollback_{}", now_ms()));

        let outcome: Result<(usize, &'static str, usize), String> = (|| {
            extract_backup_archive(zip_path, &staging)?;
            let manifest = read_backup_manifest(zip_path);
            let (db_type, extracted_db) = locate_extracted_db(&staging)
                .ok_or_else(|| "sync.error.noValidBackup".to_string())?;

            let active_pwd = self.active_db_password();
            let manifest_encrypted = manifest
                .as_ref()
                .and_then(|m| m.get("databaseEncrypted"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let file_is_plaintext = is_plaintext_sqlite_file(&extracted_db);
            let effective_pwd = if file_is_plaintext {
                None
            } else {
                let candidate = legacy_password
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .or(active_pwd);
                if candidate.is_none() && (manifest_encrypted || !file_is_plaintext) {
                    return Err("sync.error.encryptedBackupPasswordMissing".into());
                }
                candidate
            };

            let db_path = main_db_path(&self.storage.user_data_dir);
            let (total_rows, imported_sessions) =
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    // Snapshot live DB for atomic rollback before mutating
                    let rollback_snap = snapshot_db_before_restore(&db_path, &rollback_dir, conn)?;
                    let receipt = NativeReplicaRecoveryReceipt {
                        receipt_id: format!("imp-{}", uuid::Uuid::new_v4()),
                        source_host_id: "local-import".into(),
                        mode: mode_label.into(),
                        backup_path: rollback_snap.display().to_string(),
                        started_at: now_ms(),
                        committed: false,
                    };
                    let _ = std::fs::write(
                        self.recovery_receipt_path(),
                        serde_json::to_string(&receipt).unwrap_or_default(),
                    );

                    let imported = import_sqlite_tables_incremental(
                        &extracted_db,
                        effective_pwd.as_deref(),
                        conn,
                        overwrite,
                    )?;
                    let cfg_count = restore_configs_from_extracted(
                        &staging,
                        &self.storage.user_data_dir,
                        conn,
                        overwrite,
                    );
                    let _ = std::fs::remove_file(self.recovery_receipt_path());
                    Ok((imported.0 + cfg_count, imported.1))
                })?;

            Ok((total_rows, db_type, imported_sessions))
        })();

        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&rollback_dir);

        match outcome {
            Ok((count, source_db_type, imported_sessions)) => {
                self.emit(
                    "sync.import.completed",
                    json!({ "version": now_ms(), "mode": mode_label }),
                );
                json!({
                    "success": true,
                    "message": "sync.success.importComplete",
                    "count": count,
                    "sourceDbType": source_db_type,
                    "importedSessions": imported_sessions,
                })
            }
            Err(err) => {
                self.emit(
                    "sync.import.error",
                    json!({ "error": err, "version": now_ms() }),
                );
                json!({
                    "success": false,
                    "message": err,
                })
            }
        }
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            // === sync.* (10 routes) ===
            "sync.getBackupStatus" => {
                let backing_up = self.is_backing_up.load(Ordering::SeqCst);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let last = get_app_setting(conn, "sync.lastBackupTime")
                        .as_ref()
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    Ok(json!({
                        "status": {
                            "isBackingUp": backing_up,
                            "lastBackupTime": last,
                        }
                    }))
                }))
            }
            "sync.listBackups" => {
                let backups: Vec<Value> = self
                    .list_local_backup_entries()
                    .into_iter()
                    .map(|(file_name, _path, created_at, size)| {
                        json!({
                            "fileName": file_name,
                            "createdAt": created_at,
                            "size": size,
                        })
                    })
                    .collect();
                Some(Ok(json!({ "backups": backups })))
            }
            "sync.startBackup" => Some(match self.create_local_backup() {
                Ok((file_name, _path, created_at, size)) => Ok(json!({
                    "backup": {
                        "fileName": file_name,
                        "createdAt": created_at,
                        "size": size,
                    }
                })),
                Err(e) if e == "sync.error.backupInProgress" => {
                    Ok(json!({ "backup": Value::Null }))
                }
                Err(e) => Err(e),
            }),
            "sync.import" => {
                let file = input
                    .get("backupFile")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mode = input
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("increment");
                let legacy_pwd = input.get("legacyPassword").and_then(Value::as_str);
                Some(match self.resolve_backup_file_path(file) {
                    Ok(zip_path) => Ok(json!({
                        "result": self.import_backup_archive_file(&zip_path, mode, legacy_pwd)
                    })),
                    Err(e) => Ok(json!({ "result": { "success": false, "message": e } })),
                })
            }
            "sync.openFolder" => Some({
                let dir = self.backup_dir();
                let _ = std::fs::create_dir_all(&dir);
                let dir_str = dir.display().to_string();
                if let Some(ctx) = self.ctx.get() {
                    let _ = ctx.host.open_path(&dir_str);
                } else {
                    let _ = open_os_target(&dir_str);
                }
                Ok(json!({ "opened": true }))
            }),
            "sync.getCloudConfig" => Some(self.get_cloud_config_view()),
            "sync.setCloudConfig" | "sync.updateCloudConfig" => {
                let cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
                Some(self.save_cloud_config(&cfg))
            }
            "sync.testCloud" => Some(self.test_cloud_connection().await),
            "sync.uploadToCloud" => Some(self.upload_latest_to_cloud().await),
            "sync.pullFromCloud" => {
                let mode = input
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("increment");
                Some(self.pull_latest_from_cloud(mode).await)
            }

            // === syncHost.* (9 routes) ===
            "syncHost.getStatus" => {
                let pairing = self.pairing.lock().ok().and_then(|g| {
                    g.as_ref().filter(|p| p.expires_at > now_ms()).map(|p| {
                        json!({ "code": p.code, "hostId": self.host_id, "expiresAt": p.expires_at })
                    })
                });
                Some(Ok(json!({
                    "status": self.host_status_view(),
                    "pairing": pairing,
                })))
            }
            "syncHost.setEnabled" => {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let port = input.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
                let bidi = input
                    .get("bidirectional")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                if enabled {
                    if let Some(tunnel_in) = input.get("tunnel") {
                        let mode = tunnel_in
                            .get("mode")
                            .and_then(Value::as_str)
                            .unwrap_or("external")
                            .to_string();
                        let public_url = tunnel_in
                            .get("publicUrl")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let raw_token = tunnel_in
                            .get("token")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if let Ok(mut cfg) = self.tunnel_config.lock() {
                            cfg.mode = mode.clone();
                            cfg.public_url = public_url;
                            if let Some(tok) = raw_token {
                                cfg.encrypted_token =
                                    Some(encrypt_secret(self.effective_master_key(), tok));
                            } else if mode != "named" {
                                cfg.encrypted_token = None;
                            }
                        }
                    }
                    Some(
                        self.start_host(port, bidi)
                            .await
                            .map(|_| json!({ "status": self.host_status_view() })),
                    )
                } else {
                    self.stop_host();
                    Some(Ok(json!({ "status": self.host_status_view() })))
                }
            }
            "syncHost.createPairingCode" => {
                let running = self.host_runtime.lock().ok().is_some_and(|g| g.is_some());
                if running {
                    Some(Ok(json!({ "pairing": self.create_pairing_code() })))
                } else {
                    Some(Ok(json!({ "pairing": Value::Null })))
                }
            }
            "syncHost.listDevices" => {
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let allow_writes = self.allow_writes.lock().map(|g| *g).unwrap_or(false);
                    let mut stmt = conn
                    .prepare(
                        "SELECT device_id, name, created_at, expires_at, last_seen_at, revoked, writable, requested_write
                         FROM sync_host_devices ORDER BY created_at DESC",
                    )
                    .map_err(|e| e.to_string())?;
                    let devices: Vec<Value> = stmt
                        .query_map([], |r| {
                            let writable = allow_writes && r.get::<_, i64>(6)? != 0;
                            Ok(json!({
                                "deviceId": r.get::<_, String>(0)?,
                                "name": r.get::<_, String>(1)?,
                                "createdAt": r.get::<_, i64>(2)?.max(0),
                                "expiresAt": r.get::<_, Option<i64>>(3)?.map(|v| v.max(0)),
                                "lastSeenAt": r.get::<_, Option<i64>>(4)?.map(|v| v.max(0)),
                                "revoked": r.get::<_, i64>(5)? != 0,
                                "writable": writable,
                                "requestedWrite": r.get::<_, i64>(7)? != 0,
                            }))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "devices": devices }))
                }))
            }
            "syncHost.revokeDevice" => {
                let did = input.get("deviceId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute(
                            "UPDATE sync_host_devices SET revoked = 1 WHERE device_id = ?1",
                            params![did],
                        )
                        .map_err(|e| e.to_string())?;
                    if changes > 0 {
                        self.emit_device_changed();
                    }
                    Ok(json!({ "revoked": changes > 0 }))
                }))
            }
            "syncHost.renameDevice" => {
                let did = input.get("deviceId").and_then(Value::as_str).unwrap_or("");
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute(
                            "UPDATE sync_host_devices SET name = ?1 WHERE device_id = ?2",
                            params![name, did],
                        )
                        .map_err(|e| e.to_string())?;
                    if changes > 0 {
                        self.emit_device_changed();
                    }
                    Ok(json!({ "renamed": changes > 0 }))
                }))
            }
            "syncHost.setDeviceWritable" => {
                let did = input.get("deviceId").and_then(Value::as_str).unwrap_or("");
                let w = input
                    .get("writable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute(
                            "UPDATE sync_host_devices SET writable = ?1 WHERE device_id = ?2",
                            params![if w { 1 } else { 0 }, did],
                        )
                        .map_err(|e| e.to_string())?;
                    if changes > 0 {
                        self.emit_device_changed();
                    }
                    Ok(json!({ "changed": changes > 0 }))
                }))
            }
            "syncHost.getAudit" => {
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT device_id, action, status, detail, created_at
                         FROM sync_host_audit ORDER BY created_at DESC LIMIT 500",
                        )
                        .map_err(|e| e.to_string())?;
                    let entries: Vec<Value> = stmt
                        .query_map([], |r| {
                            let device_id: Option<String> = r.get(0)?;
                            let action: String = r.get(1)?;
                            let raw_status: String = r.get(2)?;
                            let detail: Option<String> = r.get(3)?;
                            let created_at: i64 = r.get(4)?;
                            Ok(format_audit_entry(
                                device_id,
                                &action,
                                &raw_status,
                                detail.as_deref(),
                                created_at,
                            ))
                        })
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    Ok(json!({ "entries": entries }))
                }))
            }
            "syncHost.publish" => Some((|| {
                let bundle = self.build_replica_bundle()?;
                let ts = now_ms();
                if let Ok(mut snap) = self.last_snapshot.lock() {
                    *snap = Some(bundle);
                }
                if let Ok(mut p) = self.published_at.lock() {
                    *p = Some(ts);
                }
                self.emit_device_changed();
                Ok(json!({ "status": self.host_status_view() }))
            })()),

            // === syncPeer.* (7 contract routes + push/unpair/recover helpers) ===
            "syncPeer.getStatus" => Some(Ok(self.current_peer_status())),
            "syncPeer.pair" => Some(self.peer_pair(input).await),
            "syncPeer.pull" => {
                let mode = input
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("increment");
                Some(self.peer_pull(mode).await)
            }
            "syncPeer.push" => Some(self.peer_push().await),
            "syncPeer.syncNow" => Some(self.peer_sync_now().await),
            "syncPeer.cancel" => {
                let status = {
                    let mut g = self.peer_status.lock().unwrap_or_else(|e| e.into_inner());
                    g["phase"] = json!("cancelled");
                    g.clone()
                };
                self.persist_peer_status(&status);
                self.emit_device_changed();
                Some(Ok(status))
            }
            "syncPeer.forget" | "syncPeer.unpair" => {
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "sync.peerToken", &json!(""), true)?;
                    set_app_setting(conn, "sync.peerHostUrl", &json!(""), false)
                });
                let fresh = default_peer_status();
                if let Ok(mut g) = self.peer_status.lock() {
                    *g = fresh.clone();
                }
                self.persist_peer_status(&fresh);
                self.emit_device_changed();
                Some(Ok(fresh))
            }
            "syncPeer.setAutomatic" => {
                let enabled = input
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let status = {
                    let mut g = self.peer_status.lock().unwrap_or_else(|e| e.into_inner());
                    let last_ok = g
                        .pointer("/automatic/lastSuccessAt")
                        .or_else(|| g.get("lastSuccessAt"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    g["automatic"] = json!({
                        "enabled": enabled,
                        "phase": if enabled { "idle" } else { "off" },
                        "lastSuccessAt": last_ok,
                        "error": Value::Null,
                    });
                    g.clone()
                };
                self.persist_peer_status(&status);
                self.emit_device_changed();
                Some(Ok(status))
            }
            "syncPeer.recover" => {
                let _recovered = self.recover_incomplete_replica_if_needed();
                self.emit_device_changed();
                Some(Ok(self.current_peer_status()))
            }
            _ => None,
        }
    }

    fn current_peer_status(&self) -> Value {
        let raw = self
            .peer_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| default_peer_status());
        normalize_peer_status(raw)
    }

    async fn peer_pair(&self, input: &Value) -> Result<Value, String> {
        let host_url = input
            .get("hostUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .trim_end_matches('/');
        let host_id = input.get("hostId").and_then(Value::as_str).unwrap_or("");
        let code = input.get("code").and_then(Value::as_str).unwrap_or("");
        let device_name = input
            .get("deviceName")
            .and_then(Value::as_str)
            .unwrap_or("DeepChat Peer");
        let bidi = input
            .get("bidirectional")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let payload = json!({
            "code": code,
            "deviceId": self.host_id,
            "deviceName": device_name,
            "bidirectional": bidi,
        });
        let client = self.http_client(30)?;
        let mut resp = client
            .post(format!("{host_url}/sync/v1/pair"))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("peer pair request failed: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            resp = client
                .post(format!("{host_url}/v1/pair"))
                .json(&payload)
                .send()
                .await
                .map_err(|e| format!("peer pair request failed: {e}"))?;
        }
        if !resp.status().is_success() {
            return Err(format!(
                "Peer pairing rejected: HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let token = body.get("token").and_then(Value::as_str).unwrap_or("");
        let resolved_host_id = body
            .get("hostId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(host_id);
        let enc_tok = encrypt_secret(self.effective_master_key(), token);
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "sync.peerToken", &json!(enc_tok), true)?;
            set_app_setting(conn, "sync.peerHostUrl", &json!(host_url), false)
        });
        let status = json!({
            "automatic": {
                "enabled": false,
                "phase": "off",
                "lastSuccessAt": Value::Null,
                "error": Value::Null,
            },
            "paired": true,
            "requestedWrite": bidi,
            "hostUrl": host_url,
            "hostId": resolved_host_id,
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
        self.persist_peer_status(&status);
        self.emit_device_changed();
        Ok(status)
    }

    fn load_peer_credentials(&self) -> Result<(String, String), String> {
        let (host_url, token) = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let url = get_app_setting(conn, "sync.peerHostUrl")
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            let enc = get_app_setting(conn, "sync.peerToken")
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            Ok((url, decrypt_secret(self.effective_master_key(), &enc)))
        })?;
        if host_url.is_empty() || token.is_empty() {
            return Err("SyncPeer is not paired".into());
        }
        Ok((host_url, token))
    }

    async fn peer_pull(&self, mode: &str) -> Result<Value, String> {
        let (host_url, token) = self.load_peer_credentials()?;
        let client = self.http_client(60)?;
        let mut resp = client
            .get(format!("{host_url}/sync/v1/snapshot"))
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("peer snapshot fetch failed: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            resp = client
                .get(format!("{host_url}/v1/snapshot"))
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| format!("peer snapshot fetch failed: {e}"))?;
        }
        if !resp.status().is_success() {
            return Err(format!(
                "Snapshot fetch rejected: HTTP {}",
                resp.status().as_u16()
            ));
        }
        let bundle: SyncReplicaBundle = resp.json().await.map_err(|e| e.to_string())?;
        let applied = self.apply_replica_bundle(&bundle, mode).await?;
        let now = now_ms();
        let status = {
            let mut g = self
                .peer_status
                .lock()
                .map_err(|_| "peer status lock poisoned")?;
            g["phase"] = json!("completed");
            g["received"] = json!(applied);
            g["total"] = json!(bundle.units.len());
            g["lastSuccessAt"] = json!(now);
            g["error"] = Value::Null;
            if let Some(auto) = g.get_mut("automatic").and_then(Value::as_object_mut) {
                auto.insert("lastSuccessAt".into(), json!(now));
                auto.insert("error".into(), Value::Null);
            }
            g.clone()
        };
        let normalized = normalize_peer_status(status);
        self.persist_peer_status(&normalized);
        self.emit_device_changed();
        Ok(normalized)
    }

    async fn peer_push(&self) -> Result<Value, String> {
        let (host_url, token) = self.load_peer_credentials()?;
        let bundle = self.build_replica_bundle()?;
        let client = self.http_client(60)?;
        let mut resp = client
            .post(format!("{host_url}/sync/v1/push"))
            .bearer_auth(&token)
            .json(&bundle)
            .send()
            .await
            .map_err(|e| format!("peer push failed: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            resp = client
                .post(format!("{host_url}/v1/push"))
                .bearer_auth(&token)
                .json(&bundle)
                .send()
                .await
                .map_err(|e| format!("peer push failed: {e}"))?;
        }
        if !resp.status().is_success() {
            return Err(format!(
                "Peer push rejected: HTTP {}",
                resp.status().as_u16()
            ));
        }
        let now = now_ms();
        let status = {
            let mut g = self
                .peer_status
                .lock()
                .map_err(|_| "peer status lock poisoned")?;
            g["phase"] = json!("completed");
            g["lastSuccessAt"] = json!(now);
            g["error"] = Value::Null;
            if let Some(auto) = g.get_mut("automatic").and_then(Value::as_object_mut) {
                auto.insert("lastSuccessAt".into(), json!(now));
                auto.insert("error".into(), Value::Null);
            }
            g.clone()
        };
        let normalized = normalize_peer_status(status);
        self.persist_peer_status(&normalized);
        self.emit_device_changed();
        Ok(normalized)
    }

    async fn peer_sync_now(&self) -> Result<Value, String> {
        let pulled = self.peer_pull("increment").await?;
        let wants_write = pulled
            .get("requestedWrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if wants_write {
            // Best-effort bidirectional push after pull; ignore 403 if host is read-only
            if let Ok(pushed) = self.peer_push().await {
                return Ok(pushed);
            }
        }
        Ok(pulled)
    }

    // === Cloud Sync ===
    fn get_cloud_config_view(&self) -> Result<Value, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let raw = get_app_setting(conn, CLOUD_CONFIG_SETTING_KEY).unwrap_or_else(|| json!({}));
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
                    "safeStorageAvailable": self.effective_master_key().is_some(),
                }
            }))
        })
    }

    fn save_cloud_config(&self, patch: &Value) -> Result<Value, String> {
        let mk = self.effective_master_key().copied();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut cur =
                get_app_setting(conn, CLOUD_CONFIG_SETTING_KEY).unwrap_or_else(|| json!({}));
            if let (Some(cm), Some(pm)) = (cur.as_object_mut(), patch.as_object()) {
                for (k, v) in pm {
                    if k == "secretAccessKey" {
                        if let Some(s) = v.as_str() {
                            cm.insert(
                                "encryptedSecret".into(),
                                json!(encrypt_secret(mk.as_ref(), s)),
                            );
                        }
                    } else if k == "webdavPassword" {
                        if let Some(s) = v.as_str() {
                            cm.insert(
                                "encryptedWebdavPassword".into(),
                                json!(encrypt_secret(mk.as_ref(), s)),
                            );
                        }
                    } else {
                        cm.insert(k.clone(), v.clone());
                    }
                }
            }
            set_app_setting(conn, CLOUD_CONFIG_SETTING_KEY, &cur, true)?;
            Ok(())
        })?;
        self.get_cloud_config_view()
    }

    fn resolve_cloud_config(&self) -> Result<(CloudSyncConfig, bool), String> {
        let raw = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, CLOUD_CONFIG_SETTING_KEY).unwrap_or_else(|| json!({})))
        })?;
        let provider = raw.get("provider").and_then(Value::as_str).unwrap_or("s3");
        if provider == "webdav" {
            let url = raw
                .get("webdavUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if url.is_empty() {
                return Err("sync.error.cloudNotConfigured".into());
            }
            let cfg = CloudSyncConfig::Webdav {
                url,
                username: raw
                    .get("webdavUsername")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                password: raw
                    .get("encryptedWebdavPassword")
                    .and_then(Value::as_str)
                    .map(|s| decrypt_secret(self.effective_master_key(), s))
                    .unwrap_or_default(),
                folder: raw
                    .get("webdavFolder")
                    .and_then(Value::as_str)
                    .unwrap_or("/deepchat")
                    .into(),
            };
            Ok((cfg, true))
        } else {
            let endpoint = raw
                .get("endpoint")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let bucket = raw
                .get("bucket")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let access_key_id = raw
                .get("accessKeyId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let secret_access_key = raw
                .get("encryptedSecret")
                .and_then(Value::as_str)
                .map(|s| decrypt_secret(self.effective_master_key(), s))
                .unwrap_or_default();
            if endpoint.is_empty()
                || bucket.is_empty()
                || access_key_id.is_empty()
                || secret_access_key.is_empty()
            {
                return Err("sync.error.cloudNotConfigured".into());
            }
            let cfg = CloudSyncConfig::S3 {
                endpoint,
                bucket,
                region: raw
                    .get("region")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .into(),
                access_key_id,
                secret_access_key,
                prefix: raw
                    .get("prefix")
                    .and_then(Value::as_str)
                    .unwrap_or("deepchat")
                    .into(),
            };
            Ok((cfg, false))
        }
    }

    async fn test_cloud_connection(&self) -> Result<Value, String> {
        let _ = &self.infra;
        let (cfg, is_webdav) = match self.resolve_cloud_config() {
            Ok(v) => v,
            Err(msg) => return Ok(json!({ "result": { "success": false, "message": msg } })),
        };
        match cloud_test_connection(&cfg).await {
            Ok(()) => Ok(json!({
                "result": {
                    "success": true,
                    "message": "sync.success.cloudConnected",
                }
            })),
            Err(e) => Ok(json!({
                "result": {
                    "success": false,
                    "message": normalize_cloud_error(&e, is_webdav),
                }
            })),
        }
    }

    async fn upload_latest_to_cloud(&self) -> Result<Value, String> {
        let (cfg, is_webdav) = match self.resolve_cloud_config() {
            Ok(v) => v,
            Err(msg) => return Ok(json!({ "result": { "success": false, "message": msg } })),
        };
        // Use latest valid local backup, or create a fresh one if none exists yet
        let local_backups = self.list_local_backup_entries();
        let (file_name, local_path) = if let Some((fname, path, _, _)) = local_backups
            .into_iter()
            .find(|(fname, _, _, _)| fname.starts_with("backup-") && fname.ends_with(".zip"))
        {
            (fname, path)
        } else {
            match self.create_local_backup() {
                Ok((fname, path, _, _)) => (fname, path),
                Err(e) => {
                    return Ok(json!({ "result": { "success": false, "message": e } }));
                }
            }
        };

        let local_str = local_path.to_string_lossy().to_string();
        match cloud_upload_backup(&cfg, &local_str, &file_name).await {
            Ok(()) => Ok(json!({
                "result": {
                    "success": true,
                    "message": "sync.success.cloudUploaded",
                    "fileName": file_name,
                }
            })),
            Err(e) => Ok(json!({
                "result": {
                    "success": false,
                    "message": normalize_cloud_error(&e, is_webdav),
                }
            })),
        }
    }

    async fn pull_latest_from_cloud(&self, mode: &str) -> Result<Value, String> {
        let (cfg, is_webdav) = match self.resolve_cloud_config() {
            Ok(v) => v,
            Err(msg) => return Ok(json!({ "result": { "success": false, "message": msg } })),
        };
        let target_dir = self.backup_dir();
        let _ = std::fs::create_dir_all(&target_dir);
        let target_str = target_dir.to_string_lossy().to_string();
        match cloud_download_latest(&cfg, &target_str).await {
            Ok(None) => Ok(json!({
                "result": {
                    "success": false,
                    "message": if is_webdav { "sync.error.webdavNoBackup" } else { "sync.error.cloudNoBackup" },
                }
            })),
            Ok(Some(file_name)) => {
                let zip_path = target_dir.join(&file_name);
                let mut import_res = self.import_backup_archive_file(&zip_path, mode, None);
                if let Some(obj) = import_res.as_object_mut() {
                    obj.insert("fileName".into(), json!(file_name));
                    if obj.get("success").and_then(Value::as_bool) == Some(true) {
                        obj.insert("message".into(), json!("sync.success.cloudPulled"));
                    }
                }
                Ok(json!({ "result": import_res }))
            }
            Err(e) => Ok(json!({
                "result": {
                    "success": false,
                    "message": normalize_cloud_error(&e, is_webdav),
                }
            })),
        }
    }
}

fn ensure_sync_aux_columns(conn: &Connection) {
    let cols = table_columns(conn, "sync_host_devices");
    if !cols.is_empty() {
        if !cols.contains("expires_at") {
            let _ =
                conn.execute_batch("ALTER TABLE sync_host_devices ADD COLUMN expires_at INTEGER;");
        }
        if !cols.contains("requested_write") {
            let _ = conn.execute_batch(
                "ALTER TABLE sync_host_devices ADD COLUMN requested_write INTEGER NOT NULL DEFAULT 0;",
            );
        }
    }
}

fn default_peer_status() -> Value {
    json!({
        "automatic": {
            "enabled": false,
            "phase": "off",
            "lastSuccessAt": Value::Null,
            "error": Value::Null,
        },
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
    })
}

fn normalize_peer_status(mut val: Value) -> Value {
    if !val.is_object() {
        return default_peer_status();
    }
    let obj = val.as_object_mut().unwrap();
    let paired = obj.get("paired").and_then(Value::as_bool).unwrap_or(false);
    let requested_write = obj
        .get("requestedWrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let host_url = obj
        .get("hostUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let host_id = obj
        .get("hostId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let device_name = obj
        .get("deviceName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let raw_phase = obj.get("phase").and_then(Value::as_str).unwrap_or("idle");
    let phase = match raw_phase {
        "idle" | "pairing" | "preparing" | "downloading" | "verifying" | "importing"
        | "completed" | "cancelled" | "failed" => raw_phase,
        _ => "idle",
    };
    let received = obj.get("received").and_then(Value::as_u64).unwrap_or(0);
    let total = obj.get("total").and_then(Value::as_u64).unwrap_or(0);
    let last_success_at = obj
        .get("lastSuccessAt")
        .and_then(Value::as_i64)
        .map(|n| json!(n.max(0)))
        .unwrap_or(Value::Null);
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .map(|s| json!(s))
        .unwrap_or(Value::Null);

    let auto_obj = obj.get("automatic");
    let auto_enabled = auto_obj
        .and_then(|a| a.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let raw_auto_phase = auto_obj
        .and_then(|a| a.get("phase"))
        .and_then(Value::as_str)
        .unwrap_or(if auto_enabled { "idle" } else { "off" });
    let auto_phase = match raw_auto_phase {
        "off" | "idle" | "waiting" | "syncing" | "busy" | "offline" | "failed" => raw_auto_phase,
        _ => {
            if auto_enabled {
                "idle"
            } else {
                "off"
            }
        }
    };
    let auto_last_ok = auto_obj
        .and_then(|a| a.get("lastSuccessAt"))
        .and_then(Value::as_i64)
        .map(|n| json!(n.max(0)))
        .unwrap_or_else(|| last_success_at.clone());
    let auto_error = auto_obj
        .and_then(|a| a.get("error"))
        .and_then(Value::as_str)
        .map(|s| json!(s))
        .unwrap_or(Value::Null);

    json!({
        "automatic": {
            "enabled": auto_enabled,
            "phase": auto_phase,
            "lastSuccessAt": auto_last_ok,
            "error": auto_error,
        },
        "paired": paired,
        "requestedWrite": requested_write,
        "hostUrl": host_url,
        "hostId": host_id,
        "deviceName": device_name,
        "phase": phase,
        "received": received,
        "total": total,
        "lastSuccessAt": last_success_at,
        "error": error,
    })
}

fn normalize_cloud_error(raw: &str, is_webdav: bool) -> String {
    if raw.starts_with("sync.error.") {
        return raw.to_string();
    }
    let lower = raw.to_ascii_lowercase();
    for sig in [
        "unauthorized",
        "accessdenied",
        "forbidden",
        "invalidaccesskeyid",
        "signaturedoesnotmatch",
        "status: 401",
        "status code: 401",
        "status: 403",
        "status code: 403",
    ] {
        if lower.contains(sig) {
            return if is_webdav {
                "sync.error.webdavUnauthorized".into()
            } else {
                "sync.error.cloudUnauthorized".into()
            };
        }
    }
    if is_webdav && raw.starts_with("NotFound") {
        return "sync.error.webdavNotFound".into();
    }
    if raw.trim().is_empty() {
        "sync.error.cloudOperationFailed".into()
    } else {
        raw.to_string()
    }
}

fn spawn_cloudflared_log_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    tunnel_status: Arc<Mutex<HostTunnelStatusState>>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
    is_quick: bool,
    configured_url: String,
) {
    let url_re = Regex::new(r"https://[a-z0-9-]+\.trycloudflare\.com\b").ok();
    std::thread::spawn(move || {
        let mut buf = BufReader::new(reader);
        let mut line = String::new();
        while buf.read_line(&mut line).unwrap_or(0) > 0 {
            let trimmed = line.trim();
            let mut changed = false;
            if let Ok(mut st) = tunnel_status.lock() {
                if is_quick {
                    if let Some(re) = &url_re
                        && let Some(m) = re.find(trimmed)
                    {
                        let found = m.as_str().to_string();
                        if st.public_url != found {
                            st.public_url = found;
                            changed = true;
                        }
                    }
                } else if st.public_url.is_empty() && !configured_url.is_empty() {
                    st.public_url = configured_url.clone();
                }
                if trimmed.contains("Registered tunnel connection") && !st.public_url.is_empty() {
                    if st.phase != "connected" {
                        st.phase = "connected".into();
                        st.error = None;
                        changed = true;
                    }
                } else if trimmed.contains("TLS handshake with edge error")
                    || trimmed.contains("HTTP/2 connection is blocked")
                    || trimmed.contains("precheck complete hard_fail=true")
                {
                    st.error = Some("sync.tunnel.error.networkBlocked".into());
                    changed = true;
                }
            }
            if changed && let Some(c) = ctx.get() {
                c.emit("sync.device.changed", json!({ "version": now_ms() }));
            }
            line.clear();
        }
    });
}

fn build_replica_bundle_from_storage(
    storage: &Arc<StorageRuntime>,
    main_db_handle: &str,
    host_id: &str,
) -> Result<SyncReplicaBundle, String> {
    let device_id = host_id.to_string();
    let units = with_main_db(storage, main_db_handle, |conn| {
        let mut units = Vec::new();

        // 1. Portable non-sensitive app_settings
        let mut s_stmt = conn
            .prepare("SELECT key, value_json, updated_at FROM app_settings WHERE sensitive = 0")
            .map_err(|e| e.to_string())?;
        for row in s_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .flatten()
        {
            if is_machine_local_setting(&row.0) {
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

        // 2. Portable provider metadata (NEVER includes `api_key`!)
        if let Ok(mut p_stmt) = conn.prepare(
            "SELECT id, name, api_type, base_url, enabled, custom, capability_provider_id, sort_order, provider_json, created_at, updated_at FROM providers",
        )
            && let Ok(rows) = p_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, i64>(10)?,
                ))
            }) {
                for r in rows.flatten() {
                    let mut pj: Value = serde_json::from_str(&r.8).unwrap_or_else(|_| json!({}));
                    if let Some(obj) = pj.as_object_mut() {
                        obj.remove("apiKey");
                        obj.remove("oauthToken");
                    }
                    units.push(SyncReplicaUnit {
                        entity_type: "provider".into(),
                        entity_id: r.0.clone(),
                        updated_at: r.10,
                        device_id: device_id.clone(),
                        deleted: false,
                        payload: json!({
                            "id": r.0,
                            "name": r.1,
                            "apiType": r.2,
                            "baseUrl": r.3,
                            "enabled": r.4,
                            "custom": r.5,
                            "capabilityProviderId": r.6,
                            "sortOrder": r.7,
                            "providerJson": pj.to_string(),
                            "createdAt": r.9,
                            "updatedAt": r.10,
                        }),
                    });
                }
            }

        // 3. Sessions (new_sessions + deepchat_sessions metadata)
        let mut sess_stmt = conn
            .prepare(
                "SELECT s.id, s.agent_id, s.title, s.project_dir, s.is_pinned, s.created_at, s.updated_at,
                        COALESCE(d.provider_id, ''), COALESCE(d.model_id, ''), COALESCE(d.permission_mode, 'full_access')
                 FROM new_sessions s
                 LEFT JOIN deepchat_sessions d ON d.id = s.id
                 WHERE s.is_draft = 0",
            )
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
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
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
                    "providerId": row.7,
                    "modelId": row.8,
                    "permissionMode": row.9,
                }),
            });
        }

        // 4. Messages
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

        // 5. Assistant blocks
        if let Ok(mut b_stmt) = conn.prepare(
            "SELECT message_id, block_index, block_type, status, text_content, tool_call_id, tool_name, tool_params, tool_response, action_type, image_mime_type, reasoning_start_at, reasoning_end_at, extra_json, updated_at FROM deepchat_assistant_blocks",
        )
            && let Ok(rows) = b_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<i64>>(11)?,
                    r.get::<_, Option<i64>>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, i64>(14)?,
                ))
            }) {
                for r in rows.flatten() {
                    units.push(SyncReplicaUnit {
                        entity_type: "assistant_block".into(),
                        entity_id: format!("{}::{}", r.0, r.1),
                        updated_at: r.14,
                        device_id: device_id.clone(),
                        deleted: false,
                        payload: json!({
                            "messageId": r.0,
                            "blockIndex": r.1,
                            "blockType": r.2,
                            "status": r.3,
                            "textContent": r.4,
                            "toolCallId": r.5,
                            "toolName": r.6,
                            "toolParams": r.7,
                            "toolResponse": r.8,
                            "actionType": r.9,
                            "imageMimeType": r.10,
                            "reasoningStartAt": r.11,
                            "reasoningEndAt": r.12,
                            "extraJson": r.13,
                            "updatedAt": r.14,
                        }),
                    });
                }
            }

        // 6. Agent memories (non-working; vector embeddings stay local!)
        if let Ok(mut m_stmt) = conn.prepare(
            "SELECT id, agent_id, scope_type, scope_id, kind, category, content, importance, status, lifecycle_state, source_session, is_anchor, provenance_key, created_at
             FROM agent_memory WHERE kind != 'working'",
        )
            && let Ok(rows) = m_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, f64>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, i64>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, i64>(13)?,
                ))
            }) {
                for r in rows.flatten() {
                    units.push(SyncReplicaUnit {
                        entity_type: "memory".into(),
                        entity_id: r.0.clone(),
                        updated_at: r.13,
                        device_id: device_id.clone(),
                        deleted: false,
                        payload: json!({
                            "id": r.0,
                            "agentId": r.1,
                            "scopeType": r.2,
                            "scopeId": r.3,
                            "kind": r.4,
                            "category": r.5,
                            "content": r.6,
                            "importance": r.7,
                            "status": r.8,
                            "lifecycleState": r.9,
                            "sourceSession": r.10,
                            "isAnchor": r.11,
                            "provenanceKey": r.12,
                            "createdAt": r.13,
                        }),
                    });
                }
            }

        // 7. MCP servers
        if let Ok(mut mcp_stmt) = conn.prepare(
            "SELECT name, config_json, sort_order, created_at, updated_at FROM mcp_servers",
        ) && let Ok(rows) = mcp_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        }) {
            for r in rows.flatten() {
                units.push(SyncReplicaUnit {
                    entity_type: "mcp_server".into(),
                    entity_id: r.0.clone(),
                    updated_at: r.4,
                    device_id: device_id.clone(),
                    deleted: false,
                    payload: json!({
                        "name": r.0,
                        "configJson": r.1,
                        "sortOrder": r.2,
                        "createdAt": r.3,
                        "updatedAt": r.4,
                    }),
                });
            }
        }

        // 8. Tombstones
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
        host_id: host_id.to_string(),
        published_at: now_ms(),
        units,
    })
}

fn apply_bundle_to_conn(
    conn: &Connection,
    local_device: &str,
    bundle: &SyncReplicaBundle,
    mode: &str,
) -> Result<usize, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    if mode == "overwrite" {
        let _ = tx.execute_batch(
            "DELETE FROM deepchat_assistant_blocks; DELETE FROM deepchat_messages; DELETE FROM deepchat_sessions; DELETE FROM new_sessions;",
        );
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
                Some((ts, dev)) => {
                    SyncService::lww_wins(unit.updated_at, &unit.device_id, ts, &dev)
                }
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
                        let _ = tx.execute(
                            "DELETE FROM new_sessions WHERE id = ?1",
                            params![unit.entity_id],
                        );
                        let _ = tx.execute(
                            "DELETE FROM deepchat_sessions WHERE id = ?1",
                            params![unit.entity_id],
                        );
                        let _ = tx.execute(
                            "DELETE FROM deepchat_messages WHERE session_id = ?1",
                            params![unit.entity_id],
                        );
                    }
                    "message" => {
                        let _ = tx.execute(
                            "DELETE FROM deepchat_messages WHERE id = ?1",
                            params![unit.entity_id],
                        );
                        let _ = tx.execute(
                            "DELETE FROM deepchat_assistant_blocks WHERE message_id = ?1",
                            params![unit.entity_id],
                        );
                    }
                    "memory" => {
                        let _ = tx.execute(
                            "DELETE FROM agent_memory WHERE id = ?1",
                            params![unit.entity_id],
                        );
                        let _ = tx.execute(
                            "DELETE FROM agent_memory_fts WHERE memory_id = ?1",
                            params![unit.entity_id],
                        );
                    }
                    "mcp_server" => {
                        let _ = tx.execute(
                            "DELETE FROM mcp_servers WHERE name = ?1",
                            params![unit.entity_id],
                        );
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
        if tomb_ts.is_some_and(|t| {
            !SyncService::lww_wins(unit.updated_at, &unit.device_id, t, local_device)
        }) {
            continue;
        }

        match unit.entity_type.as_str() {
            "app_setting" => {
                if is_machine_local_setting(&unit.entity_id) {
                    continue;
                }
                let local_ts: Option<i64> = tx
                    .query_row(
                        "SELECT updated_at FROM app_settings WHERE key = ?1",
                        params![unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if local_ts.is_none_or(|lt| {
                    SyncService::lww_wins(unit.updated_at, &unit.device_id, lt, local_device)
                }) {
                    let _ = tx.execute(
                        "INSERT INTO app_settings (key, value_json, sensitive, updated_at) VALUES (?1, ?2, 0, ?3)
                         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                        params![unit.entity_id, unit.payload.to_string(), unit.updated_at],
                    );
                    applied += 1;
                }
            }
            "provider" => {
                let local_ts: Option<i64> = tx
                    .query_row(
                        "SELECT updated_at FROM providers WHERE id = ?1",
                        params![unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if local_ts.is_none_or(|lt| {
                    SyncService::lww_wins(unit.updated_at, &unit.device_id, lt, local_device)
                }) {
                    let p = &unit.payload;
                    let _ = tx.execute(
                        "INSERT INTO providers (id, name, api_type, api_key, base_url, enabled, custom, capability_provider_id, sort_order, provider_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, '', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                         ON CONFLICT(id) DO UPDATE SET
                           name = excluded.name, api_type = excluded.api_type, base_url = excluded.base_url,
                           enabled = excluded.enabled, custom = excluded.custom,
                           capability_provider_id = excluded.capability_provider_id,
                           sort_order = excluded.sort_order, provider_json = excluded.provider_json,
                           updated_at = excluded.updated_at",
                        params![
                            unit.entity_id,
                            p.get("name").and_then(Value::as_str).unwrap_or(&unit.entity_id),
                            p.get("apiType").and_then(Value::as_str).unwrap_or("openai-compatible"),
                            p.get("baseUrl").and_then(Value::as_str).unwrap_or(""),
                            p.get("enabled").and_then(Value::as_i64).unwrap_or(0),
                            p.get("custom").and_then(Value::as_i64).unwrap_or(0),
                            p.get("capabilityProviderId").and_then(Value::as_str),
                            p.get("sortOrder").and_then(Value::as_i64).unwrap_or(0),
                            p.get("providerJson").and_then(Value::as_str).unwrap_or("{}"),
                            p.get("createdAt").and_then(Value::as_i64).unwrap_or(unit.updated_at),
                            unit.updated_at,
                        ],
                    );
                    applied += 1;
                }
            }
            "session" => {
                let local_ts: Option<i64> = tx
                    .query_row(
                        "SELECT updated_at FROM new_sessions WHERE id = ?1",
                        params![unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if local_ts.is_none_or(|lt| {
                    SyncService::lww_wins(unit.updated_at, &unit.device_id, lt, local_device)
                }) {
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
                    // Matches real Electron 1.2.x `deepchat_sessions` DDL (NO `updated_at` column!)
                    let _ = tx.execute(
                        "INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(id) DO UPDATE SET
                           provider_id = CASE WHEN excluded.provider_id != '' THEN excluded.provider_id ELSE deepchat_sessions.provider_id END,
                           model_id = CASE WHEN excluded.model_id != '' THEN excluded.model_id ELSE deepchat_sessions.model_id END,
                           permission_mode = excluded.permission_mode",
                        params![
                            unit.entity_id,
                            p.get("providerId").and_then(Value::as_str).unwrap_or(""),
                            p.get("modelId").and_then(Value::as_str).unwrap_or(""),
                            p.get("permissionMode").and_then(Value::as_str).unwrap_or("full_access"),
                        ],
                    );
                    applied += 1;
                }
            }
            "message" => {
                let local_ts: Option<i64> = tx
                    .query_row(
                        "SELECT updated_at FROM deepchat_messages WHERE id = ?1",
                        params![unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if local_ts.is_none_or(|lt| {
                    SyncService::lww_wins(unit.updated_at, &unit.device_id, lt, local_device)
                }) {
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
            "assistant_block" => {
                let p = &unit.payload;
                let msg_id = p.get("messageId").and_then(Value::as_str).unwrap_or("");
                let idx = p.get("blockIndex").and_then(Value::as_i64).unwrap_or(0);
                if !msg_id.is_empty() {
                    let local_ts: Option<i64> = tx
                        .query_row(
                            "SELECT updated_at FROM deepchat_assistant_blocks WHERE message_id = ?1 AND block_index = ?2",
                            params![msg_id, idx],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    if local_ts.is_none_or(|lt| {
                        SyncService::lww_wins(unit.updated_at, &unit.device_id, lt, local_device)
                    }) {
                        let _ = tx.execute(
                            "INSERT OR REPLACE INTO deepchat_assistant_blocks (
                                message_id, block_index, block_type, status, text_content,
                                tool_call_id, tool_name, tool_params, tool_response, action_type,
                                image_mime_type, reasoning_start_at, reasoning_end_at, extra_json, updated_at
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                            params![
                                msg_id,
                                idx,
                                p.get("blockType").and_then(Value::as_str).unwrap_or("content"),
                                p.get("status").and_then(Value::as_str).unwrap_or("success"),
                                p.get("textContent").and_then(Value::as_str),
                                p.get("toolCallId").and_then(Value::as_str),
                                p.get("toolName").and_then(Value::as_str),
                                p.get("toolParams").and_then(Value::as_str),
                                p.get("toolResponse").and_then(Value::as_str),
                                p.get("actionType").and_then(Value::as_str),
                                p.get("imageMimeType").and_then(Value::as_str),
                                p.get("reasoningStartAt").and_then(Value::as_i64),
                                p.get("reasoningEndAt").and_then(Value::as_i64),
                                p.get("extraJson").and_then(Value::as_str),
                                unit.updated_at,
                            ],
                        );
                        applied += 1;
                    }
                }
            }
            "memory" => {
                let local_ts: Option<i64> = tx
                    .query_row(
                        "SELECT created_at FROM agent_memory WHERE id = ?1",
                        params![unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if local_ts.is_none() {
                    let p = &unit.payload;
                    let content = p.get("content").and_then(Value::as_str).unwrap_or("");
                    let aid = p
                        .get("agentId")
                        .and_then(Value::as_str)
                        .unwrap_or("deepchat");
                    let lc = p
                        .get("lifecycleState")
                        .and_then(Value::as_str)
                        .unwrap_or("active");
                    let st = if lc == "archived" {
                        "archived"
                    } else {
                        "pending_embedding"
                    };
                    let _ = tx.execute(
                        "INSERT OR IGNORE INTO agent_memory (
                            id, agent_id, scope_type, scope_id, kind, category, content, importance,
                            status, lifecycle_state, embedding_state, source_session, temporal_kind,
                            is_anchor, provenance_key, created_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', ?11, 'atemporal', ?12, ?13, ?14)",
                        params![
                            unit.entity_id,
                            aid,
                            p.get("scopeType").and_then(Value::as_str).unwrap_or("agent"),
                            p.get("scopeId").and_then(Value::as_str),
                            p.get("kind").and_then(Value::as_str).unwrap_or("semantic"),
                            p.get("category").and_then(Value::as_str),
                            content,
                            p.get("importance").and_then(Value::as_f64).unwrap_or(0.5),
                            st,
                            lc,
                            p.get("sourceSession").and_then(Value::as_str),
                            p.get("isAnchor").and_then(Value::as_i64).unwrap_or(0),
                            p.get("provenanceKey").and_then(Value::as_str),
                            p.get("createdAt").and_then(Value::as_i64).unwrap_or(unit.updated_at),
                        ],
                    );
                    if lc == "active" {
                        let _ = tx.execute(
                            "INSERT INTO agent_memory_fts (memory_id, agent_scope, content) VALUES (?1, ?2, ?3)",
                            params![unit.entity_id, aid, content],
                        );
                    }
                    applied += 1;
                }
            }
            "mcp_server" => {
                let local_ts: Option<i64> = tx
                    .query_row(
                        "SELECT updated_at FROM mcp_servers WHERE name = ?1",
                        params![unit.entity_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if local_ts.is_none_or(|lt| {
                    SyncService::lww_wins(unit.updated_at, &unit.device_id, lt, local_device)
                }) {
                    let p = &unit.payload;
                    let _ = tx.execute(
                        "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(name) DO UPDATE SET config_json = excluded.config_json, sort_order = excluded.sort_order, updated_at = excluded.updated_at",
                        params![
                            unit.entity_id,
                            p.get("configJson").and_then(Value::as_str).unwrap_or("{}"),
                            p.get("sortOrder").and_then(Value::as_i64).unwrap_or(0),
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
}

#[allow(clippy::too_many_arguments)]
fn record_host_audit(
    storage: &Arc<StorageRuntime>,
    main_db_handle: &str,
    device_id: Option<&str>,
    method: &str,
    path: &str,
    status_code: u16,
    bytes: usize,
    client_ip: Option<&str>,
) {
    let detail = json!({
        "method": method,
        "path": path,
        "status": status_code,
        "bytes": bytes,
        "clientIp": client_ip,
        "suppressed": 0,
    })
    .to_string();
    let _ = with_main_db(storage, main_db_handle, |conn| {
        let _ = conn.execute(
            "INSERT INTO sync_host_audit (id, device_id, action, status, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                format!("sa-{}", uuid::Uuid::new_v4()),
                device_id,
                format!("{method} {path}"),
                status_code.to_string(),
                detail,
                now_ms(),
            ],
        );
        Ok(())
    });
}

fn format_audit_entry(
    device_id: Option<String>,
    action: &str,
    raw_status: &str,
    detail: Option<&str>,
    created_at: i64,
) -> Value {
    if let Some(raw_detail) = detail
        && let Ok(parsed) = serde_json::from_str::<Value>(raw_detail)
        && parsed.is_object()
        && parsed.get("method").is_some()
        && parsed.get("path").is_some()
    {
        return json!({
            "at": created_at.max(0),
            "method": parsed.get("method").and_then(Value::as_str).unwrap_or("GET"),
            "path": parsed.get("path").and_then(Value::as_str).unwrap_or("/sync/v1/status"),
            "status": parsed.get("status").and_then(Value::as_i64).unwrap_or(200),
            "bytes": parsed.get("bytes").and_then(Value::as_i64).unwrap_or(0).max(0),
            "deviceId": device_id,
            "clientIp": parsed.get("clientIp").and_then(Value::as_str),
            "suppressed": parsed.get("suppressed").and_then(Value::as_i64).unwrap_or(0).max(0),
        });
    }
    let status_int = raw_status.parse::<i64>().unwrap_or_else(|_| {
        if raw_status.eq_ignore_ascii_case("ok") {
            200
        } else {
            400
        }
    });
    let (method, path) = match action {
        "pair" => ("POST", "/sync/v1/pair"),
        "push" => ("POST", "/sync/v1/push"),
        "snapshot" => ("GET", "/sync/v1/snapshot"),
        _ => ("GET", "/sync/v1/status"),
    };
    json!({
        "at": created_at.max(0),
        "method": method,
        "path": path,
        "status": status_int,
        "bytes": 0,
        "deviceId": device_id,
        "clientIp": Value::Null,
        "suppressed": 0,
    })
}

fn extract_client_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn authenticate_device(state: &SyncHostAppState, headers: &HeaderMap) -> Option<(String, bool)> {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    if bearer.is_empty() {
        return None;
    }
    let hashed = hash_token(bearer);
    with_main_db(&state.storage, &state.main_db_handle, |conn| {
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT device_id, writable FROM sync_host_devices WHERE token_hash = ?1 AND revoked = 0",
                params![hashed],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((ref did, _)) = row {
            let _ = conn.execute(
                "UPDATE sync_host_devices SET last_seen_at = ?2 WHERE device_id = ?1",
                params![did, now_ms()],
            );
        }
        Ok(row.map(|(did, w)| (did, w != 0)))
    })
    .ok()
    .flatten()
}

async fn sync_host_http_handshake(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
) -> Json<Value> {
    let payload = json!({
        "protocol": "sync/v1",
        "protocolVersion": 1,
        "hostId": state.host_id,
        "appVersion": state.app_version,
        "capabilities": ["snapshot", "range", "prepare", "push", "events"],
        "encryption": {
            "payload": "none",
            "transport": "tls",
        }
    });
    let ip = extract_client_ip(&headers);
    record_host_audit(
        &state.storage,
        &state.main_db_handle,
        None,
        "GET",
        "/sync/v1/handshake",
        200,
        payload.to_string().len(),
        ip.as_deref(),
    );
    Json(payload)
}

async fn sync_host_http_status(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
) -> Json<Value> {
    let snap_bytes = state
        .last_snapshot
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|b| serde_json::to_vec(b).ok()));
    let pub_at = state
        .published_at
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or_else(now_ms);
    let snapshot_info = snap_bytes.map(|bytes| {
        let sha = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        json!({
            "fileName": format!("backup-{pub_at}.zip"),
            "size": bytes.len(),
            "sha256": sha,
            "backupFormatVersion": 2,
            "databaseEncrypted": false,
        })
    });
    let payload = json!({
        "hostId": state.host_id,
        "protocolVersion": 2,
        "allowWrites": state.allow_writes.lock().map(|g| *g).unwrap_or(false),
        "snapshot": snapshot_info,
        "serverTime": now_ms(),
        "preparing": false,
        "preparationError": Value::Null,
    });
    let ip = extract_client_ip(&headers);
    record_host_audit(
        &state.storage,
        &state.main_db_handle,
        None,
        "GET",
        "/sync/v1/status",
        200,
        payload.to_string().len(),
        ip.as_deref(),
    );
    Json(payload)
}

async fn sync_host_http_pair(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let ip = extract_client_ip(&headers);
    let code = body.get("code").and_then(Value::as_str).unwrap_or("");
    let device_id = body
        .get("deviceId")
        .or_else(|| body.get("replicaId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("dev-{}", uuid::Uuid::new_v4()));
    let device_name = body
        .get("deviceName")
        .and_then(Value::as_str)
        .unwrap_or("Peer");
    let requested_write = body
        .get("bidirectional")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let writable = requested_write && state.allow_writes.lock().map(|g| *g).unwrap_or(false);

    let valid = {
        let mut guard = state
            .pairing
            .lock()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        if let Some(active) = guard.as_ref() {
            if active.expires_at > now_ms()
                && constant_time_eq(active.code.as_bytes(), code.as_bytes())
            {
                *guard = None;
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if !valid {
        record_host_audit(
            &state.storage,
            &state.main_db_handle,
            None,
            "POST",
            "/sync/v1/pair",
            401,
            0,
            ip.as_deref(),
        );
        return Err(StatusCode::UNAUTHORIZED);
    }

    let mut tok_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut tok_bytes);
    let token: String = tok_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let token_hash = hash_token(&token);
    let now = now_ms();
    let _ = with_main_db(&state.storage, &state.main_db_handle, |conn| {
        conn.execute(
            "INSERT INTO sync_host_devices (device_id, name, token_hash, writable, revoked, expires_at, requested_write, last_seen_at, created_at)
             VALUES (?1, ?2, ?3, ?4, 0, NULL, ?5, ?6, ?6)
             ON CONFLICT(device_id) DO UPDATE SET
               name = excluded.name,
               token_hash = excluded.token_hash,
               writable = excluded.writable,
               revoked = 0,
               requested_write = excluded.requested_write,
               last_seen_at = excluded.last_seen_at",
            params![
                device_id,
                device_name,
                token_hash,
                if writable { 1 } else { 0 },
                if requested_write { 1 } else { 0 },
                now,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    });

    let response = json!({
        "deviceId": device_id,
        "deviceName": device_name,
        "hostId": state.host_id,
        "token": token,
        "writable": writable,
    });
    record_host_audit(
        &state.storage,
        &state.main_db_handle,
        Some(&device_id),
        "POST",
        "/sync/v1/pair",
        200,
        response.to_string().len(),
        ip.as_deref(),
    );
    if let Some(c) = state.ctx.get() {
        c.emit("sync.device.changed", json!({ "version": now_ms() }));
    }
    Ok(Json(response))
}

async fn sync_host_http_prepare(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let ip = extract_client_ip(&headers);
    let Some((device_id, _)) = authenticate_device(&state, &headers) else {
        record_host_audit(
            &state.storage,
            &state.main_db_handle,
            None,
            "POST",
            "/sync/v1/prepare",
            401,
            0,
            ip.as_deref(),
        );
        return Err(StatusCode::UNAUTHORIZED);
    };
    let bundle =
        build_replica_bundle_from_storage(&state.storage, &state.main_db_handle, &state.host_id)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if let Ok(mut snap) = state.last_snapshot.lock() {
        *snap = Some(bundle);
    }
    if let Ok(mut p) = state.published_at.lock() {
        *p = Some(now_ms());
    }
    let resp = json!({ "preparing": false });
    record_host_audit(
        &state.storage,
        &state.main_db_handle,
        Some(&device_id),
        "POST",
        "/sync/v1/prepare",
        200,
        resp.to_string().len(),
        ip.as_deref(),
    );
    Ok(Json(resp))
}

async fn sync_host_http_snapshot(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
) -> Result<Json<SyncReplicaBundle>, StatusCode> {
    let ip = extract_client_ip(&headers);
    let Some((device_id, _)) = authenticate_device(&state, &headers) else {
        record_host_audit(
            &state.storage,
            &state.main_db_handle,
            None,
            "GET",
            "/sync/v1/snapshot",
            401,
            0,
            ip.as_deref(),
        );
        return Err(StatusCode::UNAUTHORIZED);
    };
    let snap = state
        .last_snapshot
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .clone()
        .ok_or(StatusCode::NOT_FOUND)?;
    let byte_len = serde_json::to_vec(&snap).map(|v| v.len()).unwrap_or(0);
    record_host_audit(
        &state.storage,
        &state.main_db_handle,
        Some(&device_id),
        "GET",
        "/sync/v1/snapshot",
        200,
        byte_len,
        ip.as_deref(),
    );
    Ok(Json(snap))
}

async fn sync_host_http_push(
    State(state): State<Arc<SyncHostAppState>>,
    headers: HeaderMap,
    Json(bundle): Json<SyncReplicaBundle>,
) -> Result<Json<Value>, StatusCode> {
    let ip = extract_client_ip(&headers);
    let Some((device_id, device_writable)) = authenticate_device(&state, &headers) else {
        record_host_audit(
            &state.storage,
            &state.main_db_handle,
            None,
            "POST",
            "/sync/v1/push",
            401,
            0,
            ip.as_deref(),
        );
        return Err(StatusCode::UNAUTHORIZED);
    };
    let host_allows_writes = state.allow_writes.lock().map(|g| *g).unwrap_or(false);
    if !host_allows_writes || !device_writable {
        record_host_audit(
            &state.storage,
            &state.main_db_handle,
            Some(&device_id),
            "POST",
            "/sync/v1/push",
            403,
            0,
            ip.as_deref(),
        );
        return Err(StatusCode::FORBIDDEN);
    }

    let applied = with_main_db(&state.storage, &state.main_db_handle, |conn| {
        apply_bundle_to_conn(conn, &state.host_id, &bundle, "increment")
    })
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Refresh host snapshot so subsequent peers observe merged state
    let pub_ts = now_ms();
    if let Ok(fresh) =
        build_replica_bundle_from_storage(&state.storage, &state.main_db_handle, &state.host_id)
    {
        if let Ok(mut snap) = state.last_snapshot.lock() {
            *snap = Some(fresh);
        }
        if let Ok(mut p) = state.published_at.lock() {
            *p = Some(pub_ts);
        }
    }

    let resp = json!({ "applied": applied, "publishedAt": pub_ts });
    record_host_audit(
        &state.storage,
        &state.main_db_handle,
        Some(&device_id),
        "POST",
        "/sync/v1/push",
        200,
        resp.to_string().len(),
        ip.as_deref(),
    );
    if let Some(c) = state.ctx.get() {
        c.emit("sync.device.changed", json!({ "version": now_ms() }));
    }
    Ok(Json(resp))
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
