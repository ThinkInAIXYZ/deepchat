use crate::host_callbacks::try_handle_native_host_callback;
use crate::media_cache::default_user_data_dir;
use crate::protocol::{read_frame, write_frame, PROTOCOL_VERSION};
use crate::router::StranglerRouter;
use crate::sandbox_http::SandboxHttpServer;
use crate::secret_store::{load_or_create_master_key, run_atomic_migration};
use crate::stream_coalescer::{StreamCoalescer, COALESCE_WINDOW};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

#[cfg(unix)]
use std::os::unix::net::UnixStream;

pub type EventSink = Arc<dyn Fn(String) + Send + Sync + 'static>;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreStartOptions {
    pub node_executable: Option<String>,
    pub entry_script: Option<String>,
    pub user_data_path: Option<String>,
    pub app_path: Option<String>,
    pub resources_path: Option<String>,
    pub preview_origin: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CoreStatusSnapshot {
    pub state: String,
    pub pid: Option<u32>,
    pub socket_path: Option<String>,
    pub user_data_path: Option<String>,
    pub error: Option<String>,
}

impl CoreStatusSnapshot {
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state,
            "pid": self.pid,
            "socketPath": self.socket_path,
            "userDataPath": self.user_data_path,
            "error": self.error,
        })
    }
}

struct ActiveSession {
    child: Mutex<Option<Child>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>,
    socket_path: String,
    running: Arc<AtomicBool>,
    next_req_id: AtomicU64,
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Ok(mut writer) = self.writer.try_lock() {
            let _ = write_frame(
                &mut *writer,
                &json!({ "type": "shutdown", "reason": "nsh-supervisor-drop" }),
            );
        }
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let deadline = Instant::now() + Duration::from_secs(2);
                let mut exited = false;
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = child.try_wait() {
                        exited = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                if !exited {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

pub struct CoreSupervisor {
    session: Mutex<Option<Arc<ActiveSession>>>,
    router: Mutex<Option<Arc<StranglerRouter>>>,
    status: Mutex<CoreStatusSnapshot>,
    event_listeners: Arc<Mutex<HashMap<u64, EventSink>>>,
    host_req_listeners: Arc<Mutex<HashMap<u64, EventSink>>>,
    sandbox: Mutex<Option<SandboxHttpServer>>,
    next_listener_id: AtomicU64,
}

impl Default for CoreSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreSupervisor {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            router: Mutex::new(None),
            status: Mutex::new(CoreStatusSnapshot {
                state: "stopped".into(),
                pid: None,
                socket_path: None,
                user_data_path: None,
                error: None,
            }),
            event_listeners: Arc::new(Mutex::new(HashMap::new())),
            host_req_listeners: Arc::new(Mutex::new(HashMap::new())),
            sandbox: Mutex::new(None),
            next_listener_id: AtomicU64::new(1),
        }
    }

    pub fn ensure_sandbox(&self) -> Result<SandboxHttpServer, String> {
        let mut guard = self.sandbox.lock().map_err(|_| "sandbox lock poisoned")?;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let server = SandboxHttpServer::start()?;
        *guard = Some(server.clone());
        Ok(server)
    }

    pub fn status(&self) -> CoreStatusSnapshot {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(CoreStatusSnapshot {
                state: "failed".into(),
                pid: None,
                socket_path: None,
                user_data_path: None,
                error: Some("status lock poisoned".into()),
            })
    }

    pub fn add_event_listener(&self, listener: EventSink) -> u64 {
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.event_listeners.lock() {
            guard.insert(id, listener);
        }
        id
    }

    pub fn remove_event_listener(&self, id: u64) {
        if let Ok(mut guard) = self.event_listeners.lock() {
            guard.remove(&id);
        }
    }

    pub fn add_host_request_listener(&self, listener: EventSink) -> u64 {
        let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.host_req_listeners.lock() {
            guard.insert(id, listener);
        }
        id
    }

    pub fn remove_host_request_listener(&self, id: u64) {
        if let Ok(mut guard) = self.host_req_listeners.lock() {
            guard.remove(&id);
        }
    }

    pub fn start_blocking(&self, opts: CoreStartOptions) -> Result<Value, String> {
        {
            let guard = self.session.lock().map_err(|_| "session lock poisoned")?;
            if guard.is_some() {
                return Ok(self.status().to_json());
            }
        }

        let user_data = opts
            .user_data_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_user_data_dir);
        let app_path = resolve_app_path(opts.app_path.as_deref());
        let entry_script = resolve_entry_script(opts.entry_script.as_deref(), &app_path)?;
        let node_bin = resolve_node_executable(opts.node_executable.as_deref(), &app_path);

        self.set_status(CoreStatusSnapshot {
            state: "starting".into(),
            pid: None,
            socket_path: None,
            user_data_path: Some(user_data.display().to_string()),
            error: None,
        });

        // Best-effort automatic migration of legacy Electron safeStorage blobs before spawning Core.
        let _ = run_atomic_migration(&user_data, None);
        let (master_key, secret_backend) = load_or_create_master_key(&user_data)?;
        let secret_key_b64 = BASE64.encode(master_key);

        // Start unified Rust StorageRuntime + authenticated StorageProxy BEFORE spawning Headless Core
        // so Rust is the sole opener & writer of all SQLite/SQLCipher DBs (Wave 2 Single-Writer Rule).
        let storage = Arc::new(deepchat_storage::StorageRuntime::start(user_data.clone())?);

        let sandbox_server = self.ensure_sandbox().ok();
        let preview_origin = opts
            .preview_origin
            .or_else(|| sandbox_server.as_ref().map(|s| s.origin().to_string()));

        let mut token_bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut token_bytes);
        let auth_token = hex_encode(&token_bytes);
        let socket_path = build_socket_path(&token_bytes[..8]);

        let mut cmd = Command::new(&node_bin);
        cmd.arg(&entry_script)
            .arg("--socket")
            .arg(&socket_path)
            .arg("--user-data")
            .arg(&user_data)
            .arg("--app-path")
            .arg(&app_path)
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .arg("--watch-stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Secrets passed ONLY via env (scrubbed immediately by Headless Core on boot), NEVER argv!
            .env("DEEPCHAT_CORE_AUTH_TOKEN", &auth_token)
            .env("DEEPCHAT_HOST_SECRET_KEY", &secret_key_b64)
            .env("DEEPCHAT_HOST_SECRET_BACKEND", &secret_backend)
            .env("DEEPCHAT_STORAGE_PROXY_ADDR", storage.proxy.addr())
            .env("DEEPCHAT_STORAGE_PROXY_TOKEN", storage.proxy.token());

        if let Some(res_path) = opts.resources_path.as_deref() {
            cmd.arg("--resources-path").arg(res_path);
        }
        if let Some(origin) = preview_origin.as_deref() {
            cmd.arg("--preview-origin").arg(origin);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn headless core ({node_bin}): {e}"))?;
        let pid = child.id();

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "headless core stdout unavailable".to_string())?;
        let stderr = child.stderr.take();
        if let Some(err_stream) = stderr {
            thread::Builder::new()
                .name("deepchat-core-stderr".into())
                .spawn(move || {
                    let reader = BufReader::new(err_stream);
                    for line in reader.lines().map_while(Result::ok) {
                        eprintln!("[HeadlessCore] {line}");
                    }
                })
                .ok();
        }

        // Wait for `{"type":"ready"}` (or `{"type":"listening"}` + connect).
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Value, String>>();
        thread::Builder::new()
            .name("deepchat-core-stdout".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                let mut sent_ready = false;
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.starts_with('{') {
                        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                            if !sent_ready && parsed.get("type").and_then(Value::as_str) == Some("ready") {
                                sent_ready = true;
                                let _ = ready_tx.send(Ok(parsed));
                            }
                        }
                    }
                }
                if !sent_ready {
                    let _ = ready_tx.send(Err("headless core exited before becoming ready".into()));
                }
            })
            .map_err(|e| e.to_string())?;

        match ready_rx.recv_timeout(Duration::from_secs(25)) {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                let _ = child.kill();
                let _ = child.wait();
                self.set_failed(e.clone());
                return Err(e);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let msg = "timed out waiting for Headless Core ready notice".to_string();
                self.set_failed(msg.clone());
                return Err(msg);
            }
        }

        let (mut reader, mut writer) = connect_ipc_stream(&socket_path)?;
        write_frame(
            &mut writer,
            &json!({
                "type": "hello",
                "token": auth_token,
                "protocolVersion": PROTOCOL_VERSION,
                "clientId": "nsh-native-host",
                "windowId": 1,
                "windowKind": "main",
                "capabilities": [
                    "host_callbacks",
                    "sandbox_http",
                    "shell",
                    "dialog",
                    "database_unlock",
                    "lifecycle",
                    "infra_pty",
                    "infra_watcher",
                    "infra_search",
                    "infra_cloud_storage",
                    "infra_image",
                    "infra_ocr",
                    "storage_proxy"
                ]
            }),
        )
        .map_err(|e| format!("failed to send hello frame: {e}"))?;

        let ack = read_frame(&mut reader).map_err(|e| format!("failed to read hello_ack: {e}"))?;
        if ack.get("type").and_then(Value::as_str) != Some("hello_ack")
            || ack.get("ok").and_then(Value::as_bool) != Some(true)
        {
            let _ = child.kill();
            let msg = format!("unexpected hello_ack from Headless Core: {ack}");
            self.set_failed(msg.clone());
            return Err(msg);
        }

        let writer_arc: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(writer));
        let pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let running = Arc::new(AtomicBool::new(true));

        let session = Arc::new(ActiveSession {
            child: Mutex::new(Some(child)),
            writer: Arc::clone(&writer_arc),
            pending: Arc::clone(&pending),
            socket_path: socket_path.clone(),
            running: Arc::clone(&running),
            next_req_id: AtomicU64::new(1),
        });

        let coalescer = Arc::new(Mutex::new(StreamCoalescer::new()));

        let router_coalescer = Arc::clone(&coalescer);
        let router_listeners = Arc::clone(&self.event_listeners);
        let router = Arc::new(StranglerRouter::new(
            user_data.clone(),
            Some(master_key),
            Arc::clone(&storage),
            Arc::new(move |frame| {
                let batch = match router_coalescer.lock() {
                    Ok(mut c) => c.push(frame),
                    Err(_) => vec![frame],
                };
                dispatch_events(&router_listeners, batch);
            }),
        ));
        {
            let mut rguard = self.router.lock().map_err(|_| "router lock poisoned")?;
            *rguard = Some(Arc::clone(&router));
        }

        let infra_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("deepchat-infra-rpc")
                .build()
                .map_err(|e| format!("failed to build infra runtime: {e}"))?,
        );
        let reader_infra = router.infra();
        let reader_infra_rt = Arc::clone(&infra_rt);

        // Background flusher ensuring <=16ms coalescing latency even when stream pauses.
        let flusher_running = Arc::clone(&running);
        let flusher_coalescer = Arc::clone(&coalescer);
        let flusher_listeners = Arc::clone(&self.event_listeners);
        thread::Builder::new()
            .name("deepchat-coalescer-flush".into())
            .spawn(move || {
                while flusher_running.load(Ordering::SeqCst) {
                    thread::sleep(COALESCE_WINDOW);
                    let batch = {
                        match flusher_coalescer.lock() {
                            Ok(mut c) => c.flush_if_due(),
                            Err(_) => Vec::new(),
                        }
                    };
                    dispatch_events(&flusher_listeners, batch);
                }
            })
            .ok();

        // Background IPC reader loop.
        let reader_running = Arc::clone(&running);
        let reader_writer = Arc::clone(&writer_arc);
        let reader_pending = Arc::clone(&pending);
        let reader_coalescer = Arc::clone(&coalescer);
        let reader_event_listeners = Arc::clone(&self.event_listeners);
        let reader_host_listeners = Arc::clone(&self.host_req_listeners);
        let reader_sandbox = sandbox_server.clone();

        thread::Builder::new()
            .name("deepchat-ipc-reader".into())
            .spawn(move || {
                while reader_running.load(Ordering::SeqCst) {
                    let frame = match read_frame(&mut reader) {
                        Ok(f) => f,
                        Err(_) => break,
                    };
                    let frame_type = frame.get("type").and_then(Value::as_str).unwrap_or("");
                    match frame_type {
                        "res" => {
                            if let Some(id) = frame.get("id").and_then(Value::as_str) {
                                let tx = reader_pending.lock().ok().and_then(|mut m| m.remove(id));
                                if let Some(tx) = tx {
                                    if frame.get("ok").and_then(Value::as_bool) == Some(true) {
                                        let _ = tx.send(Ok(frame.get("output").cloned().unwrap_or(Value::Null)));
                                    } else {
                                        let msg = frame
                                            .get("error")
                                            .and_then(|e| e.get("message"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("Route failed")
                                            .to_string();
                                        let _ = tx.send(Err(msg));
                                    }
                                }
                            }
                        }
                        "event" => {
                            let batch = match reader_coalescer.lock() {
                                Ok(mut c) => c.push(frame),
                                Err(_) => vec![frame],
                            };
                            dispatch_events(&reader_event_listeners, batch);
                        }
                        "ping" => {
                            let ts = frame.get("ts").and_then(Value::as_i64).unwrap_or(0);
                            if let Ok(mut w) = reader_writer.lock() {
                                let _ = write_frame(&mut *w, &json!({ "type": "pong", "ts": ts }));
                            }
                        }
                        "host_req" => {
                            let id = frame
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let method = frame
                                .get("method")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let params = frame.get("params").cloned().unwrap_or(Value::Null);
                            if method.starts_with("pty.")
                                || method.starts_with("watcher.")
                                || method.starts_with("search.")
                                || method.starts_with("cloudStorage.")
                                || method.starts_with("image.")
                                || method.starts_with("ocr.")
                            {
                                let writer_clone = Arc::clone(&reader_writer);
                                let infra_clone = Arc::clone(&reader_infra);
                                reader_infra_rt.spawn(async move {
                                    let res = infra_clone
                                        .handle_host_request(&method, &params)
                                        .await
                                        .unwrap_or_else(|| Err(format!("unhandled infra method {method}")));
                                    let reply = match res {
                                        Ok(result) => json!({
                                            "type": "host_res",
                                            "id": id,
                                            "ok": true,
                                            "result": result
                                        }),
                                        Err(message) => json!({
                                            "type": "host_res",
                                            "id": id,
                                            "ok": false,
                                            "error": { "code": "HOST_INFRA_ERROR", "message": message }
                                        }),
                                    };
                                    if let Ok(mut w) = writer_clone.lock() {
                                        let _ = write_frame(&mut *w, &reply);
                                    }
                                });
                            } else if method.starts_with("dialog.") {
                                let writer_clone = Arc::clone(&reader_writer);
                                thread::Builder::new()
                                    .name("deepchat-native-dialog".into())
                                    .spawn(move || {
                                        if let Some(res) =
                                            try_handle_native_host_callback(&method, &params, None)
                                        {
                                            let reply = match res {
                                                Ok(result) => json!({
                                                    "type": "host_res",
                                                    "id": id,
                                                    "ok": true,
                                                    "result": result
                                                }),
                                                Err(message) => json!({
                                                    "type": "host_res",
                                                    "id": id,
                                                    "ok": false,
                                                    "error": { "code": "HOST_CALLBACK_ERROR", "message": message }
                                                }),
                                            };
                                            if let Ok(mut w) = writer_clone.lock() {
                                                let _ = write_frame(&mut *w, &reply);
                                            }
                                        }
                                    })
                                    .ok();
                            } else if let Some(res) = try_handle_native_host_callback(
                                &method,
                                &params,
                                reader_sandbox.as_ref(),
                            ) {
                                let reply = match res {
                                    Ok(result) => json!({
                                        "type": "host_res",
                                        "id": id,
                                        "ok": true,
                                        "result": result
                                    }),
                                    Err(message) => json!({
                                        "type": "host_res",
                                        "id": id,
                                        "ok": false,
                                        "error": { "code": "HOST_CALLBACK_ERROR", "message": message }
                                    }),
                                };
                                if let Ok(mut w) = reader_writer.lock() {
                                    let _ = write_frame(&mut *w, &reply);
                                }
                            } else {
                                let serialized = frame.to_string();
                                let listeners: Vec<EventSink> = reader_host_listeners
                                    .lock()
                                    .map(|m| m.values().cloned().collect())
                                    .unwrap_or_default();
                                if listeners.is_empty() {
                                    if let Ok(mut w) = reader_writer.lock() {
                                        let _ = write_frame(
                                            &mut *w,
                                            &json!({
                                                "type": "host_res",
                                                "id": id,
                                                "ok": false,
                                                "error": {
                                                    "code": "NO_HOST_HANDLER",
                                                    "message": format!("No handler registered for host callback {method}")
                                                }
                                            }),
                                        );
                                    }
                                } else {
                                    for listener in listeners {
                                        listener(serialized.clone());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                reader_running.store(false, Ordering::SeqCst);
                if let Ok(mut map) = reader_pending.lock() {
                    for (_, tx) in map.drain() {
                        let _ = tx.send(Err("Headless Core IPC connection closed".into()));
                    }
                }
            })
            .ok();

        {
            let mut guard = self.session.lock().map_err(|_| "session lock poisoned")?;
            *guard = Some(session);
        }

        let snap = CoreStatusSnapshot {
            state: "ready".into(),
            pid: Some(pid),
            socket_path: Some(socket_path),
            user_data_path: Some(user_data.display().to_string()),
            error: None,
        };
        self.set_status(snap.clone());
        Ok(snap.to_json())
    }

    pub async fn invoke(
        &self,
        route: String,
        input_json: String,
        window_id: Option<i32>,
    ) -> Result<String, String> {
        let input: Value = if input_json.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&input_json).map_err(|e| format!("invalid input JSON: {e}"))?
        };
        let eff_window_id = window_id.unwrap_or(1);

        let router = self.router.lock().ok().and_then(|g| g.clone());
        if let Some(router) = router {
            if let Some(result) = router
                .try_handle(&route, &input, eff_window_id, |sub_route, sub_input| async move {
                    self.invoke_node_value(sub_route, sub_input, eff_window_id)
                        .await
                })
                .await
            {
                let value = result?;
                return serde_json::to_string(&value).map_err(|e| e.to_string());
            }
        }

        let value = self.invoke_node_value(route, input, eff_window_id).await?;
        serde_json::to_string(&value).map_err(|e| e.to_string())
    }

    async fn invoke_node_value(
        &self,
        route: String,
        input: Value,
        window_id: i32,
    ) -> Result<Value, String> {
        let session = {
            let guard = self.session.lock().map_err(|_| "session lock poisoned")?;
            guard
                .clone()
                .ok_or_else(|| "Headless Core is not started".to_string())?
        };

        let id = format!(
            "nsh-{}",
            session.next_req_id.fetch_add(1, Ordering::SeqCst)
        );
        let (tx, rx) = oneshot::channel();
        {
            let mut map = session
                .pending
                .lock()
                .map_err(|_| "pending map lock poisoned")?;
            map.insert(id.clone(), tx);
        }

        let frame = json!({
            "type": "req",
            "id": id,
            "route": route,
            "input": input,
            "windowId": window_id
        });

        let write_result = {
            let mut writer = session
                .writer
                .lock()
                .map_err(|_| "writer lock poisoned")?;
            write_frame(&mut *writer, &frame)
        };
        if let Err(err) = write_result {
            if let Ok(mut map) = session.pending.lock() {
                map.remove(&id);
            }
            return Err(format!("failed to write RPC frame: {err}"));
        }

        rx.await
            .map_err(|_| "Headless Core RPC channel dropped".to_string())?
    }

    pub fn reply_host_request(
        &self,
        id: String,
        ok: bool,
        payload_json: String,
    ) -> Result<(), String> {
        let session = {
            let guard = self.session.lock().map_err(|_| "session lock poisoned")?;
            guard
                .clone()
                .ok_or_else(|| "Headless Core is not started".to_string())?
        };
        let frame = if ok {
            let result: Value = serde_json::from_str(&payload_json).unwrap_or(Value::Null);
            json!({ "type": "host_res", "id": id, "ok": true, "result": result })
        } else {
            json!({
                "type": "host_res",
                "id": id,
                "ok": false,
                "error": { "code": "HOST_UI_ERROR", "message": payload_json }
            })
        };
        let mut writer = session
            .writer
            .lock()
            .map_err(|_| "writer lock poisoned")?;
        write_frame(&mut *writer, &frame).map_err(|e| e.to_string())
    }

    pub fn send_power_event(&self, event: String) -> Result<(), String> {
        let session = {
            let guard = self.session.lock().map_err(|_| "session lock poisoned")?;
            guard
                .clone()
                .ok_or_else(|| "Headless Core is not started".to_string())?
        };
        let mut writer = session
            .writer
            .lock()
            .map_err(|_| "writer lock poisoned")?;
        write_frame(&mut *writer, &json!({ "type": "power", "event": event }))
            .map_err(|e| e.to_string())
    }

    pub fn shutdown_blocking(&self) -> Result<(), String> {
        if let Ok(mut rguard) = self.router.lock() {
            if let Some(router) = rguard.take() {
                router.shutdown();
            }
        }
        let session = {
            let mut guard = self.session.lock().map_err(|_| "session lock poisoned")?;
            guard.take()
        };
        let Some(session) = session else {
            return Ok(());
        };
        if let Ok(mut writer) = session.writer.lock() {
            let _ = write_frame(
                &mut *writer,
                &json!({ "type": "shutdown", "reason": "nsh-host-shutdown" }),
            );
        }
        session.running.store(false, Ordering::SeqCst);

        let deadline = Instant::now() + Duration::from_secs(10);
        if let Ok(mut guard) = session.child.lock() {
            if let Some(mut child) = guard.take() {
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&session.socket_path);
        }
        self.set_status(CoreStatusSnapshot {
            state: "stopped".into(),
            pid: None,
            socket_path: None,
            user_data_path: self.status().user_data_path,
            error: None,
        });
        Ok(())
    }

    fn set_status(&self, snap: CoreStatusSnapshot) {
        if let Ok(mut guard) = self.status.lock() {
            *guard = snap;
        }
    }

    fn set_failed(&self, error: String) {
        let mut snap = self.status();
        snap.state = "failed".into();
        snap.error = Some(error);
        self.set_status(snap);
    }
}

fn dispatch_events(listeners: &Arc<Mutex<HashMap<u64, EventSink>>>, batch: Vec<Value>) {
    if batch.is_empty() {
        return;
    }
    let callbacks: Vec<EventSink> = listeners
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    if callbacks.is_empty() {
        return;
    }
    for event in batch {
        let serialized = event.to_string();
        for cb in &callbacks {
            cb(serialized.clone());
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn build_socket_path(nonce: &[u8]) -> String {
    let id = hex_encode(nonce);
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\deepchat-core-{}-{}", std::process::id(), id)
    }
    #[cfg(not(windows))]
    {
        let dir = std::env::temp_dir().join(format!("deepchat-nsh-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        dir.join(format!("core-{id}.sock")).display().to_string()
    }
}

fn resolve_app_path(explicit: Option<&str>) -> PathBuf {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(p);
    }
    if let Ok(env_p) = std::env::var("DEEPCHAT_APP_PATH") {
        if !env_p.trim().is_empty() {
            return PathBuf::from(env_p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Packaged macOS .app layout: Contents/MacOS/DeepChat -> Contents/Resources/core
            if let Some(contents_dir) = exe_dir.parent() {
                let mac_core = contents_dir.join("Resources").join("core");
                if mac_core.join("headless").join("index.js").exists() {
                    return mac_core;
                }
            }
            // Packaged Windows/Linux layout: <dir>/DeepChat -> <dir>/core
            let sibling_core = exe_dir.join("core");
            if sibling_core.join("headless").join("index.js").exists() {
                return sibling_core;
            }
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("out").join("headless").join("index.js").exists() {
        return cwd;
    }
    if let Some(parent) = cwd.parent().and_then(Path::parent) {
        if parent.join("out").join("headless").join("index.js").exists() {
            return parent.to_path_buf();
        }
    }
    cwd
}

fn resolve_entry_script(explicit: Option<&str>, app_path: &Path) -> Result<PathBuf, String> {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        return Ok(PathBuf::from(p));
    }
    if let Ok(env_p) = std::env::var("DEEPCHAT_HEADLESS_ENTRY") {
        if !env_p.trim().is_empty() {
            return Ok(PathBuf::from(env_p));
        }
    }
    let candidates = [
        app_path.join("out").join("headless").join("index.js"),
        app_path.join("headless").join("index.js"),
    ];
    for c in &candidates {
        if c.exists() {
            return Ok(c.clone());
        }
    }
    Err(format!(
        "Headless Core bundle not found (checked {:?}); run `pnpm run build:headless` first",
        candidates
    ))
}

fn resolve_node_executable(explicit: Option<&str>, app_path: &Path) -> String {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        return p.to_string();
    }
    if let Ok(env_p) = std::env::var("DEEPCHAT_NODE_BIN") {
        if !env_p.trim().is_empty() {
            return env_p;
        }
    }
    let bundled = if cfg!(windows) {
        app_path.join("runtime").join("node").join("node.exe")
    } else {
        app_path
            .join("runtime")
            .join("node")
            .join("bin")
            .join("node")
    };
    if bundled.exists() {
        return bundled.display().to_string();
    }
    "node".to_string()
}

#[cfg(unix)]
fn connect_ipc_stream(
    socket_path: &str,
) -> Result<(Box<dyn std::io::Read + Send>, Box<dyn Write + Send>), String> {
    let stream = UnixStream::connect(socket_path)
        .map_err(|e| format!("failed to connect Unix socket {socket_path}: {e}"))?;
    let reader = stream.try_clone().map_err(|e| e.to_string())?;
    Ok((Box::new(reader), Box::new(stream)))
}

#[cfg(windows)]
fn connect_ipc_stream(
    pipe_path: &str,
) -> Result<(Box<dyn std::io::Read + Send>, Box<dyn Write + Send>), String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe_path)
        .map_err(|e| format!("failed to open Windows named pipe {pipe_path}: {e}"))?;
    let reader = file.try_clone().map_err(|e| e.to_string())?;
    Ok((Box::new(reader), Box::new(file)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_handshake_and_rpc_against_bundled_headless_core() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let entry = repo_root.join("out").join("headless").join("index.js");
        if !entry.exists() {
            return;
        }
        unsafe { std::env::set_var("DEEPCHAT_DISABLE_OS_KEYCHAIN", "1") };
        let tmp = tempfile::tempdir().unwrap();
        let sup = CoreSupervisor::new();
        let started = sup
            .start_blocking(CoreStartOptions {
                app_path: Some(repo_root.display().to_string()),
                entry_script: Some(entry.display().to_string()),
                user_data_path: Some(tmp.path().display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(started["state"], "ready");

        let version_json = sup
            .invoke("device.getAppVersion".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        let version: Value = serde_json::from_str(&version_json).unwrap();
        assert!(version["version"].as_str().unwrap().len() > 0);

        let sessions_json = sup
            .invoke("sessions.listLightweight".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        let sessions: Value = serde_json::from_str(&sessions_json).unwrap();
        assert!(sessions["items"].is_array());

        // M11 Strangler Router verification: terminal, workspace search/watch, and OCR handled natively in Rust
        let ocr_json = sup
            .invoke("ocr.getRuntimeStatus".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        let ocr: Value = serde_json::from_str(&ocr_json).unwrap();
        assert!(ocr["availability"].is_object());
        assert!(ocr["process"]["nodeVersion"].is_null());

        let search_dir = tmp.path().join("ws-search");
        std::fs::create_dir_all(&search_dir).unwrap();
        std::fs::write(search_dir.join("hello_m11.ts"), "export const m11 = true\n").unwrap();
        let search_json = sup
            .invoke(
                "workspace.searchFiles".into(),
                json!({ "workspacePath": search_dir.display().to_string(), "query": "hello_m11" }).to_string(),
                Some(1),
            )
            .await
            .unwrap();
        let search: Value = serde_json::from_str(&search_json).unwrap();
        assert_eq!(search["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(search["nodes"][0]["name"], "hello_m11.ts");

        let term_json = sup
            .invoke(
                "terminal.attach".into(),
                json!({
                    "sessionId": "m11-live-test",
                    "draftWorkdir": search_dir.display().to_string(),
                    "cols": 80,
                    "rows": 24
                })
                .to_string(),
                Some(1),
            )
            .await
            .unwrap();
        let term: Value = serde_json::from_str(&term_json).unwrap();
        let tid = term["terminalId"].as_str().unwrap().to_string();
        assert_eq!(term["status"], "running");
        let resize_json = sup
            .invoke(
                "terminal.resize".into(),
                json!({ "terminalId": tid, "cols": 100, "rows": 30 }).to_string(),
                Some(1),
            )
            .await
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&resize_json).unwrap()["resized"], true);
        let kill_json = sup
            .invoke(
                "terminal.kill".into(),
                json!({ "terminalId": tid }).to_string(),
                Some(1),
            )
            .await
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&kill_json).unwrap()["killed"], true);

        // M12 Strangler Router + StorageProxy verification
        let db_sec_json = sup
            .invoke("databaseSecurity.getStatus".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        let db_sec: Value = serde_json::from_str(&db_sec_json).unwrap();
        assert_eq!(db_sec["status"]["cipher"], "sqlcipher");

        // M13 Wave 3 Strangler Router verification (OAuth, Knowledge, Memory Health, SyncHost, Files)
        let oauth_json = sup
            .invoke("oauth.chatgpt.getStatus".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        let oauth_val: Value = serde_json::from_str(&oauth_json).unwrap();
        assert_eq!(oauth_val["status"]["state"], "signed-out");

        let health_json = sup
            .invoke("memory.getHealth".into(), json!({ "agentId": "deepchat" }).to_string(), Some(1))
            .await
            .unwrap();
        let health_val: Value = serde_json::from_str(&health_json).unwrap();
        assert_eq!(health_val["health"]["contentFree"], true);

        let kb_json = sup
            .invoke("knowledge.isSupported".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&kb_json).unwrap()["supported"], true);

        let svg_json = sup
            .invoke(
                "device.sanitizeSvg".into(),
                json!({ "svgContent": "<svg onclick=\"x()\"><script>bad()</script><rect/></svg>" }).to_string(),
                Some(1),
            )
            .await
            .unwrap();
        let svg_val: Value = serde_json::from_str(&svg_json).unwrap();
        assert!(!svg_val["content"].as_str().unwrap().contains("script"));

        // M14 Wave 4 Strangler Router verification (Cron, CLI, Toolchains, Plugins, Skills, Remote, ACP)
        let cron_json = sup
            .invoke(
                "cronJobs.validateSchedule".into(),
                json!({ "cronExpr": "*/15 * * * *", "timezone": "UTC" }).to_string(),
                Some(1),
            )
            .await
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&cron_json).unwrap()["valid"], true);

        let cli_ver_json = sup
            .invoke("cli.version".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&cli_ver_json).unwrap()["protocolVersion"], 1);

        let plugins_json = sup
            .invoke("plugins.list".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        assert!(serde_json::from_str::<Value>(&plugins_json).unwrap()["plugins"].is_array());

        let remote_json = sup
            .invoke("remoteControl.listChannels".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        assert!(serde_json::from_str::<Value>(&remote_json).unwrap()["channels"].as_array().unwrap().len() >= 4);

        let tc_json = sup
            .invoke("toolchains.getStatus".into(), "{}".into(), Some(1))
            .await
            .unwrap();
        assert!(serde_json::from_str::<Value>(&tc_json).unwrap()["node"].is_object());

        sup.shutdown_blocking().unwrap();
        assert_eq!(sup.status().state, "stopped");
    }
}
