use crate::files::html_to_markdown;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_BATCH_STEPS: usize = 64;
const MAX_SEARCH_RESULTS: usize = 32;
const DEFAULT_READ_MAX_CHARS: usize = 64_000;
const MAX_WEB_FETCH_BYTES: usize = 2 * 1024 * 1024;

pub type WorkspaceBoundaryChecker =
    Arc<dyn Fn(&Path) -> Result<PathBuf, String> + Send + Sync>;

pub type ExtraToolExecutor = Arc<
    dyn Fn(String, Option<String>, String, Value) -> Pin<Box<dyn Future<Output = Option<Result<Value, String>>> + Send>>
        + Send
        + Sync,
>;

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

struct BuiltinToolSpec {
    name: &'static str,
    effect: &'static str,
    mode: &'static str,
    description: &'static str,
    input_signature: &'static str,
    call_example: &'static str,
    parameters: Value,
}

/// Manages built-in Agent tools (workspace-sandboxed file/search/exec/process/web tools),
/// background command execution with process-tree cleanup, scrubbed minimal environment,
/// per-tool approval broker, programmatic tool batching, and toolchain resolution (`node`/`uv`/`cloudflared`).
pub struct ToolsAndToolchainsService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    app_path: PathBuf,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    workspace_checker: RwLock<Option<WorkspaceBoundaryChecker>>,
    extra_tool_executor: RwLock<Option<ExtraToolExecutor>>,
    pending_approvals: Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
    active_pids: Arc<Mutex<HashMap<String, u32>>>,
    install_cancels: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl ToolsAndToolchainsService {
    pub fn new(storage: Arc<StorageRuntime>, main_db_handle: String, app_path: PathBuf) -> Self {
        Self {
            storage,
            main_db_handle,
            app_path,
            ctx: RwLock::new(None),
            workspace_checker: RwLock::new(None),
            extra_tool_executor: RwLock::new(None),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            active_pids: Arc::new(Mutex::new(HashMap::new())),
            install_cancels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        if let Ok(mut g) = self.ctx.write() {
            *g = Some(ctx);
        }
    }

    pub fn set_workspace_checker(&self, checker: WorkspaceBoundaryChecker) {
        if let Ok(mut g) = self.workspace_checker.write() {
            *g = Some(checker);
        }
    }

    pub fn set_extra_tool_executor(&self, executor: ExtraToolExecutor) {
        if let Ok(mut g) = self.extra_tool_executor.write() {
            *g = Some(executor);
        }
    }

    fn emit(&self, event: &str, payload: Value) {
        if let Ok(guard) = self.ctx.read() {
            if let Some(ctx) = guard.as_ref() {
                ctx.emit(event, payload);
            }
        }
    }

    pub fn shutdown(&self) {
        // Fail-closed: deny all pending approval waiters on shutdown.
        let cancelled_ids: Vec<String> = if let Ok(mut g) = self.pending_approvals.lock() {
            g.drain()
                .map(|(id, tx)| {
                    let _ = tx.send(ApprovalDecision {
                        approved: false,
                        reason: Some("shutting_down".into()),
                    });
                    id
                })
                .collect()
        } else {
            Vec::new()
        };
        for req_id in cancelled_ids {
            self.emit(
                "approvals.closed",
                json!({ "requestId": req_id, "reason": "cancelled" }),
            );
        }
        if let Ok(mut g) = self.install_cancels.lock() {
            for (_, tok) in g.drain() {
                tok.cancel();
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

    /// Returns built-in Agent tools formatted as strict `MCPToolDefinition` items (`source: "agent"`).
    pub fn list_builtin_tool_definitions(&self) -> Vec<Value> {
        builtin_tool_specs()
            .into_iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "source": "agent",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": spec.parameters,
                    },
                    "server": {
                        "name": "agent",
                        "icons": "wrench",
                        "description": "DeepChat Built-in Agent Tools",
                    },
                    "execution": {
                        "effect": spec.effect,
                        "mode": spec.mode,
                    },
                })
            })
            .collect()
    }

    /// Returns built-in Agent tools formatted as `ProgrammaticToolSummarySchema` items (`source: "plugin"`).
    fn list_programmatic_tool_summaries(&self) -> Vec<(Value, Value)> {
        builtin_tool_specs()
            .into_iter()
            .map(|spec| {
                let summary = json!({
                    "name": spec.name,
                    "source": "plugin",
                    "effect": spec.effect,
                    "description": spec.description,
                    "inputSignature": spec.input_signature,
                    "callExample": spec.call_example,
                });
                (summary, spec.parameters)
            })
            .collect()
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
        for key in [
            "PATH",
            "HOME",
            "USER",
            "TMPDIR",
            "TEMP",
            "TMP",
            "LANG",
            "LC_ALL",
            "SYSTEMROOT",
            "COMSPEC",
        ] {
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
        self.request_approval_with_context(
            request_id,
            "tool.call",
            "execution-config",
            "agent",
            None,
            timeout_ms,
        )
        .await
    }

    pub async fn request_approval_with_context(
        &self,
        request_id: &str,
        operation: &str,
        effect: &str,
        principal: &str,
        display_data: Option<Value>,
        timeout_ms: u64,
    ) -> ApprovalDecision {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut g) = self.pending_approvals.lock() {
            g.insert(request_id.to_string(), tx);
        }
        let mut req_payload = json!({
            "requestId": request_id,
            "operation": operation,
            "effect": effect,
            "principal": principal,
            "expiresAt": now_ms() + (timeout_ms as i64),
        });
        if let Some(dd) = display_data {
            req_payload["displayData"] = dd;
        }
        self.emit("approvals.requested", req_payload);

        match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(decision)) => decision,
            _ => {
                if let Ok(mut g) = self.pending_approvals.lock() {
                    g.remove(request_id);
                }
                self.emit(
                    "approvals.closed",
                    json!({ "requestId": request_id, "reason": "timeout" }),
                );
                ApprovalDecision {
                    approved: false,
                    reason: Some("timeout_fail_closed".into()),
                }
            }
        }
    }

    pub fn resolve_approval(
        &self,
        request_id: &str,
        approved: bool,
        reason: Option<String>,
    ) -> bool {
        let accepted = if let Ok(mut g) = self.pending_approvals.lock() {
            if let Some(tx) = g.remove(request_id) {
                let _ = tx.send(ApprovalDecision { approved, reason });
                true
            } else {
                false
            }
        } else {
            false
        };
        if accepted {
            self.emit(
                "approvals.closed",
                json!({
                    "requestId": request_id,
                    "reason": if approved { "approved" } else { "denied" },
                }),
            );
        }
        accepted
    }

    fn toolchain_exe_name(kind: &str) -> Option<&'static str> {
        match (kind, cfg!(target_os = "windows")) {
            ("node", true) => Some("node.exe"),
            ("node", false) => Some("node"),
            ("uv", true) => Some("uv.exe"),
            ("uv", false) => Some("uv"),
            ("cloudflared", true) => Some("cloudflared.exe"),
            ("cloudflared", false) => Some("cloudflared"),
            _ => None,
        }
    }

    fn resolve_bundled_binary(&self, kind: &str, exe_name: &str) -> Option<PathBuf> {
        let rels = [
            format!("runtime/{kind}/bin/{exe_name}"),
            format!("runtime/{kind}/{exe_name}"),
        ];
        if let Ok(guard) = self.ctx.read() {
            if let Some(ctx) = guard.as_ref() {
                for rel in &rels {
                    if let Some(found) = ctx.resolve_resource(rel) {
                        if found.is_file() {
                            return Some(found);
                        }
                    }
                }
            }
        }
        for rel in &rels {
            let candidate = self.app_path.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn resolve_managed_binary(&self, kind: &str, exe_name: &str) -> Option<PathBuf> {
        for candidate in [
            self.storage
                .user_data_dir
                .join("toolchains")
                .join(kind)
                .join("bin")
                .join(exe_name),
            self.storage
                .user_data_dir
                .join("toolchains")
                .join(kind)
                .join(exe_name),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    /// Resolves toolchain binary (`node`, `uv`, `cloudflared`) honoring user `selection.source`
    /// (`bundled`/`managed`/`system`/`custom`/`unconfigured`) and checking `ctx.resources_path`.
    pub fn resolve_toolchain_binary(&self, kind: &str) -> Option<PathBuf> {
        let exe_name = Self::toolchain_exe_name(kind)?;
        let state = self.load_toolchain_state();
        let source = state
            .pointer(&format!("/{kind}/source"))
            .and_then(Value::as_str)
            .unwrap_or("bundled");

        match source {
            "unconfigured" => None,
            "custom" => state
                .pointer(&format!("/{kind}/customPath"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_file()),
            "system" => which_binary(exe_name),
            "managed" => self
                .resolve_managed_binary(kind, exe_name)
                .or_else(|| self.resolve_bundled_binary(kind, exe_name))
                .or_else(|| which_binary(exe_name)),
            _ => self
                .resolve_bundled_binary(kind, exe_name)
                .or_else(|| self.resolve_managed_binary(kind, exe_name))
                .or_else(|| which_binary(exe_name)),
        }
    }

    fn default_toolchain_selection(kind: &str) -> Value {
        match kind {
            "node" => json!({ "source": "bundled" }),
            _ => json!({ "source": "managed" }),
        }
    }

    fn normalize_selection(raw: Option<&Value>, kind: &str) -> Value {
        let default = Self::default_toolchain_selection(kind);
        let Some(obj) = raw.and_then(Value::as_object) else {
            return default;
        };
        let src = obj
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "bundled" | "managed" | "system" | "custom" | "unconfigured"))
            .unwrap_or(if kind == "node" { "bundled" } else { "managed" });
        let mut out = serde_json::Map::new();
        out.insert("source".into(), json!(src));
        if let Some(v) = obj.get("version").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.insert("version".into(), json!(v));
        }
        if let Some(cp) = obj
            .get("customPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            out.insert("customPath".into(), json!(cp));
        }
        Value::Object(out)
    }

    fn load_toolchain_state(&self) -> Value {
        let raw = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "toolchains.state"))
        })
        .ok()
        .flatten();
        json!({
            "schemaVersion": 1,
            "node": Self::normalize_selection(raw.as_ref().and_then(|v| v.get("node")), "node"),
            "uv": Self::normalize_selection(raw.as_ref().and_then(|v| v.get("uv")), "uv"),
            "cloudflared": Self::normalize_selection(raw.as_ref().and_then(|v| v.get("cloudflared")), "cloudflared"),
        })
    }

    fn save_toolchain_state(&self, state: &Value) {
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "toolchains.state", state, false)
        });
        self.emit("toolchains.changed", json!({ "version": now_ms() }));
    }

    fn build_toolchain_kind_status(&self, kind: &str, state: &Value) -> Value {
        let exe_name = Self::toolchain_exe_name(kind).unwrap_or(kind);
        let selection = Self::normalize_selection(state.get(kind), kind);
        let source = selection
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("bundled");

        let bundled_bin = self.resolve_bundled_binary(kind, exe_name);
        let managed_bin = self.resolve_managed_binary(kind, exe_name);
        let system_bin = which_binary(exe_name);
        let sys = system_bin.as_ref().map(|p| {
            let v = probe_binary_version(p);
            json!({ "path": p.display().to_string(), "version": v })
        });

        let (resolved, availability, reason) = match source {
            "unconfigured" => (None, "unconfigured", Some("unconfigured")),
            "custom" => {
                let cp = selection
                    .get("customPath")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
                match cp {
                    Some(p) if p.is_file() => (Some(p), "ready", None),
                    Some(_) => (None, "missing", Some("path_invalid")),
                    None => (None, "unconfigured", Some("unconfigured")),
                }
            }
            "system" => match system_bin.clone() {
                Some(p) => (Some(p), "ready", None),
                None => (None, "missing", Some("missing")),
            },
            "managed" => match managed_bin.clone().or_else(|| system_bin.clone()) {
                Some(p) => (Some(p), "ready", None),
                None => (None, "missing", Some("missing")),
            },
            _ => match bundled_bin
                .clone()
                .or_else(|| managed_bin.clone())
                .or_else(|| system_bin.clone())
            {
                Some(p) => (Some(p), "ready", None),
                None => (None, "missing", Some("missing")),
            },
        };

        let version = resolved.as_deref().and_then(probe_binary_version);
        let ocr_compatible = if kind == "node" {
            match resolved.as_deref() {
                Some(p) => {
                    let abi = probe_node_module_abi(p);
                    json!(abi.is_none_or(|n| n >= 108))
                }
                None => json!(false),
            }
        } else {
            Value::Null
        };

        let derived = (source == "bundled" && bundled_bin.is_none() && resolved.is_some())
            || (source == "managed" && managed_bin.is_none() && resolved.is_some());

        json!({
            "kind": kind,
            "selection": selection,
            "derived": derived,
            "availability": availability,
            "reason": reason.map(|r| json!(r)).unwrap_or(Value::Null),
            "resolvedVersion": version,
            "resolvedPath": resolved.map(|p| p.display().to_string()),
            "bundledAvailable": bundled_bin.is_some(),
            "managedAvailable": managed_bin.is_some(),
            "system": sys,
            "install": Value::Null,
            "ocrCompatible": ocr_compatible,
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
                let approved = if let Some(b) = input.get("approved").and_then(Value::as_bool) {
                    b
                } else if let Some(d) = input.get("decision").and_then(Value::as_str) {
                    matches!(d, "approved" | "approve")
                } else {
                    false
                };
                let reason = input
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(String::from);
                let accepted = self.resolve_approval(req_id, approved, reason);
                Some(Ok(json!({ "accepted": accepted })))
            }
            "tools.listDefinitions" => {
                let disabled: Vec<String> = input
                    .get("disabledAgentTools")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let defs: Vec<Value> = self
                    .list_builtin_tool_definitions()
                    .into_iter()
                    .filter(|t| {
                        let name = t.pointer("/function/name").and_then(Value::as_str).unwrap_or("");
                        !disabled.iter().any(|d| d == name)
                    })
                    .collect();
                Some(Ok(json!({ "tools": defs })))
            }
            "tool.search" => {
                let query = input
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let limit = input
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(MAX_SEARCH_RESULTS as u64)
                    .clamp(1, MAX_SEARCH_RESULTS as u64) as usize;
                let all_matches: Vec<Value> = self
                    .list_programmatic_tool_summaries()
                    .into_iter()
                    .map(|(summary, _)| summary)
                    .filter(|t| {
                        query.is_empty()
                            || t["name"]
                                .as_str()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&query)
                            || t["description"]
                                .as_str()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&query)
                    })
                    .collect();
                let truncated = all_matches.len() > limit;
                let tools: Vec<Value> = all_matches.into_iter().take(limit).collect();
                Some(Ok(json!({ "tools": tools, "truncated": truncated })))
            }
            "tool.describe" => {
                let target = input
                    .get("target")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let found = self
                    .list_programmatic_tool_summaries()
                    .into_iter()
                    .find(|(s, _)| s["name"].as_str() == Some(target));
                match found {
                    Some((mut summary, schema)) => {
                        if let Some(obj) = summary.as_object_mut() {
                            obj.insert("inputSchema".into(), schema);
                        }
                        Some(Ok(json!({ "tool": summary })))
                    }
                    None => Some(Err(format!("Tool not found: {target}"))),
                }
            }
            "tool.call" => {
                let target = input
                    .get("target")
                    .or_else(|| input.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = input
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let step = match self.execute_builtin_tool("", None, target, &args).await {
                    Ok(out) => json!({
                        "childOrdinal": 0,
                        "status": "success",
                        "result": out,
                    }),
                    Err(e) => json!({
                        "childOrdinal": 0,
                        "status": "error",
                        "error": {
                            "code": "tool_failed",
                            "message": truncate_chars(&e, 4000),
                            "retriable": false,
                        },
                    }),
                };
                Some(Ok(json!({ "step": step })))
            }
            "tool.batch" => {
                let steps = input
                    .get("steps")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if steps.is_empty() {
                    return Some(Err("tool.batch requires at least 1 step".into()));
                }
                if steps.len() > MAX_BATCH_STEPS {
                    return Some(Err(format!("batch exceeds max {MAX_BATCH_STEPS} steps")));
                }
                let mut results: Vec<Value> = Vec::with_capacity(steps.len());
                let mut prior_outputs: Vec<Value> = Vec::with_capacity(steps.len());
                let mut stopped = false;

                for (idx, step) in steps.iter().enumerate() {
                    if stopped {
                        results.push(json!({
                            "childOrdinal": idx,
                            "status": "not_started",
                        }));
                        continue;
                    }
                    let target = step
                        .get("target")
                        .or_else(|| step.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let mut args = step
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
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
                    match self.execute_builtin_tool("", None, target, &args).await {
                        Ok(out) => {
                            prior_outputs.push(out.clone());
                            results.push(json!({
                                "childOrdinal": idx,
                                "status": "success",
                                "result": out,
                            }));
                        }
                        Err(e) => {
                            stopped = true;
                            prior_outputs.push(Value::Null);
                            results.push(json!({
                                "childOrdinal": idx,
                                "status": "error",
                                "error": {
                                    "code": "tool_failed",
                                    "message": truncate_chars(&e, 4000),
                                    "retriable": false,
                                },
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
                        let reason = st
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("missing");
                        missing.push(json!({ "kind": k, "reason": reason }));
                    }
                }
                if !missing.is_empty() {
                    self.emit(
                        "toolchains.missing",
                        json!({ "missing": missing, "version": now_ms() }),
                    );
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
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                let sel = Self::normalize_selection(input.get("selection"), kind);
                let mut state = self.load_toolchain_state();
                state[kind] = sel;
                self.save_toolchain_state(&state);
                Some(Ok(state))
            }
            "toolchains.install" | "toolchains.repair" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                let cancel = CancellationToken::new();
                if let Ok(mut g) = self.install_cancels.lock() {
                    if let Some(prev) = g.insert(kind.to_string(), cancel.clone()) {
                        prev.cancel();
                    }
                }
                self.emit(
                    "toolchains.progress",
                    json!({
                        "kind": kind,
                        "phase": "probing",
                        "receivedBytes": 0,
                        "totalBytes": Value::Null,
                        "error": Value::Null,
                        "version": now_ms(),
                    }),
                );

                // Ensure managed toolchain directory exists & probe available binary
                let tc_dir = self.storage.user_data_dir.join("toolchains").join(kind);
                let _ = std::fs::create_dir_all(&tc_dir);

                let cancelled = cancel.is_cancelled();
                if let Ok(mut g) = self.install_cancels.lock() {
                    g.remove(kind);
                }

                let mut state = self.load_toolchain_state();
                if cancelled {
                    self.emit(
                        "toolchains.progress",
                        json!({
                            "kind": kind,
                            "phase": "idle",
                            "receivedBytes": 0,
                            "totalBytes": Value::Null,
                            "error": "cancelled",
                            "version": now_ms(),
                        }),
                    );
                    return Some(Ok(json!({
                        "status": "cancelled",
                        "reason": "cancelled",
                        "state": state,
                    })));
                }

                if let Some(exe) = Self::toolchain_exe_name(kind) {
                    if self.resolve_bundled_binary(kind, exe).is_some() {
                        state[kind] = json!({ "source": "bundled" });
                    } else if self.resolve_managed_binary(kind, exe).is_some() {
                        state[kind] = json!({ "source": "managed" });
                    } else if which_binary(exe).is_some() {
                        state[kind] = json!({ "source": "system" });
                    }
                }
                self.save_toolchain_state(&state);
                self.emit(
                    "toolchains.progress",
                    json!({
                        "kind": kind,
                        "phase": "idle",
                        "receivedBytes": 0,
                        "totalBytes": Value::Null,
                        "error": Value::Null,
                        "version": now_ms(),
                    }),
                );
                Some(Ok(json!({ "status": "ok", "state": state })))
            }
            "toolchains.cancelInstall" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                let cancelled = if let Ok(mut g) = self.install_cancels.lock() {
                    if let Some(tok) = g.remove(kind) {
                        tok.cancel();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                Some(Ok(json!({ "cancelled": cancelled })))
            }
            "toolchains.revert" | "toolchains.reset" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                let mut state = self.load_toolchain_state();
                state[kind] = Self::default_toolchain_selection(kind);
                self.save_toolchain_state(&state);
                Some(Ok(state))
            }
            "toolchains.pickCustom" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                let mut state = self.load_toolchain_state();
                let dialog_res = self.ctx.read().ok().and_then(|g| {
                    g.as_ref().and_then(|ctx| {
                        ctx.host
                            .show_open_dialog(&json!({
                                "title": format!("Select custom {kind} executable"),
                                "properties": ["openFile"],
                            }))
                            .ok()
                    })
                });
                if let Some(res) = dialog_res {
                    let canceled = res
                        .get("canceled")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let picked = res
                        .get("filePaths")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    if !canceled {
                        if let Some(path) = picked {
                            state[kind] = json!({
                                "source": "custom",
                                "customPath": path,
                            });
                            self.save_toolchain_state(&state);
                            return Some(Ok(json!({ "canceled": false, "state": state })));
                        }
                    }
                }
                Some(Ok(json!({ "canceled": true, "state": state })))
            }
            _ => None,
        }
    }

    /// Resolves and strictly validates a target path against workspace boundaries (closing S04).
    fn resolve_sandboxed_path(
        &self,
        raw_path: &str,
        project_dir: Option<&str>,
        allow_create: bool,
    ) -> Result<PathBuf, String> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err("invalid file path".into());
        }
        let requested = PathBuf::from(trimmed);
        let candidate = if requested.is_absolute() {
            requested
        } else if let Some(base) = project_dir.filter(|s| !s.trim().is_empty()) {
            PathBuf::from(base).join(&requested)
        } else {
            return Err(
                "relative path requires an active session projectDir / workspace".into(),
            );
        };

        let normalized = normalize_for_boundary(&candidate, allow_create)?;

        // 1. Check session projectDir boundary first (if set)
        if let Some(base) = project_dir.filter(|s| !s.trim().is_empty()) {
            if let Ok(canon_base) = std::fs::canonicalize(base) {
                if normalized.starts_with(&canon_base) {
                    return Ok(normalized);
                }
            }
        }

        // 2. Check registered workspace boundary checker (if injected from ConfigWorkspaceService)
        let checker = self.workspace_checker.read().ok().and_then(|g| g.clone());
        if let Some(check) = checker {
            return check(&normalized);
        }

        // 3. Fail-closed fallback: permit only user_data_dir/workspaces or user_data_dir/artifacts
        if let Ok(canon_ud) = std::fs::canonicalize(&self.storage.user_data_dir) {
            if normalized.starts_with(canon_ud.join("workspaces"))
                || normalized.starts_with(canon_ud.join("artifacts"))
            {
                return Ok(normalized);
            }
        }

        Err(format!(
            "Access denied: path `{}` is outside permitted workspace boundaries",
            candidate.display()
        ))
    }

    pub async fn execute_builtin_tool(
        &self,
        session_id: &str,
        project_dir: Option<&str>,
        name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        // Delegate non-builtin tools (memory_*, knowledge_*, skill_*, browser_*, MCP) when executor wired.
        if !matches!(
            name,
            "read_file"
                | "write_file"
                | "edit_text"
                | "list_dir"
                | "find_files"
                | "grep_search"
                | "exec"
                | "exec_command"
                | "process"
                | "web_fetch"
        ) {
            let extra = self.extra_tool_executor.read().ok().and_then(|g| g.clone());
            if let Some(exec) = extra {
                if let Some(res) = exec(
                    session_id.to_string(),
                    project_dir.map(String::from),
                    name.to_string(),
                    args.clone(),
                )
                .await
                {
                    return res;
                }
            }
            return Err(format!("unknown builtin tool: {name}"));
        }

        match name {
            "read_file" => {
                let raw_path = args.get("path").and_then(Value::as_str).unwrap_or("");
                let safe_path = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let content = std::fs::read_to_string(&safe_path)
                    .map_err(|e| format!("read_file failed: {e}"))?;
                let start_line = args
                    .get("startLine")
                    .or_else(|| args.get("offset"))
                    .and_then(Value::as_u64)
                    .map(|v| v.max(1) as usize);
                let end_line = args
                    .get("endLine")
                    .or_else(|| args.get("limit"))
                    .and_then(Value::as_u64)
                    .map(|v| v as usize);
                let max_chars = args
                    .get("maxChars")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_READ_MAX_CHARS as u64)
                    .clamp(256, 256_000) as usize;

                let lines: Vec<&str> = content.lines().collect();
                let total_lines = lines.len();
                let sliced = if let Some(s) = start_line {
                    let s_idx = s.saturating_sub(1).min(total_lines);
                    let e_idx = end_line
                        .map(|e| {
                            if args.get("endLine").is_some() {
                                e.min(total_lines)
                            } else {
                                (s_idx + e).min(total_lines)
                            }
                        })
                        .unwrap_or(total_lines);
                    lines[s_idx..e_idx.max(s_idx)].join("\n")
                } else {
                    content
                };
                let truncated = sliced.chars().count() > max_chars;
                let final_text = truncate_chars(&sliced, max_chars);
                Ok(json!({
                    "path": safe_path.display().to_string(),
                    "content": final_text,
                    "totalLines": total_lines,
                    "truncated": truncated,
                }))
            }
            "write_file" => {
                let raw_path = args.get("path").and_then(Value::as_str).unwrap_or("");
                let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                let safe_path = self.resolve_sandboxed_path(raw_path, project_dir, true)?;
                if let Some(parent) = safe_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating parent directory: {e}"))?;
                }
                std::fs::write(&safe_path, content)
                    .map_err(|e| format!("write_file failed: {e}"))?;
                Ok(json!({
                    "path": safe_path.display().to_string(),
                    "bytesWritten": content.len(),
                    "written": true,
                }))
            }
            "edit_text" => {
                let raw_path = args.get("path").and_then(Value::as_str).unwrap_or("");
                let old_text = args
                    .get("oldText")
                    .or_else(|| args.get("old_text"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "edit_text requires oldText".to_string())?;
                let new_text = args
                    .get("newText")
                    .or_else(|| args.get("new_text"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "edit_text requires newText".to_string())?;
                let replace_all = args
                    .get("replaceAll")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if old_text.is_empty() {
                    return Err("oldText must not be empty".into());
                }
                let safe_path = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let existing = std::fs::read_to_string(&safe_path)
                    .map_err(|e| format!("edit_text read failed: {e}"))?;
                let match_count = existing.matches(old_text).count();
                if match_count == 0 {
                    return Err("oldText was not found in target file".into());
                }
                let updated = if replace_all {
                    existing.replace(old_text, new_text)
                } else {
                    existing.replacen(old_text, new_text, 1)
                };
                std::fs::write(&safe_path, &updated)
                    .map_err(|e| format!("edit_text write failed: {e}"))?;
                Ok(json!({
                    "path": safe_path.display().to_string(),
                    "replacements": if replace_all { match_count } else { 1 },
                }))
            }
            "list_dir" => {
                let raw_path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or(project_dir)
                    .unwrap_or("");
                let max_entries = args
                    .get("maxEntries")
                    .and_then(Value::as_u64)
                    .unwrap_or(200)
                    .clamp(1, 1000) as usize;
                let safe_dir = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let read = std::fs::read_dir(&safe_dir)
                    .map_err(|e| format!("list_dir failed: {e}"))?;
                let mut entries = Vec::new();
                for entry in read.flatten() {
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    if fname == ".DS_Store" {
                        continue;
                    }
                    let meta = entry.metadata().ok();
                    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    entries.push(json!({
                        "name": fname,
                        "path": entry.path().display().to_string(),
                        "isDir": is_dir,
                        "size": size,
                    }));
                    if entries.len() >= max_entries {
                        break;
                    }
                }
                entries.sort_by(|a, b| {
                    let ad = a["isDir"].as_bool().unwrap_or(false);
                    let bd = b["isDir"].as_bool().unwrap_or(false);
                    bd.cmp(&ad)
                        .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
                });
                Ok(json!({
                    "path": safe_dir.display().to_string(),
                    "entries": entries,
                }))
            }
            "find_files" => {
                let pattern = args
                    .get("pattern")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let raw_path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or(project_dir)
                    .unwrap_or("");
                let max_results = args
                    .get("maxResults")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .clamp(1, 500) as usize;
                let safe_root = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let mut matches = Vec::new();
                walk_find_files(&safe_root, &safe_root, &pattern, max_results, 0, &mut matches);
                Ok(json!({
                    "root": safe_root.display().to_string(),
                    "files": matches,
                }))
            }
            "grep_search" => {
                let pattern = args
                    .get("pattern")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "grep_search requires pattern".to_string())?;
                let raw_path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or(project_dir)
                    .unwrap_or("");
                let case_sensitive = args
                    .get("caseSensitive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let include = args
                    .get("include")
                    .and_then(Value::as_str)
                    .map(|s| s.to_ascii_lowercase());
                let max_results = args
                    .get("maxResults")
                    .and_then(Value::as_u64)
                    .unwrap_or(80)
                    .clamp(1, 300) as usize;
                let safe_root = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let re_pat = if case_sensitive {
                    pattern.to_string()
                } else {
                    format!("(?i){pattern}")
                };
                let re = Regex::new(&re_pat)
                    .or_else(|_| Regex::new(&regex::escape(pattern)))
                    .map_err(|e| format!("invalid search pattern: {e}"))?;
                let mut hits = Vec::new();
                walk_grep_files(
                    &safe_root,
                    &safe_root,
                    &re,
                    include.as_deref(),
                    max_results,
                    0,
                    &mut hits,
                );
                Ok(json!({
                    "root": safe_root.display().to_string(),
                    "matches": hits,
                }))
            }
            "exec" | "exec_command" => {
                let cmd = args.get("command").and_then(Value::as_str).unwrap_or("").trim();
                if cmd.is_empty() {
                    return Err("exec requires command".into());
                }
                let cmd_args: Vec<String> = args
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let cwd = if let Some(raw_cwd) = args
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    Some(self.resolve_sandboxed_path(raw_cwd, project_dir, false)?)
                } else if let Some(pd) = project_dir.filter(|s| !s.trim().is_empty()) {
                    let p = PathBuf::from(pd);
                    if p.is_dir() { Some(p) } else { None }
                } else {
                    None
                };
                let extra_env: HashMap<String, String> = args
                    .get("env")
                    .and_then(Value::as_object)
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                            .collect()
                    })
                    .unwrap_or_default();
                let timeout = args.get("timeoutMs").and_then(Value::as_u64).unwrap_or(30_000);

                let res = if cmd_args.is_empty()
                    && (cmd.contains(' ')
                        || cmd.contains('|')
                        || cmd.contains('&')
                        || cmd.contains(';')
                        || cmd.contains('>')
                        || cmd.contains('<'))
                {
                    #[cfg(windows)]
                    let (prog, sh_args) = ("cmd.exe", vec!["/C".to_string(), cmd.to_string()]);
                    #[cfg(not(windows))]
                    let (prog, sh_args) = ("/bin/sh", vec!["-c".to_string(), cmd.to_string()]);
                    self.exec_direct(prog, &sh_args, cwd.as_deref(), &extra_env, timeout)
                        .await?
                } else {
                    self.exec_direct(cmd, &cmd_args, cwd.as_deref(), &extra_env, timeout)
                        .await?
                };
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "process" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("list");
                match action {
                    "list" => {
                        let list: Vec<Value> = self
                            .active_pids
                            .lock()
                            .map(|g| {
                                g.iter()
                                    .map(|(k, pid)| json!({ "id": k, "pid": pid }))
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok(json!({ "processes": list }))
                    }
                    "kill" => {
                        let target_pid = args.get("pid").and_then(Value::as_u64).map(|p| p as u32);
                        let target_id = args.get("id").and_then(Value::as_str);
                        let mut killed = false;
                        if let Ok(mut g) = self.active_pids.lock() {
                            let key = if let Some(id) = target_id {
                                if g.contains_key(id) {
                                    Some(id.to_string())
                                } else {
                                    None
                                }
                            } else if let Some(pid) = target_pid {
                                g.iter()
                                    .find(|(_, p)| **p == pid)
                                    .map(|(k, _)| k.clone())
                            } else {
                                None
                            };
                            if let Some(k) = key {
                                if let Some(pid) = g.remove(&k) {
                                    #[cfg(unix)]
                                    kill_process_tree(pid);
                                    let _ = pid;
                                    killed = true;
                                }
                            }
                        }
                        Ok(json!({ "killed": killed }))
                    }
                    _ => Err(format!("Unsupported process action: {action}")),
                }
            }
            "web_fetch" => {
                let raw_url = args.get("url").and_then(Value::as_str).unwrap_or("").trim();
                let parsed = url::Url::parse(raw_url)
                    .map_err(|e| format!("invalid URL: {e}"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err("web_fetch only allows http:// and https:// URLs".into());
                }
                if is_private_or_loopback_host(parsed.host_str().unwrap_or("")) {
                    return Err("web_fetch blocks loopback and private network hosts".into());
                }
                let max_chars = args
                    .get("maxChars")
                    .and_then(Value::as_u64)
                    .unwrap_or(32_000)
                    .clamp(512, 128_000) as usize;
                let client = self
                    .ctx
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|c| c.http_client(30)))
                    .unwrap_or_default();
                let resp = client
                    .get(parsed.as_str())
                    .header("User-Agent", "DeepChat/1.2")
                    .send()
                    .await
                    .map_err(|e| format!("web_fetch failed: {e}"))?;
                let status = resp.status().as_u16();
                let content_type = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("web_fetch body read failed: {e}"))?;
                let bounded = if bytes.len() > MAX_WEB_FETCH_BYTES {
                    &bytes[..MAX_WEB_FETCH_BYTES]
                } else {
                    &bytes[..]
                };
                let raw_text = String::from_utf8_lossy(bounded);
                let text = if content_type.contains("text/html")
                    || raw_text.trim_start().starts_with("<!")
                    || raw_text.trim_start().starts_with("<html")
                {
                    html_to_markdown(&raw_text)
                } else {
                    raw_text.into_owned()
                };
                let truncated = text.chars().count() > max_chars;
                Ok(json!({
                    "url": parsed.as_str(),
                    "status": status,
                    "contentType": content_type,
                    "content": truncate_chars(&text, max_chars),
                    "truncated": truncated,
                }))
            }
            _ => Err(format!("unknown builtin tool: {name}")),
        }
    }
}

fn builtin_tool_specs() -> Vec<BuiltinToolSpec> {
    vec![
        BuiltinToolSpec {
            name: "read_file",
            effect: "read",
            mode: "parallel",
            description: "Read text contents of a file inside the active workspace",
            input_signature: "{ path: string, startLine?: number, endLine?: number, maxChars?: number }",
            call_example: "{\"path\":\"README.md\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path relative to workspace or absolute inside workspace" },
                    "startLine": { "type": "integer", "description": "Optional 1-indexed start line" },
                    "endLine": { "type": "integer", "description": "Optional 1-indexed end line (inclusive)" },
                    "maxChars": { "type": "integer", "description": "Maximum characters to return" }
                },
                "required": ["path"]
            }),
        },
        BuiltinToolSpec {
            name: "write_file",
            effect: "write",
            mode: "sequential",
            description: "Create or overwrite a file inside the active workspace",
            input_signature: "{ path: string, content: string }",
            call_example: "{\"path\":\"notes.txt\",\"content\":\"Hello\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path inside workspace" },
                    "content": { "type": "string", "description": "Full UTF-8 file contents to write" }
                },
                "required": ["path", "content"]
            }),
        },
        BuiltinToolSpec {
            name: "edit_text",
            effect: "write",
            mode: "sequential",
            description: "Replace an exact text snippet inside an existing workspace file",
            input_signature: "{ path: string, oldText: string, newText: string, replaceAll?: boolean }",
            call_example: "{\"path\":\"src/app.ts\",\"oldText\":\"foo\",\"newText\":\"bar\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Target file path inside workspace" },
                    "oldText": { "type": "string", "description": "Exact text to replace" },
                    "newText": { "type": "string", "description": "Replacement text" },
                    "replaceAll": { "type": "boolean", "description": "Replace all occurrences instead of the first" }
                },
                "required": ["path", "oldText", "newText"]
            }),
        },
        BuiltinToolSpec {
            name: "list_dir",
            effect: "read",
            mode: "parallel",
            description: "List files and subdirectories in a workspace directory",
            input_signature: "{ path?: string, maxEntries?: number }",
            call_example: "{\"path\":\".\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path inside workspace (defaults to workspace root)" },
                    "maxEntries": { "type": "integer", "description": "Maximum entries to return" }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "find_files",
            effect: "read",
            mode: "parallel",
            description: "Recursively find files matching a name or path substring in the workspace",
            input_signature: "{ pattern: string, path?: string, maxResults?: number }",
            call_example: "{\"pattern\":\".ts\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Filename or path substring to match (case-insensitive)" },
                    "path": { "type": "string", "description": "Root directory inside workspace" },
                    "maxResults": { "type": "integer", "description": "Maximum files to return" }
                },
                "required": ["pattern"]
            }),
        },
        BuiltinToolSpec {
            name: "grep_search",
            effect: "read",
            mode: "parallel",
            description: "Search text content across workspace files using a regex or literal pattern",
            input_signature: "{ pattern: string, path?: string, include?: string, caseSensitive?: boolean, maxResults?: number }",
            call_example: "{\"pattern\":\"TODO\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression or literal string to search" },
                    "path": { "type": "string", "description": "Root directory or file inside workspace" },
                    "include": { "type": "string", "description": "Optional filename/extension substring filter" },
                    "caseSensitive": { "type": "boolean", "description": "Match case sensitively" },
                    "maxResults": { "type": "integer", "description": "Maximum matches to return" }
                },
                "required": ["pattern"]
            }),
        },
        BuiltinToolSpec {
            name: "exec",
            effect: "write",
            mode: "sequential",
            description: "Execute a command in a bounded subprocess with scrubbed environment and process-tree cleanup",
            input_signature: "{ command: string, args?: string[], cwd?: string, timeoutMs?: number }",
            call_example: "{\"command\":\"echo\",\"args\":[\"hello\"]}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Executable name or shell command line" },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Optional direct argument list" },
                    "cwd": { "type": "string", "description": "Working directory inside workspace" },
                    "timeoutMs": { "type": "integer", "description": "Execution timeout in milliseconds" }
                },
                "required": ["command"]
            }),
        },
        BuiltinToolSpec {
            name: "process",
            effect: "write",
            mode: "sequential",
            description: "Inspect or terminate active subprocesses spawned by this runtime",
            input_signature: "{ action: 'list' | 'kill', id?: string, pid?: number }",
            call_example: "{\"action\":\"list\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "kill"] },
                    "id": { "type": "string" },
                    "pid": { "type": "integer" }
                },
                "required": ["action"]
            }),
        },
        BuiltinToolSpec {
            name: "web_fetch",
            effect: "read",
            mode: "parallel",
            description: "Fetch a public HTTP/HTTPS webpage and convert HTML to clean Markdown",
            input_signature: "{ url: string, maxChars?: number }",
            call_example: "{\"url\":\"https://example.com\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Public http:// or https:// URL" },
                    "maxChars": { "type": "integer", "description": "Maximum characters to return" }
                },
                "required": ["url"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_navigate",
            effect: "write",
            mode: "sequential",
            description: "Navigate the built-in external Chromium CDP browser for this session to a URL. Prefer this over web_fetch when a page requires JavaScript rendering, interactive controls, scrolling, clicking, typing, or visual inspection. Returns a point-in-time snapshot taken when navigation completes; dynamic SPAs may populate document.title or content asynchronously after load, so re-check with yo_browser_get_content or yo_browser_evaluate if metadata looks incomplete.",
            input_signature: "{ url: string }",
            call_example: "{\"url\":\"https://example.com\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "HTTP(S) URL to navigate to." }
                },
                "required": ["url"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_get_content",
            effect: "read",
            mode: "sequential",
            description: "Extract the current URL, title, viewport dimensions, visible text, and top links from the active external CDP browser page.",
            input_signature: "{ maxChars?: number }",
            call_example: "{\"maxChars\":24000}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "maxChars": { "type": "integer", "description": "Maximum characters of visible page text to return (default 24000, max 64000)." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_screenshot",
            effect: "read",
            mode: "sequential",
            description: "Capture a screenshot of the active external CDP browser page. Note: fullPage screenshots include content below the current viewport; coordinates outside [0, innerWidth) x [0, innerHeight) cannot be clicked directly with yo_browser_click without scrolling first.",
            input_signature: "{ fullPage?: boolean }",
            call_example: "{\"fullPage\":false}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "fullPage": { "type": "boolean", "description": "Capture full scrollable page instead of the current viewport." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_evaluate",
            effect: "write",
            mode: "sequential",
            description: "Evaluate a JavaScript expression inside the active external CDP browser page and return its JSON-serializable result.",
            input_signature: "{ expression: string }",
            call_example: "{\"expression\":\"document.title\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "expression": { "type": "string", "description": "JavaScript expression to evaluate." }
                },
                "required": ["expression"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_click",
            effect: "write",
            mode: "sequential",
            description: "Click at viewport coordinates (x, y) inside the active external CDP browser page. Coordinates must lie strictly within the current viewport: 0 <= x < window.innerWidth and 0 <= y < window.innerHeight. Scroll elements into view first if they are outside the viewport.",
            input_signature: "{ x: number, y: number }",
            call_example: "{\"x\":240,\"y\":160}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number", "description": "Viewport X coordinate in [0, innerWidth)." },
                    "y": { "type": "number", "description": "Viewport Y coordinate in [0, innerHeight)." }
                },
                "required": ["x", "y"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_type",
            effect: "write",
            mode: "sequential",
            description: "Insert text into the currently focused editable element in the active external CDP browser page.",
            input_signature: "{ text: string }",
            call_example: "{\"text\":\"hello world\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text to insert into the focused input/textarea/contenteditable element." }
                },
                "required": ["text"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_scroll",
            effect: "write",
            mode: "sequential",
            description: "Scroll the active external CDP browser page by (deltaX, deltaY) pixels using mouse wheel input.",
            input_signature: "{ deltaX?: number, deltaY?: number }",
            call_example: "{\"deltaY\":600}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "deltaX": { "type": "number", "description": "Horizontal scroll delta in pixels (positive scrolls right)." },
                    "deltaY": { "type": "number", "description": "Vertical scroll delta in pixels (positive scrolls down)." }
                },
                "required": []
            }),
        },
    ]
}

fn normalize_for_boundary(path: &Path, allow_create: bool) -> Result<PathBuf, String> {
    if path.exists() {
        return std::fs::canonicalize(path)
            .map_err(|e| format!("failed resolving path `{}`: {e}", path.display()));
    }
    if !allow_create {
        return Err(format!("path does not exist: {}", path.display()));
    }
    // Walk up until we find an existing ancestor, canonicalize it, and safely re-append normalized tail.
    let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            return Err(format!("cannot resolve ancestor for {}", path.display()));
        };
        if name == ".." {
            return Err("parent traversal not allowed in non-existent target".into());
        }
        tail_parts.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }
    let mut resolved = std::fs::canonicalize(&cur)
        .map_err(|e| format!("failed resolving ancestor `{}`: {e}", cur.display()))?;
    for part in tail_parts.into_iter().rev() {
        for comp in Path::new(&part).components() {
            match comp {
                Component::Normal(c) => resolved.push(c),
                _ => return Err("invalid path component".into()),
            }
        }
    }
    Ok(resolved)
}

fn walk_find_files(
    root: &Path,
    dir: &Path,
    pattern: &str,
    max_results: usize,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth > 12 || out.len() >= max_results {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        if out.len() >= max_results {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | ".DS_Store" | "dist" | ".next"
        ) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            walk_find_files(root, &path, pattern, max_results, depth + 1, out);
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            if pattern.is_empty() || rel.to_ascii_lowercase().contains(pattern) {
                out.push(rel);
            }
        }
    }
}

fn walk_grep_files(
    root: &Path,
    target: &Path,
    re: &Regex,
    include: Option<&str>,
    max_results: usize,
    depth: usize,
    out: &mut Vec<Value>,
) {
    if depth > 12 || out.len() >= max_results {
        return;
    }
    if target.is_file() {
        grep_single_file(root, target, re, include, max_results, out);
        return;
    }
    let Ok(read) = std::fs::read_dir(target) else {
        return;
    };
    for entry in read.flatten() {
        if out.len() >= max_results {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | ".DS_Store" | "dist" | ".next"
        ) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            walk_grep_files(root, &path, re, include, max_results, depth + 1, out);
        } else if ft.is_file() {
            grep_single_file(root, &path, re, include, max_results, out);
        }
    }
}

fn grep_single_file(
    root: &Path,
    path: &Path,
    re: &Regex,
    include: Option<&str>,
    max_results: usize,
    out: &mut Vec<Value>,
) {
    if let Some(inc) = include {
        let name_l = path.display().to_string().to_ascii_lowercase();
        if !name_l.contains(inc) {
            return;
        }
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() > 2 * 1024 * 1024 {
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    if bytes.iter().take(2048).any(|&b| b == 0) {
        return;
    }
    let text = String::from_utf8_lossy(&bytes);
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    for (idx, line) in text.lines().enumerate() {
        if out.len() >= max_results {
            break;
        }
        if re.is_match(line) {
            out.push(json!({
                "file": rel,
                "line": idx + 1,
                "text": truncate_chars(line, 400),
            }));
        }
    }
}

fn is_private_or_loopback_host(host: &str) -> bool {
    let lower = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower == "::1"
    {
        return true;
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_broadcast()
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xfe00) == 0xfc00
            }
        };
    }
    false
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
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

fn probe_node_module_abi(path: &Path) -> Option<u32> {
    let out = std::process::Command::new(path)
        .args(["-p", "process.versions.modules"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().ok()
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
    let segs: Vec<String> = pointer
        .trim_start_matches('/')
        .split('/')
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect();
    if segs.is_empty() || (segs.len() == 1 && segs[0].is_empty()) {
        *target = value;
        return;
    }
    let mut cur = target;
    for seg in &segs[..segs.len() - 1] {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur
            .as_object_mut()
            .unwrap()
            .entry(seg.clone())
            .or_insert_with(|| json!({}));
    }
    if let Some(map) = cur.as_object_mut() {
        map.insert(segs[segs.len() - 1].clone(), value);
    }
}
