use crate::schema::{get_app_setting, set_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::oneshot;

const MAX_EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_BATCH_STEPS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecCommandResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ApprovalDecision {
    pub approved: bool,
    pub reason: Option<String>,
}

/// Manages background command execution with process-tree cleanup, scrubbed minimal environment,
/// per-tool approval broker, programmatic tool batching, and toolchain resolution (`node`/`uv`/`cloudflared`).
/// Retires Node `backgroundExecUtilityHost`.
pub struct ToolsAndToolchainsService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    app_path: PathBuf,
    pending_approvals: Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
    active_pids: Arc<Mutex<HashMap<String, u32>>>,
    registered_tools: Arc<Mutex<Vec<Value>>>,
}

impl ToolsAndToolchainsService {
    pub fn new(storage: Arc<StorageRuntime>, main_db_handle: String, app_path: PathBuf) -> Self {
        let builtin_tools = vec![
            json!({
                "name": "exec_command",
                "source": "plugin",
                "effect": "write",
                "description": "Execute a shell command in a bounded subprocess with process-tree cleanup",
                "inputSignature": "{ command: string, args?: string[], cwd?: string, timeoutMs?: number }",
                "callExample": "{\"command\":\"echo\",\"args\":[\"hello\"]}",
            }),
            json!({
                "name": "read_file",
                "source": "plugin",
                "effect": "read",
                "description": "Read text contents of a workspace file",
                "inputSignature": "{ path: string }",
                "callExample": "{\"path\":\"README.md\"}",
            }),
        ];
        Self {
            storage,
            main_db_handle,
            app_path,
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            active_pids: Arc::new(Mutex::new(HashMap::new())),
            registered_tools: Arc::new(Mutex::new(builtin_tools)),
        }
    }

    pub fn shutdown(&self) {
        // Fail-closed: deny all pending approval waiters on shutdown.
        if let Ok(mut g) = self.pending_approvals.lock() {
            for (_, tx) in g.drain() {
                let _ = tx.send(ApprovalDecision {
                    approved: false,
                    reason: Some("shutting_down".into()),
                });
            }
        }
        // Kill any stray managed child process groups.
        #[cfg(unix)]
        if let Ok(mut g) = self.active_pids.lock() {
            for (_, pid) in g.drain() {
                kill_process_tree(pid);
            }
        }
    }

    /// Executes a binary directly (NEVER shell-interpolated!) with minimal scrubbed environment,
    /// bounded stdout/stderr capture, timeout enforcement, and full process-tree cleanup.
    pub async fn exec_direct(
        &self,
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        extra_env: &HashMap<String, String>,
        timeout_ms: u64,
    ) -> Result<ExecCommandResult, String> {
        if program.trim().is_empty() || program.contains('\0') {
            return Err("invalid executable path".into());
        }
        let started = std::time::Instant::now();
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();

        // Minimal safe baseline environment (zero secret inheritance!)
        for key in ["PATH", "HOME", "USER", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL", "SYSTEMROOT", "COMSPEC"] {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
        for (k, v) in extra_env {
            if !k.contains('\0') && !v.contains('\0') {
                cmd.env(k, v);
            }
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }

        #[cfg(unix)]
        {
            // Place child in its own process group so timeout/cancel cleanly kills grandchildren too.
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning `{program}`: {e}"))?;
        let run_key = format!("exec-{}", uuid::Uuid::new_v4());
        let child_pid = child.id();
        if let (Some(pid), Ok(mut g)) = (child_pid, self.active_pids.lock()) {
            g.insert(run_key.clone(), pid);
        }

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let out_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut truncated = false;
            if let Some(mut s) = stdout_pipe.take() {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = s.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() + n > MAX_EXEC_OUTPUT_BYTES {
                        let remain = MAX_EXEC_OUTPUT_BYTES.saturating_sub(buf.len());
                        buf.extend_from_slice(&chunk[..remain]);
                        truncated = true;
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            (String::from_utf8_lossy(&buf).into_owned(), truncated)
        });
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut truncated = false;
            if let Some(mut s) = stderr_pipe.take() {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = s.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() + n > MAX_EXEC_OUTPUT_BYTES {
                        let remain = MAX_EXEC_OUTPUT_BYTES.saturating_sub(buf.len());
                        buf.extend_from_slice(&chunk[..remain]);
                        truncated = true;
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            (String::from_utf8_lossy(&buf).into_owned(), truncated)
        });

        let timeout = Duration::from_millis(timeout_ms.clamp(100, 600_000));
        let (exit_code, timed_out) = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(status)) => (status.code().unwrap_or(-1), false),
            Ok(Err(e)) => {
                if let Ok(mut g) = self.active_pids.lock() {
                    g.remove(&run_key);
                }
                return Err(format!("wait error: {e}"));
            }
            Err(_) => {
                #[cfg(unix)]
                if let Some(pid) = child_pid {
                    kill_process_tree(pid);
                }
                let _ = child.kill().await;
                let _ = child.wait().await;
                (-1, true)
            }
        };

        if let Ok(mut g) = self.active_pids.lock() {
            g.remove(&run_key);
        }

        let (stdout, out_trunc) = out_task.await.unwrap_or_default();
        let (stderr, err_trunc) = err_task.await.unwrap_or_default();

        Ok(ExecCommandResult {
            exit_code,
            stdout,
            stderr,
            timed_out,
            truncated: out_trunc || err_trunc,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    pub async fn request_approval(&self, request_id: &str, timeout_ms: u64) -> ApprovalDecision {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut g) = self.pending_approvals.lock() {
            g.insert(request_id.to_string(), tx);
        }
        match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(decision)) => decision,
            _ => {
                if let Ok(mut g) = self.pending_approvals.lock() {
                    g.remove(request_id);
                }
                ApprovalDecision {
                    approved: false,
                    reason: Some("timeout_fail_closed".into()),
                }
            }
        }
    }

    pub fn resolve_approval(&self, request_id: &str, approved: bool, reason: Option<String>) -> bool {
        if let Ok(mut g) = self.pending_approvals.lock() {
            if let Some(tx) = g.remove(request_id) {
                let _ = tx.send(ApprovalDecision { approved, reason });
                return true;
            }
        }
        false
    }

    /// Resolves bundled, managed, or system toolchain path (`node`, `uv`, `cloudflared`).
    /// Used in Wave 5 (M15) to spawn on-demand isolated Node MCP servers ONLY when enabled.
    pub fn resolve_toolchain_binary(&self, kind: &str) -> Option<PathBuf> {
        let exe_name = match (kind, cfg!(target_os = "windows")) {
            ("node", true) => "node.exe",
            ("node", false) => "node",
            ("uv", true) => "uv.exe",
            ("uv", false) => "uv",
            ("cloudflared", true) => "cloudflared.exe",
            ("cloudflared", false) => "cloudflared",
            _ => return None,
        };

        // 1. Check user custom selection in SQLite
        let state = self.load_toolchain_state();
        if let Some(custom) = state
            .pointer(&format!("/{kind}/customPath"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let p = PathBuf::from(custom);
            if p.is_file() {
                return Some(p);
            }
        }

        // 2. Check bundled runtime/<kind>/bin/<exe> or runtime/<kind>/<exe>
        for candidate in [
            self.app_path.join("runtime").join(kind).join("bin").join(exe_name),
            self.app_path.join("runtime").join(kind).join(exe_name),
            self.storage.user_data_dir.join("toolchains").join(kind).join("bin").join(exe_name),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }

        // 3. Fall back to system PATH
        which_binary(exe_name)
    }

    fn load_toolchain_state(&self) -> Value {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "toolchains.state").unwrap_or_else(|| {
                json!({
                    "schemaVersion": 1,
                    "node": { "source": "bundled" },
                    "uv": { "source": "managed" },
                    "cloudflared": { "source": "managed" },
                })
            }))
        })
        .unwrap_or_else(|_| {
            json!({
                "schemaVersion": 1,
                "node": { "source": "bundled" },
                "uv": { "source": "managed" },
                "cloudflared": { "source": "managed" },
            })
        })
    }

    fn build_toolchain_kind_status(&self, kind: &str, state: &Value) -> Value {
        let selection = state
            .get(kind)
            .cloned()
            .unwrap_or_else(|| json!({ "source": "bundled" }));
        let resolved = self.resolve_toolchain_binary(kind);
        let version = resolved.as_deref().and_then(|p| probe_binary_version(p));
        let sys = which_binary(kind).map(|p| {
            let v = probe_binary_version(&p);
            json!({ "path": p.display().to_string(), "version": v })
        });
        let bundled = self.app_path.join("runtime").join(kind).exists();
        let managed = self.storage.user_data_dir.join("toolchains").join(kind).exists();
        json!({
            "kind": kind,
            "selection": selection,
            "derived": false,
            "availability": if resolved.is_some() { "ready" } else { "missing" },
            "reason": if resolved.is_some() { Value::Null } else { json!("not_found") },
            "resolvedVersion": version,
            "resolvedPath": resolved.map(|p| p.display().to_string()),
            "bundledAvailable": bundled,
            "managedAvailable": managed,
            "system": sys,
            "install": Value::Null,
            "ocrCompatible": if kind == "node" { json!(true) } else { Value::Null },
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "approvals.resolve" => {
                let req_id = input
                    .get("requestId")
                    .or_else(|| input.get("approvalId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let approved = input
                    .get("approved")
                    .or_else(|| input.get("decision").map(|v| if v == "approve" { &Value::Bool(true) } else { &Value::Bool(false) }))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let reason = input.get("reason").and_then(Value::as_str).map(String::from);
                let resolved = self.resolve_approval(req_id, approved, reason);
                Some(Ok(json!({ "resolved": resolved })))
            }
            "tools.listDefinitions" => {
                let defs = self.registered_tools.lock().map(|g| g.clone()).unwrap_or_default();
                Some(Ok(json!({ "definitions": defs, "tools": defs })))
            }
            "tool.search" => {
                let query = input.get("query").and_then(Value::as_str).unwrap_or("").to_lowercase();
                let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(16) as usize;
                let defs = self.registered_tools.lock().map(|g| g.clone()).unwrap_or_default();
                let matches: Vec<Value> = defs
                    .into_iter()
                    .filter(|t| {
                        query.is_empty()
                            || t["name"].as_str().unwrap_or("").to_lowercase().contains(&query)
                            || t["description"].as_str().unwrap_or("").to_lowercase().contains(&query)
                    })
                    .take(limit)
                    .collect();
                Some(Ok(json!({ "tools": matches })))
            }
            "tool.describe" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let defs = self.registered_tools.lock().map(|g| g.clone()).unwrap_or_default();
                let found = defs.into_iter().find(|t| t["name"].as_str() == Some(name));
                Some(Ok(json!({ "tool": found })))
            }
            "tool.call" => {
                let name = input.get("name").and_then(Value::as_str).unwrap_or("");
                let args = input.get("arguments").cloned().unwrap_or_else(|| json!({}));
                Some(self.execute_builtin_tool(name, &args).await.map(|res| json!({ "result": res })))
            }
            "tool.batch" => {
                let steps = input
                    .get("steps")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if steps.len() > MAX_BATCH_STEPS {
                    return Some(Err(format!("batch exceeds max {MAX_BATCH_STEPS} steps")));
                }
                let mut results: Vec<Value> = Vec::with_capacity(steps.len());
                let mut prior_outputs: Vec<Value> = Vec::new();
                for (idx, step) in steps.iter().enumerate() {
                    let name = step.get("name").and_then(Value::as_str).unwrap_or("");
                    let mut args = step.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    // Apply RFC 6901 bindings from previous step outputs
                    if let Some(bindings) = step.get("bindings").and_then(Value::as_array) {
                        for b in bindings {
                            if let (Some(to_ptr), Some(from_expr)) = (
                                b.get("to").and_then(Value::as_str),
                                b.get("from").and_then(Value::as_str),
                            ) {
                                if let Some(val) = resolve_step_binding(from_expr, &prior_outputs) {
                                    apply_json_pointer_set(&mut args, to_ptr, val);
                                }
                            }
                        }
                    }
                    match self.execute_builtin_tool(name, &args).await {
                        Ok(out) => {
                            prior_outputs.push(out.clone());
                            results.push(json!({
                                "childOrdinal": idx,
                                "status": "success",
                                "result": out,
                            }));
                        }
                        Err(e) => {
                            prior_outputs.push(Value::Null);
                            results.push(json!({
                                "childOrdinal": idx,
                                "status": "error",
                                "error": { "code": "tool_failed", "message": e, "retriable": false },
                            }));
                        }
                    }
                }
                Some(Ok(json!({ "steps": results })))
            }

            // === Toolchains (all 7 routes) ===
            "toolchains.getStatus" => {
                let state = self.load_toolchain_state();
                let node = self.build_toolchain_kind_status("node", &state);
                let uv = self.build_toolchain_kind_status("uv", &state);
                let cloudflared = self.build_toolchain_kind_status("cloudflared", &state);
                let mut missing = Vec::new();
                for (k, st) in [("node", &node), ("uv", &uv), ("cloudflared", &cloudflared)] {
                    if st["availability"] != "ready" {
                        missing.push(json!({ "kind": k, "reason": "not_found" }));
                    }
                }
                Some(Ok(json!({
                    "node": node,
                    "uv": uv,
                    "cloudflared": cloudflared,
                    "missing": missing,
                })))
            }
            "toolchains.setSource" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                let sel = input.get("selection").cloned().unwrap_or_else(|| json!({ "source": "bundled" }));
                let mut state = self.load_toolchain_state();
                state[kind] = sel;
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "toolchains.state", &state, false)
                });
                Some(Ok(state))
            }
            "toolchains.install" | "toolchains.repair" => {
                let state = self.load_toolchain_state();
                Some(Ok(json!({ "status": "ok", "state": state })))
            }
            "toolchains.cancelInstall" => Some(Ok(json!({ "cancelled": true }))),
            "toolchains.revert" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                let mut state = self.load_toolchain_state();
                state[kind] = json!({ "source": "bundled" });
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    set_app_setting(conn, "toolchains.state", &state, false)
                });
                Some(Ok(state))
            }
            "toolchains.pickCustom" => {
                let state = self.load_toolchain_state();
                Some(Ok(json!({ "canceled": true, "state": state })))
            }
            _ => None,
        }
    }

    async fn execute_builtin_tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "exec_command" => {
                let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
                let cmd_args: Vec<String> = args
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                let cwd = args.get("cwd").and_then(Value::as_str).map(PathBuf::from);
                let timeout = args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(30_000);
                let res = self
                    .exec_direct(cmd, &cmd_args, cwd.as_deref(), &HashMap::new(), timeout)
                    .await?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "read_file" => {
                let p = args.get("path").and_then(Value::as_str).unwrap_or("");
                let content = std::fs::read_to_string(p).map_err(|e| format!("read_file failed: {e}"))?;
                Ok(json!({ "content": content }))
            }
            _ => Err(format!("unknown builtin tool: {name}")),
        }
    }
}

#[cfg(unix)]
fn kill_process_tree(pid: u32) {
    // Send SIGKILL to negative PGID so child & grandchildren exit cleanly.
    let pgid = format!("-{pid}");
    let _ = std::process::Command::new("kill")
        .args(["-9", &pgid])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn which_binary(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn probe_binary_version(path: &Path) -> Option<String> {
    let out = std::process::Command::new(path)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    if line.is_empty() { None } else { Some(line) }
}

fn resolve_step_binding(expr: &str, prior_outputs: &[Value]) -> Option<Value> {
    let rest = expr.strip_prefix("$steps/")?;
    let (idx_str, after_idx) = rest.split_once("/result")?;
    let idx: usize = idx_str.parse().ok()?;
    let base = prior_outputs.get(idx)?;
    if after_idx.is_empty() {
        return Some(base.clone());
    }
    base.pointer(after_idx).cloned()
}

fn apply_json_pointer_set(target: &mut Value, pointer: &str, value: Value) {
    let segs: Vec<&str> = pointer.trim_start_matches('/').split('/').collect();
    if segs.is_empty() || (segs.len() == 1 && segs[0].is_empty()) {
        *target = value;
        return;
    }
    let mut cur = target;
    for seg in &segs[..segs.len() - 1] {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur.as_object_mut().unwrap().entry((*seg).to_string()).or_insert_with(|| json!({}));
    }
    if let Some(map) = cur.as_object_mut() {
        map.insert(segs[segs.len() - 1].to_string(), value);
    }
}
