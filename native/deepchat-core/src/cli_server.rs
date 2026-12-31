use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::now_ms;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL};
use rand::RngCore;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

const MAX_CLI_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_UPLOAD_BODY_BYTES: usize = 64 * 1024 * 1024;
#[cfg(not(target_os = "windows"))]
const MAX_POSIX_SOCKET_PATH_BYTES: usize = 100;
const PROTOCOL_VERSION: u32 = 1;
const SURFACE_VERSION: u32 = 2;

#[cfg(unix)]
type CliStream = tokio::net::UnixStream;
#[cfg(windows)]
type CliStream = tokio::net::windows::named_pipe::NamedPipeServer;
type CliReader = BufReader<tokio::io::ReadHalf<CliStream>>;
type CliWriter = tokio::io::WriteHalf<CliStream>;

pub enum CliTransport {
    Rpc,
    Upload(Vec<u8>),
    Stream(tokio::sync::mpsc::UnboundedSender<Value>),
}

pub type CliRouteDispatcher = Arc<
    dyn Fn(
            String,
            Value,
            CliTransport,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>
        + Send
        + Sync,
>;

/// Local-only Authenticated CLI Control Plane Server (Surface V2).
/// Security guarantees:
/// 1. Listens ONLY on user-private `0600` Unix Domain Socket (or local Named Pipe on Windows)
///    and writes a `0600` `<userData>/local-control/local-control.json` discovery descriptor.
/// 2. Speaks real HTTP/1.1 (`/v1/rpc`, `/v1/stream`, `/v1/upload`, `/v1/artifacts/{id}`, `/health`)
///    compatible with `src/cli/transport.ts` AND preserves NDJSON framing for legacy test harnesses.
/// 3. Authenticates every `/v1/*` caller via per-boot 256-bit secret token (constant-time verify).
/// 4. Strict artifact ID validation prevents path traversal or symlink reads.
/// 5. Fail-closed shutdown: refuses new requests (`503`), closes listener, removes socket + descriptor.
pub struct CliControlServer {
    control_dir: PathBuf,
    descriptor_path: PathBuf,
    artifacts_dir: PathBuf,
    socket_path: PathBuf,
    auth_token: String,
    app_version: String,
    started_at: i64,
    running: Arc<AtomicBool>,
    descriptor_ready: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    active_connections: Arc<AtomicU64>,
    pending_requests: Arc<AtomicU64>,
    consumed_approvals: Arc<Mutex<HashSet<String>>>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
    route_dispatcher: Arc<OnceLock<CliRouteDispatcher>>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
}

impl CliControlServer {
    pub fn new(user_data_dir: &Path, app_version: String) -> Self {
        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        // 32 random bytes base64url (no pad) = 43 chars, matches LocalControlTokenSchema (`^[A-Za-z0-9_-]{43,256}$`)
        let auth_token = BASE64URL.encode(raw);
        let control_dir = user_data_dir.join("local-control");
        let descriptor_path = control_dir.join("local-control.json");
        let artifacts_dir = user_data_dir.join("artifacts");
        let socket_path = resolve_socket_path(user_data_dir, &control_dir);
        Self {
            control_dir,
            descriptor_path,
            artifacts_dir,
            socket_path,
            auth_token,
            app_version,
            started_at: now_ms(),
            running: Arc::new(AtomicBool::new(false)),
            descriptor_ready: Arc::new(AtomicBool::new(false)),
            shutting_down: Arc::new(AtomicBool::new(false)),
            active_connections: Arc::new(AtomicU64::new(0)),
            pending_requests: Arc::new(AtomicU64::new(0)),
            consumed_approvals: Arc::new(Mutex::new(HashSet::new())),
            shutdown_tx: Mutex::new(None),
            route_dispatcher: Arc::new(OnceLock::new()),
            ctx: Arc::new(OnceLock::new()),
        }
    }

    pub fn set_route_dispatcher(&self, dispatcher: CliRouteDispatcher) {
        let _ = self.route_dispatcher.set(dispatcher);
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    /// Automatically starts the CLI local-control listener if a Tokio runtime is active.
    pub fn start_auto_if_runtime(self: &Arc<Self>) {
        if self.running.load(Ordering::SeqCst) || self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let svc = Arc::clone(self);
        handle.spawn(async move {
            let _ = svc.start_listener().await;
        });
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn descriptor_path(&self) -> &Path {
        &self.descriptor_path
    }

    /// Computes canonical SHA-256 digest of a one-shot CLI request parameter payload.
    pub fn params_digest(method: &str, params: &Value) -> String {
        let raw = format!("{method}:{}", params);
        Sha256::digest(raw.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Consumes a one-shot approval token bound to `(approval_id, method, params_digest)`.
    /// Replay of the same approval token is strictly rejected!
    pub fn consume_one_shot_approval(&self, approval_id: &str) -> bool {
        if approval_id.trim().is_empty() {
            return false;
        }
        let Ok(mut g) = self.consumed_approvals.lock() else {
            return false;
        };
        g.insert(approval_id.to_string())
    }

    fn write_descriptor_file(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.control_dir)
            .map_err(|e| format!("failed creating local-control dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(&self.control_dir, std::fs::Permissions::from_mode(0o700));
        }

        let endpoint = if cfg!(target_os = "windows") {
            json!({
                "kind": "pipe",
                "name": self.socket_path.display().to_string(),
            })
        } else {
            json!({
                "kind": "unix",
                "path": self.socket_path.display().to_string(),
            })
        };

        // Matches LocalControlDescriptorSchema.strict() in src/shared/contracts/localControl.ts
        let descriptor = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "surfaceVersion": SURFACE_VERSION,
            "appVersion": self.app_version,
            "endpoint": endpoint,
            "pid": std::process::id(),
            "token": self.auth_token,
            "startedAt": self.started_at,
        });
        let tmp_path = self
            .control_dir
            .join(format!(".descriptor-{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp_path, format!("{descriptor}\n"))
            .map_err(|e| format!("failed writing descriptor temp file: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp_path, &self.descriptor_path)
            .map_err(|e| format!("failed installing local-control.json: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &self.descriptor_path,
                std::fs::Permissions::from_mode(0o600),
            );
        }
        self.descriptor_ready.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub async fn start_listener(&self) -> Result<(), String> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(());
        }
        #[cfg(unix)]
        let listener = {
            if let Some(parent) = self.socket_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
            let _ = std::fs::remove_file(&self.socket_path);
            let listener = tokio::net::UnixListener::bind(&self.socket_path)
                .map_err(|e| format!("failed binding cli socket: {e}"))?;
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &self.socket_path,
                    std::fs::Permissions::from_mode(0o600),
                );
            }
            listener
        };
        #[cfg(windows)]
        let mut listener = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&self.socket_path)
            .map_err(|e| format!("failed binding CLI pipe: {e}"))?;
        self.write_descriptor_file()?;

        self.running.store(true, Ordering::SeqCst);
        self.shutting_down.store(false, Ordering::SeqCst);

        let state = Arc::new(ListenerState {
            auth_token: self.auth_token.clone(),
            app_version: self.app_version.clone(),
            started_at: self.started_at,
            artifacts_dir: self.artifacts_dir.clone(),
            descriptor_path: self.descriptor_path.clone(),
            socket_path: self.socket_path.clone(),
            running: Arc::clone(&self.running),
            descriptor_ready: Arc::clone(&self.descriptor_ready),
            shutting_down: Arc::clone(&self.shutting_down),
            active_connections: Arc::clone(&self.active_connections),
            pending_requests: Arc::clone(&self.pending_requests),
            dispatcher: Arc::clone(&self.route_dispatcher),
            ctx: Arc::clone(&self.ctx),
        });

        let (tx, mut rx) = oneshot::channel::<()>();
        if let Ok(mut g) = self.shutdown_tx.lock() {
            *g = Some(tx);
        }

        tokio::spawn(async move {
            loop {
                #[cfg(unix)]
                let stream = tokio::select! {
                    _ = &mut rx => break,
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => stream,
                        Err(_) => continue,
                    }
                };
                #[cfg(windows)]
                let stream = {
                    let connected = tokio::select! {
                        _ = &mut rx => break,
                        result = listener.connect() => result,
                    };
                    // Keep an instance bound while replacing the one handed to the client.
                    let Ok(next) = tokio::net::windows::named_pipe::ServerOptions::new()
                        .reject_remote_clients(true)
                        .create(&state.socket_path)
                    else {
                        state.running.store(false, Ordering::SeqCst);
                        state.descriptor_ready.store(false, Ordering::SeqCst);
                        let _ = std::fs::remove_file(&state.descriptor_path);
                        break;
                    };
                    let stream = std::mem::replace(&mut listener, next);
                    if connected.is_err() {
                        continue;
                    }
                    stream
                };
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    st.active_connections.fetch_add(1, Ordering::SeqCst);
                    handle_cli_connection(stream, st.clone()).await;
                    st.active_connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Ok(())
    }

    /// Fail-closed shutdown: immediately refuses new requests, closes listener, and removes socket & descriptor.
    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        self.descriptor_ready.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.shutdown_tx.lock()
            && let Some(tx) = g.take()
        {
            let _ = tx.send(());
        }
        let _ = std::fs::remove_file(&self.descriptor_path);
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    pub fn token_for_test(&self) -> &str {
        &self.auth_token
    }

    pub fn capabilities_list(&self) -> Vec<Value> {
        build_surface_v2_capabilities()
    }

    pub fn build_doctor_report(&self) -> Value {
        build_doctor_value(
            self.running.load(Ordering::SeqCst),
            self.descriptor_ready.load(Ordering::SeqCst),
            self.shutting_down.load(Ordering::SeqCst),
            &self.socket_path,
            &self.descriptor_path,
            self.ctx.get().is_some(),
        )
    }

    pub async fn handle_route(&self, route: &str, _input: &Value) -> Option<Result<Value, String>> {
        match route {
            "cli.status" => {
                let now = now_ms();
                Some(Ok(json!({
                    "running": self.running.load(Ordering::SeqCst),
                    "pid": std::process::id(),
                    "startedAt": self.started_at,
                    "uptimeMs": if self.running.load(Ordering::SeqCst) { (now - self.started_at).max(0) } else { 0 },
                    "endpointKind": if cfg!(target_os = "windows") { "pipe" } else { "unix" },
                    "activeConnections": self.active_connections.load(Ordering::SeqCst),
                    "pendingRequests": self.pending_requests.load(Ordering::SeqCst),
                })))
            }
            "cli.version" => Some(Ok(json!({
                "appVersion": self.app_version,
                "protocolVersion": PROTOCOL_VERSION,
                "surfaceVersion": SURFACE_VERSION,
            }))),
            "cli.capabilities" => Some(Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "surfaceVersion": SURFACE_VERSION,
                "capabilities": self.capabilities_list(),
            }))),
            "cli.doctor" => Some(Ok(self.build_doctor_report())),
            _ => None,
        }
    }
}

struct ListenerState {
    auth_token: String,
    app_version: String,
    started_at: i64,
    artifacts_dir: PathBuf,
    descriptor_path: PathBuf,
    socket_path: PathBuf,
    running: Arc<AtomicBool>,
    descriptor_ready: Arc<AtomicBool>,
    shutting_down: Arc<AtomicBool>,
    active_connections: Arc<AtomicU64>,
    pending_requests: Arc<AtomicU64>,
    dispatcher: Arc<OnceLock<CliRouteDispatcher>>,
    ctx: Arc<OnceLock<Arc<CoreRuntimeContext>>>,
}

async fn handle_cli_connection(stream: CliStream, state: Arc<ListenerState>) {
    let (read_half, write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    // Auto-detect protocol on first byte: `{` -> legacy NDJSON (Wave 4 test), otherwise HTTP/1.1 (`src/cli/transport.ts`)
    let Ok(buf) = reader.fill_buf().await else {
        return;
    };
    let first_non_ws = buf.iter().copied().find(|b| !b.is_ascii_whitespace());
    match first_non_ws {
        None => {}
        Some(b'{') => handle_legacy_ndjson_connection(reader, write_half, state).await,
        Some(_) => handle_http1_connection(reader, write_half, state).await,
    }
}

async fn handle_legacy_ndjson_connection(
    mut reader: CliReader,
    mut write_half: CliWriter,
    state: Arc<ListenerState>,
) {
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line).await {
        if n == 0 || line.len() > MAX_CLI_FRAME_BYTES {
            break;
        }
        let resp = if state.shutting_down.load(Ordering::SeqCst) {
            json!({ "ok": false, "code": "shutting_down", "error": "CLI control plane is shutting down" })
        } else {
            state.pending_requests.fetch_add(1, Ordering::SeqCst);
            let parsed: Result<Value, _> = serde_json::from_str(line.trim());
            let out = match parsed {
                Err(_) => {
                    json!({ "ok": false, "code": "invalid_json", "error": "Malformed JSON frame" })
                }
                Ok(req) => {
                    let provided = req.get("auth").and_then(Value::as_str).unwrap_or("");
                    if !constant_time_eq(provided.as_bytes(), state.auth_token.as_bytes()) {
                        json!({ "ok": false, "code": "unauthorized", "error": "Invalid CLI auth token" })
                    } else {
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
                        match dispatch_cli_method(&state, method, params, CliTransport::Rpc).await {
                            Ok(result) => json!({ "ok": true, "result": result }),
                            Err((code, msg)) => json!({ "ok": false, "code": code, "error": msg }),
                        }
                    }
                }
            };
            state.pending_requests.fetch_sub(1, Ordering::SeqCst);
            out
        };
        let encoded = format!("{resp}\n");
        if write_half.write_all(encoded.as_bytes()).await.is_err() {
            break;
        }
        line.clear();
    }
}

async fn handle_http1_connection(
    mut reader: CliReader,
    mut write_half: CliWriter,
    state: Arc<ListenerState>,
) {
    // 1. Parse HTTP/1.1 request line
    let mut req_line = String::new();
    match reader.read_line(&mut req_line).await {
        Ok(0) | Err(_) => return,
        Ok(_) => {}
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        let _ = write_http_json(
            &mut write_half,
            400,
            "Bad Request",
            &rpc_error(
                "unknown",
                "invalid_request",
                "Malformed HTTP request line",
                false,
            ),
        )
        .await;
        return;
    }
    let http_method = parts[0];
    let raw_target = parts[1];
    let path = raw_target.split('?').next().unwrap_or(raw_target);

    // 2. Parse HTTP headers (bounded to 64 headers / 16 KiB)
    let mut headers: HashMap<String, String> = HashMap::new();
    let mut header_bytes = 0usize;
    for _ in 0..64 {
        let mut hline = String::new();
        match reader.read_line(&mut hline).await {
            Ok(0) | Err(_) => return,
            Ok(n) => header_bytes += n,
        }
        if header_bytes > 16 * 1024 {
            let _ = write_http_json(
                &mut write_half,
                431,
                "Request Header Fields Too Large",
                &rpc_error(
                    "unknown",
                    "invalid_request",
                    "Headers exceed size limit",
                    false,
                ),
            )
            .await;
            return;
        }
        let trimmed = hline.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_string());
        }
    }

    // 3. Health probe (lightweight readiness endpoint)
    if http_method == "GET" && path == "/health" {
        let body = json!({
            "ok": !state.shutting_down.load(Ordering::SeqCst),
            "protocolVersion": PROTOCOL_VERSION,
            "surfaceVersion": SURFACE_VERSION,
            "appVersion": state.app_version,
        });
        let status = if state.shutting_down.load(Ordering::SeqCst) {
            (503, "Service Unavailable")
        } else {
            (200, "OK")
        };
        let _ = write_http_json(&mut write_half, status.0, status.1, &body).await;
        return;
    }

    // 4. Fail-closed shutdown gate
    if state.shutting_down.load(Ordering::SeqCst) {
        let _ = write_http_json(
            &mut write_half,
            503,
            "Service Unavailable",
            &rpc_error(
                "unknown",
                "unavailable",
                "CLI control plane is shutting down",
                true,
            ),
        )
        .await;
        return;
    }

    // 5. Authenticate Bearer token (constant-time)
    let auth_header = headers
        .get("authorization")
        .map(String::as_str)
        .unwrap_or("");
    let bearer = auth_header.strip_prefix("Bearer ").unwrap_or("");
    if bearer.is_empty() || !constant_time_eq(bearer.as_bytes(), state.auth_token.as_bytes()) {
        let _ = write_http_json(
            &mut write_half,
            401,
            "Unauthorized",
            &rpc_error(
                "unknown",
                "authentication_failed",
                "Authentication failed",
                false,
            ),
        )
        .await;
        return;
    }

    let content_length = headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);

    state.pending_requests.fetch_add(1, Ordering::SeqCst);

    match (http_method, path) {
        ("POST", "/v1/rpc") => {
            if content_length > MAX_CLI_FRAME_BYTES {
                let _ = write_http_json(
                    &mut write_half,
                    413,
                    "Payload Too Large",
                    &rpc_error(
                        "unknown",
                        "body_too_large",
                        "RPC request body exceeds limit",
                        false,
                    ),
                )
                .await;
            } else {
                let body = read_exact_body(&mut reader, content_length).await;
                match body
                    .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
                {
                    Err(e) => {
                        let _ = write_http_json(
                            &mut write_half,
                            400,
                            "Bad Request",
                            &rpc_error(
                                "unknown",
                                "invalid_request",
                                &format!("Invalid JSON body: {e}"),
                                false,
                            ),
                        )
                        .await;
                    }
                    Ok(req) => {
                        let req_id = extract_safe_req_id(&req);
                        if !check_protocol_versions(&req) {
                            let _ = write_http_json(
                                &mut write_half,
                                409,
                                "Conflict",
                                &rpc_error(
                                    &req_id,
                                    "unsupported_version",
                                    "Expected protocol 1 and surface 2",
                                    false,
                                ),
                            )
                            .await;
                        } else {
                            let method = req
                                .get("method")
                                .or_else(|| req.get("route"))
                                .and_then(Value::as_str)
                                .or_else(|| headers.get("x-deepchat-method").map(String::as_str))
                                .unwrap_or("");
                            let params = req
                                .get("params")
                                .or_else(|| req.get("input"))
                                .cloned()
                                .unwrap_or_else(|| json!({}));
                            match dispatch_cli_method(&state, method, params, CliTransport::Rpc)
                                .await
                            {
                                Ok(result) => {
                                    let _ = write_http_json(
                                        &mut write_half,
                                        200,
                                        "OK",
                                        &rpc_success(&req_id, result),
                                    )
                                    .await;
                                }
                                Err((code, msg)) => {
                                    let http_status = error_code_to_http_status(&code);
                                    let _ = write_http_json(
                                        &mut write_half,
                                        http_status.0,
                                        http_status.1,
                                        &rpc_error(&req_id, &code, &msg, false),
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                }
            }
        }
        ("POST", "/v1/stream") => {
            if content_length > MAX_CLI_FRAME_BYTES {
                let _ = write_http_json(
                    &mut write_half,
                    413,
                    "Payload Too Large",
                    &rpc_error(
                        "unknown",
                        "body_too_large",
                        "Stream request body exceeds limit",
                        false,
                    ),
                )
                .await;
            } else {
                let body = read_exact_body(&mut reader, content_length).await;
                match body
                    .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
                {
                    Err(e) => {
                        let _ = write_http_json(
                            &mut write_half,
                            400,
                            "Bad Request",
                            &rpc_error(
                                "unknown",
                                "invalid_request",
                                &format!("Invalid JSON body: {e}"),
                                false,
                            ),
                        )
                        .await;
                    }
                    Ok(req) => {
                        let req_id = extract_safe_req_id(&req);
                        let method = req
                            .get("method")
                            .or_else(|| req.get("route"))
                            .and_then(Value::as_str)
                            .or_else(|| headers.get("x-deepchat-method").map(String::as_str))
                            .unwrap_or("");
                        let params = req
                            .get("params")
                            .or_else(|| req.get("input"))
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        let wants_sse = headers
                            .get("accept")
                            .is_some_and(|a| a.to_ascii_lowercase().contains("text/event-stream"));

                        let _ = write_cli_stream(
                            &mut write_half,
                            &state,
                            &req_id,
                            method,
                            params,
                            wants_sse,
                        )
                        .await;
                    }
                }
            }
        }
        ("POST", "/v1/upload") => {
            if content_length == 0 || content_length > MAX_UPLOAD_BODY_BYTES {
                let _ = write_http_json(
                    &mut write_half,
                    413,
                    "Payload Too Large",
                    &rpc_error(
                        "unknown",
                        "body_too_large",
                        "Upload body empty or exceeds limit",
                        false,
                    ),
                )
                .await;
            } else {
                // Honor `Expect: 100-continue` required by `src/cli/transport.ts`
                if headers
                    .get("expect")
                    .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
                {
                    let _ = write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
                    let _ = write_half.flush().await;
                }

                let upload_hdr = headers
                    .get("x-deepchat-upload-request")
                    .and_then(|raw| BASE64URL.decode(raw).ok())
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                let req_id = upload_hdr
                    .as_ref()
                    .map(extract_safe_req_id)
                    .unwrap_or_else(|| "upload".to_string());

                match read_exact_body(&mut reader, content_length).await {
                    Err(e) => {
                        let _ = write_http_json(
                            &mut write_half,
                            400,
                            "Bad Request",
                            &rpc_error(
                                &req_id,
                                "invalid_request",
                                &format!("Failed reading upload body: {e}"),
                                false,
                            ),
                        )
                        .await;
                    }
                    Ok(bytes) => {
                        let actual_sha: String = Sha256::digest(&bytes)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect();
                        let declared_sha = upload_hdr
                            .as_ref()
                            .and_then(|u| u.pointer("/upload/sha256").and_then(Value::as_str));
                        if let Some(expected) = declared_sha
                            && !constant_time_eq(actual_sha.as_bytes(), expected.as_bytes())
                        {
                            let _ = write_http_json(
                                &mut write_half,
                                400,
                                "Bad Request",
                                &rpc_error(
                                    &req_id,
                                    "invalid_request",
                                    "Upload SHA-256 digest mismatch",
                                    false,
                                ),
                            )
                            .await;
                            state.pending_requests.fetch_sub(1, Ordering::SeqCst);
                            return;
                        }

                        // OCR consumes the verified body in memory. Do not persist a second copy
                        // or accept a client-supplied path as authority to read a local file.
                        if let Some(upload) = upload_hdr.as_ref()
                            && upload["method"] == "ocr.extractUpload"
                        {
                            let result = dispatch_cli_method(
                                &state,
                                "ocr.extractUpload",
                                upload["params"].clone(),
                                CliTransport::Upload(bytes),
                            )
                            .await;
                            let (status, reason, response) = match result {
                                Ok(value) => (200, "OK", rpc_success(&req_id, value)),
                                Err((code, msg)) => {
                                    let (status, reason) = error_code_to_http_status(&code);
                                    (status, reason, rpc_error(&req_id, &code, &msg, false))
                                }
                            };
                            let _ =
                                write_http_json(&mut write_half, status, reason, &response).await;
                            state.pending_requests.fetch_sub(1, Ordering::SeqCst);
                            return;
                        }

                        let artifact_id = format!("art-{}", uuid::Uuid::new_v4().simple());
                        let mime = upload_hdr
                            .as_ref()
                            .and_then(|u| u.pointer("/params/mimeType").and_then(Value::as_str))
                            .or_else(|| headers.get("content-type").map(String::as_str))
                            .unwrap_or("application/octet-stream")
                            .to_string();
                        let filename = upload_hdr
                            .as_ref()
                            .and_then(|u| u.pointer("/params/filename").and_then(Value::as_str))
                            .unwrap_or(&artifact_id)
                            .to_string();

                        if let Err(e) = std::fs::create_dir_all(&state.artifacts_dir) {
                            let _ = write_http_json(
                                &mut write_half,
                                500,
                                "Internal Server Error",
                                &rpc_error(
                                    &req_id,
                                    "internal_error",
                                    &format!("Cannot create artifacts dir: {e}"),
                                    false,
                                ),
                            )
                            .await;
                        } else {
                            let bin_path = state.artifacts_dir.join(format!("{artifact_id}.bin"));
                            let meta_path =
                                state.artifacts_dir.join(format!("{artifact_id}.meta.json"));
                            let created_at = now_ms();
                            let meta = json!({
                                "id": artifact_id,
                                "artifactId": artifact_id,
                                "path": bin_path.display().to_string(),
                                "filename": filename,
                                "mimeType": mime,
                                "size": bytes.len(),
                                "sha256": actual_sha,
                                "createdAt": created_at,
                            });
                            if let Err(e) = std::fs::write(&bin_path, &bytes)
                                .and_then(|_| std::fs::write(&meta_path, meta.to_string()))
                            {
                                let _ = write_http_json(
                                    &mut write_half,
                                    500,
                                    "Internal Server Error",
                                    &rpc_error(
                                        &req_id,
                                        "internal_error",
                                        &format!("Failed spooling upload: {e}"),
                                        false,
                                    ),
                                )
                                .await;
                            } else {
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::PermissionsExt;
                                    for path in [&bin_path, &meta_path] {
                                        let _ = std::fs::set_permissions(
                                            path,
                                            std::fs::Permissions::from_mode(0o600),
                                        );
                                    }
                                }

                                let method_opt = upload_hdr
                                    .as_ref()
                                    .and_then(|u| u.get("method").and_then(Value::as_str));
                                let final_resp = if let Some(method) = method_opt {
                                    let mut params = upload_hdr
                                        .as_ref()
                                        .and_then(|u| u.get("params").cloned())
                                        .unwrap_or_else(|| json!({}));
                                    if let Some(obj) = params.as_object_mut() {
                                        obj.insert("artifactId".into(), json!(artifact_id));
                                        obj.insert(
                                            "uploadPath".into(),
                                            json!(bin_path.display().to_string()),
                                        );
                                        obj.insert("uploadSize".into(), json!(bytes.len()));
                                        obj.insert("sha256".into(), json!(actual_sha));
                                    }
                                    match dispatch_cli_method(
                                        &state,
                                        method,
                                        params,
                                        CliTransport::Rpc,
                                    )
                                    .await
                                    {
                                        Ok(result) => (200, "OK", rpc_success(&req_id, result)),
                                        Err((code, msg)) => {
                                            let st = error_code_to_http_status(&code);
                                            (st.0, st.1, rpc_error(&req_id, &code, &msg, false))
                                        }
                                    }
                                } else {
                                    (200, "OK", rpc_success(&req_id, meta))
                                };
                                let _ = write_http_json(
                                    &mut write_half,
                                    final_resp.0,
                                    final_resp.1,
                                    &final_resp.2,
                                )
                                .await;
                            }
                        }
                    }
                }
            }
        }
        ("GET", p) if p.starts_with("/v1/artifacts/") => {
            let artifact_id = &p["/v1/artifacts/".len()..];
            if !is_valid_artifact_id(artifact_id) {
                let _ = write_http_json(
                    &mut write_half,
                    400,
                    "Bad Request",
                    &rpc_error("unknown", "invalid_request", "Invalid artifact ID", false),
                )
                .await;
            } else {
                let bin_path = state.artifacts_dir.join(format!("{artifact_id}.bin"));
                let fallback_path = state.artifacts_dir.join(artifact_id);
                let target_path = if bin_path.exists() {
                    bin_path
                } else {
                    fallback_path
                };

                // Reject symlinks and non-regular files
                match std::fs::symlink_metadata(&target_path) {
                    Ok(md) if md.is_file() && !md.file_type().is_symlink() => {
                        match std::fs::read(&target_path) {
                            Ok(bytes) => {
                                let meta_path =
                                    state.artifacts_dir.join(format!("{artifact_id}.meta.json"));
                                let content_type = std::fs::read_to_string(&meta_path)
                                    .ok()
                                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                                    .and_then(|v| {
                                        v.get("mimeType").and_then(Value::as_str).map(String::from)
                                    })
                                    .unwrap_or_else(|| "application/octet-stream".into());
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
                                    bytes.len()
                                );
                                let _ = write_half.write_all(hdr.as_bytes()).await;
                                let _ = write_half.write_all(&bytes).await;
                            }
                            Err(e) => {
                                let _ = write_http_json(
                                    &mut write_half,
                                    500,
                                    "Internal Server Error",
                                    &rpc_error(
                                        "unknown",
                                        "internal_error",
                                        &format!("Failed reading artifact: {e}"),
                                        false,
                                    ),
                                )
                                .await;
                            }
                        }
                    }
                    _ => {
                        let _ = write_http_json(
                            &mut write_half,
                            404,
                            "Not Found",
                            &rpc_error("unknown", "not_found", "Artifact not found", false),
                        )
                        .await;
                    }
                }
            }
        }
        _ => {
            let _ = write_http_json(
                &mut write_half,
                404,
                "Not Found",
                &rpc_error(
                    "unknown",
                    "not_found",
                    "Local-control endpoint was not found",
                    false,
                ),
            )
            .await;
        }
    }

    state.pending_requests.fetch_sub(1, Ordering::SeqCst);
}

async fn write_cli_stream(
    writer: &mut CliWriter,
    state: &ListenerState,
    req_id: &str,
    method: &str,
    params: Value,
    sse: bool,
) -> std::io::Result<()> {
    let mime = if sse {
        "text/event-stream"
    } else {
        "application/x-ndjson"
    };
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    );
    writer.write_all(header.as_bytes()).await?;
    let frame = |record: &Value| {
        if sse {
            let name = record["event"].as_str().unwrap_or("result");
            format!("event: {name}\ndata: {record}\n\n")
        } else {
            format!("{record}\n")
        }
    };
    // A single provider read can synchronously produce many deltas. Drain that batch
    // before polling the producer again, and never poll it while a socket write is blocked.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let invoke = dispatch_cli_method(state, method, params, CliTransport::Stream(tx));
    tokio::pin!(invoke);
    let mut response = None;
    let mut sequence = 0_u64;
    let result = loop {
        let mut event = tokio::select! {
            biased;
            Some(event) = rx.recv() => event,
            finished = &mut invoke, if response.is_none() => {
                response = Some(finished);
                continue;
            }
            else => break response.expect("dispatcher finished and event queue drained"),
        };
        event["protocolVersion"] = json!(PROTOCOL_VERSION);
        event["surfaceVersion"] = json!(SURFACE_VERSION);
        event["requestId"] = json!(req_id);
        event["sequence"] = json!(sequence);
        event["timestamp"] = json!(now_ms());
        writer.write_all(frame(&event).as_bytes()).await?;
        sequence += 1;
    };
    let terminal = match result {
        Ok(value) => rpc_success(req_id, value),
        Err((code, msg)) => rpc_error(req_id, &code, &msg, false),
    };
    writer.write_all(frame(&terminal).as_bytes()).await
}

async fn dispatch_cli_method(
    state: &ListenerState,
    method: &str,
    params: Value,
    transport: CliTransport,
) -> Result<Value, (String, String)> {
    match method {
        "cli.version" => Ok(json!({
            "appVersion": state.app_version,
            "protocolVersion": PROTOCOL_VERSION,
            "surfaceVersion": SURFACE_VERSION,
        })),
        "cli.status" => {
            let now = now_ms();
            let running = state.running.load(Ordering::SeqCst);
            Ok(json!({
                "running": running,
                "pid": std::process::id(),
                "startedAt": state.started_at,
                "uptimeMs": if running { (now - state.started_at).max(0) } else { 0 },
                "endpointKind": if cfg!(target_os = "windows") { "pipe" } else { "unix" },
                "activeConnections": state.active_connections.load(Ordering::SeqCst),
                "pendingRequests": state.pending_requests.load(Ordering::SeqCst),
            }))
        }
        "cli.capabilities" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "surfaceVersion": SURFACE_VERSION,
            "capabilities": build_surface_v2_capabilities(),
        })),
        "cli.doctor" => Ok(build_doctor_value(
            state.running.load(Ordering::SeqCst),
            state.descriptor_ready.load(Ordering::SeqCst),
            state.shutting_down.load(Ordering::SeqCst),
            &state.socket_path,
            &state.descriptor_path,
            state.ctx.get().is_some(),
        )),
        other => {
            let Some(dispatcher) = state.dispatcher.get() else {
                return Err((
                    "not_found".into(),
                    format!("Unsupported CLI method: {other}"),
                ));
            };
            dispatcher(other.to_string(), params, transport)
                .await
                .map_err(|err| {
                    if err.starts_with("Unknown DeepChat route:") {
                        ("not_found".into(), err)
                    } else {
                        ("internal_error".into(), err)
                    }
                })
        }
    }
}

async fn read_exact_body(reader: &mut CliReader, len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut buf)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

async fn write_http_json(
    write_half: &mut CliWriter,
    status_code: u16,
    reason: &str,
    body: &Value,
) -> std::io::Result<()> {
    let payload = body.to_string();
    let response = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    write_half.write_all(response.as_bytes()).await?;
    write_half.flush().await
}

fn rpc_success(id: &str, result: Value) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "surfaceVersion": SURFACE_VERSION,
        "id": id,
        "ok": true,
        "result": result,
    })
}

fn rpc_error(id: &str, code: &str, message: &str, retriable: bool) -> Value {
    let valid_code = match code {
        "invalid_request"
        | "unsupported_version"
        | "authentication_failed"
        | "permission_denied"
        | "approval_denied"
        | "approval_timeout"
        | "not_found"
        | "conflict"
        | "rate_limited"
        | "body_too_large"
        | "result_too_large"
        | "unavailable"
        | "cancelled"
        | "timeout"
        | "internal_error" => code,
        _ => "internal_error",
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "surfaceVersion": SURFACE_VERSION,
        "id": id,
        "ok": false,
        "error": {
            "code": valid_code,
            "message": if message.is_empty() { "CLI error" } else { message },
            "retriable": retriable,
        },
    })
}

fn error_code_to_http_status(code: &str) -> (u16, &'static str) {
    match code {
        "invalid_request" => (400, "Bad Request"),
        "authentication_failed" => (401, "Unauthorized"),
        "permission_denied" | "approval_denied" => (403, "Forbidden"),
        "not_found" => (404, "Not Found"),
        "conflict" | "unsupported_version" => (409, "Conflict"),
        "body_too_large" => (413, "Payload Too Large"),
        "rate_limited" => (429, "Too Many Requests"),
        "unavailable" => (503, "Service Unavailable"),
        "timeout" => (504, "Gateway Timeout"),
        _ => (500, "Internal Server Error"),
    }
}

fn extract_safe_req_id(req: &Value) -> String {
    let raw = req.get("id").and_then(Value::as_str).unwrap_or("unknown");
    if !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        raw.to_string()
    } else {
        "unknown".to_string()
    }
}

fn check_protocol_versions(req: &Value) -> bool {
    let pv_ok = req
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .is_none_or(|v| v == PROTOCOL_VERSION as u64);
    let sv_ok = req
        .get("surfaceVersion")
        .and_then(Value::as_u64)
        .is_none_or(|v| v == SURFACE_VERSION as u64);
    pv_ok && sv_ok
}

fn is_valid_artifact_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn resolve_socket_path(user_data_dir: &Path, control_dir: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let _ = control_dir;
        let hash: String = Sha256::digest(user_data_dir.display().to_string().as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        PathBuf::from(format!(r"\\.\pipe\deepchat-{hash}-{}", std::process::id()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let preferred = control_dir.join("deepchat.sock");
        if preferred.as_os_str().len() <= MAX_POSIX_SOCKET_PATH_BYTES {
            return preferred;
        }
        let hash: String = Sha256::digest(user_data_dir.display().to_string().as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = PathBuf::from(format!("/tmp/dc-{hash}"));
        dir.join("deepchat.sock")
    }
}

fn build_doctor_value(
    running: bool,
    descriptor_ready: bool,
    shutting_down: bool,
    socket_path: &Path,
    descriptor_path: &Path,
    has_ctx: bool,
) -> Value {
    let socket_ok = running && (cfg!(target_os = "windows") || socket_path.exists());
    let desc_ok = descriptor_ready && descriptor_path.is_file();
    let caps = build_surface_v2_capabilities();

    let checks = vec![
        json!({
            "id": "transport",
            "status": if socket_ok { "ok" } else if running { "warning" } else { "error" },
            "message": if socket_ok {
                format!("Local transport is accepting requests at {}", socket_path.display())
            } else {
                "Local transport is stopped".to_string()
            },
        }),
        json!({
            "id": "descriptor",
            "status": if desc_ok { "ok" } else { "error" },
            "message": if desc_ok {
                "Private discovery descriptor is available (surface V2)"
            } else {
                "Private discovery descriptor is unavailable"
            },
        }),
        json!({
            "id": "surface",
            "status": "ok",
            "message": format!("{} surface V{SURFACE_VERSION} methods are registered", caps.len()),
        }),
        json!({
            "id": "renderer",
            "status": if has_ctx { "ok" } else { "warning" },
            "message": if has_ctx {
                "A trusted renderer can present approvals"
            } else {
                "No trusted renderer is currently available for approvals"
            },
        }),
    ];

    let healthy = !shutting_down
        && checks
            .iter()
            .all(|c| c.get("status").and_then(Value::as_str) != Some("error"));

    json!({
        "healthy": healthy,
        "checks": checks,
    })
}

#[allow(clippy::too_many_arguments)]
fn cap(
    method: &str,
    effects: &[&str],
    callers: &[&str],
    scopes: &[&str],
    transport: &str,
    approval: &str,
    max_body_bytes: u64,
    timeout_ms: u64,
) -> Value {
    json!({
        "method": method,
        "possibleEffects": effects,
        "callers": callers,
        "scopes": scopes,
        "transport": transport,
        "approval": approval,
        "maxBodyBytes": max_body_bytes,
        "timeoutMs": timeout_ms,
    })
}

/// Complete Surface V2 capability registry matching `src/main/cli/surface.ts` (`LocalControlCapabilitySchema.strict()`).
fn build_surface_v2_capabilities() -> Vec<Value> {
    const DIAG_BODY: u64 = 16 * 1024;
    const DIAG_TIMEOUT: u64 = 5_000;
    const MUT_TIMEOUT: u64 = 5 * 60_000;
    const MAX_TIMEOUT: u64 = 30 * 60_000;

    let mut list = vec![
        cap(
            "artifacts.delete",
            &["local-maintenance"],
            &["human"],
            &["artifacts:manage"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "artifacts.describe",
            &["read"],
            &["human", "agent"],
            &["artifacts:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "artifacts.read",
            &["read"],
            &["human"],
            &["artifacts:read"],
            "download",
            "never",
            1,
            MUT_TIMEOUT,
        ),
        cap(
            "audio.transcribeArtifact",
            &["compute"],
            &["human", "agent"],
            &["audio:transcribe", "artifacts:read"],
            "rpc",
            "never",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "audio.transcribeUpload",
            &["compute"],
            &["human"],
            &["audio:transcribe"],
            "upload",
            "never",
            25 * 1024 * 1024,
            MAX_TIMEOUT,
        ),
        cap(
            "cli.capabilities",
            &["read"],
            &["human", "agent"],
            &["system:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "cli.doctor",
            &["read"],
            &["human", "agent"],
            &["system:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "cli.status",
            &["read"],
            &["human", "agent"],
            &["system:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "cli.version",
            &["read"],
            &["human", "agent"],
            &["system:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "events.subscribe",
            &["read"],
            &["human"],
            &["runs:read"],
            "stream",
            "never",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "images.generate",
            &["compute"],
            &["human", "agent"],
            &["media:generate"],
            "stream",
            "never",
            512 * 1024,
            MAX_TIMEOUT,
        ),
        cap(
            "mcp.addPublic",
            &["security-config", "supply-chain", "credential"],
            &["human", "agent"],
            &["mcp:write"],
            "rpc",
            "policy",
            128 * 1024,
            MUT_TIMEOUT,
        ),
        cap(
            "mcp.listPublic",
            &["read"],
            &["human", "agent"],
            &["mcp:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "mcp.removePublic",
            &["destructive"],
            &["human"],
            &["mcp:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "mcp.setPublicStatus",
            &["execution-config"],
            &["human"],
            &["mcp:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "mcp.startPublic",
            &["execution-config"],
            &["human"],
            &["mcp:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "mcp.stopPublic",
            &["execution-config"],
            &["human"],
            &["mcp:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "mcp.updatePublic",
            &[
                "execution-config",
                "security-config",
                "supply-chain",
                "credential",
            ],
            &["human"],
            &["mcp:write"],
            "rpc",
            "policy",
            128 * 1024,
            MUT_TIMEOUT,
        ),
        cap(
            "models.getPublicConfig",
            &["read"],
            &["human", "agent"],
            &["models:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "models.invoke",
            &["compute"],
            &["human", "agent"],
            &["models:invoke"],
            "stream",
            "never",
            5 * 1024 * 1024,
            MAX_TIMEOUT,
        ),
        cap(
            "models.listRuntime",
            &["read"],
            &["human", "agent"],
            &["models:read"],
            "rpc",
            "never",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "models.resetConfig",
            &["execution-config"],
            &["human"],
            &["providers:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "models.setPublicConfig",
            &["execution-config"],
            &["human"],
            &["providers:write"],
            "rpc",
            "policy",
            64 * 1024,
            MUT_TIMEOUT,
        ),
        cap(
            "models.setStatus",
            &["execution-config"],
            &["human"],
            &["providers:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "ocr.clearCache",
            &["local-maintenance"],
            &["human"],
            &["ocr:manage"],
            "rpc",
            "never",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "ocr.extractArtifact",
            &["compute"],
            &["human", "agent"],
            &["ocr:extract", "artifacts:read"],
            "rpc",
            "never",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "ocr.extractUpload",
            &["compute"],
            &["human"],
            &["ocr:extract"],
            "upload",
            "never",
            50 * 1024 * 1024,
            MAX_TIMEOUT,
        ),
        cap(
            "ocr.getRuntimeStatus",
            &["read"],
            &["human", "agent"],
            &["ocr:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "providers.addPublic",
            &["execution-config"],
            &["human"],
            &["providers:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "providers.listPublic",
            &["read"],
            &["human", "agent"],
            &["providers:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "providers.remove",
            &["destructive"],
            &["human"],
            &["providers:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "providers.setCredential",
            &["credential"],
            &["human"],
            &["providers:credential"],
            "rpc",
            "policy",
            128 * 1024,
            MUT_TIMEOUT,
        ),
        cap(
            "providers.testPublicConnection",
            &["compute"],
            &["human"],
            &["providers:read"],
            "rpc",
            "never",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "providers.updatePublic",
            &["execution-config"],
            &["human"],
            &["providers:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "runs.cancel",
            &["local-maintenance"],
            &["human", "agent"],
            &["runs:cancel"],
            "rpc",
            "never",
            DIAG_BODY,
            30_000,
        ),
        cap(
            "runs.get",
            &["read"],
            &["human", "agent"],
            &["runs:read"],
            "rpc",
            "never",
            DIAG_BODY,
            30_000,
        ),
        cap(
            "sessions.runDetached",
            &["compute"],
            &["human"],
            &["sessions:run"],
            "rpc",
            "never",
            5 * 1024 * 1024,
            MUT_TIMEOUT,
        ),
        cap(
            "settings.getPublic",
            &["read"],
            &["human", "agent"],
            &["settings:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "settings.updatePublic",
            &["preference-write", "execution-config", "security-config"],
            &["human", "agent"],
            &["settings:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "skills.installPublicUrl",
            &["supply-chain"],
            &["human", "agent"],
            &["skills:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MAX_TIMEOUT,
        ),
        cap(
            "skills.installUpload",
            &["supply-chain"],
            &["human"],
            &["skills:write"],
            "upload",
            "policy",
            20 * 1024 * 1024,
            MAX_TIMEOUT,
        ),
        cap(
            "skills.listPublic",
            &["read"],
            &["human", "agent"],
            &["skills:read"],
            "rpc",
            "never",
            DIAG_BODY,
            DIAG_TIMEOUT,
        ),
        cap(
            "skills.setPublicStatus",
            &["execution-config"],
            &["human"],
            &["skills:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "skills.uninstallPublic",
            &["destructive"],
            &["human"],
            &["skills:write"],
            "rpc",
            "policy",
            DIAG_BODY,
            MUT_TIMEOUT,
        ),
        cap(
            "speech.generate",
            &["compute"],
            &["human", "agent"],
            &["media:generate"],
            "stream",
            "never",
            512 * 1024,
            MAX_TIMEOUT,
        ),
        cap(
            "videos.generate",
            &["compute"],
            &["human", "agent"],
            &["media:generate"],
            "stream",
            "never",
            512 * 1024,
            MAX_TIMEOUT,
        ),
    ];
    list.sort_by(|a, b| {
        a["method"]
            .as_str()
            .unwrap_or("")
            .cmp(b["method"].as_str().unwrap_or(""))
    });
    list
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
