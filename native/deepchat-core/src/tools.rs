use crate::files::html_to_markdown;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use dim_agent_capabilities::agent_loop::narrative;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::future::Future;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

const MAX_EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_BATCH_STEPS: usize = 64;
const MAX_SEARCH_RESULTS: usize = 32;
const DEFAULT_READ_MAX_CHARS: usize = 64_000;
const MAX_WEB_FETCH_BYTES: usize = 2 * 1024 * 1024;

const EMBEDDED_RUNTIME_VERSIONS: &str = include_str!("../../../resources/runtime-versions.json");
const NODE_OFFICIAL_DIST: &str = "https://nodejs.org/dist/";
const NODE_MIRROR_DIST: &str = "https://npmmirror.com/mirrors/node/";
const NODE_OCR_MODULE_ABI: u32 = 137;
const NODE_OCR_MIN_VER: (u32, u32, u32) = (24, 22, 1);
const NODE_OCR_MAX_VER: (u32, u32, u32) = (25, 0, 0);
const TOOLCHAIN_PROBE_TIMEOUT_MS: u64 = 5_000;
const TOOLCHAIN_DOWNLOAD_PROBE_TIMEOUT_SECS: u64 = 4;
const TOOLCHAIN_DOWNLOAD_STALL_TIMEOUT_SECS: u64 = 60;
const TOOLCHAIN_PROGRESS_THROTTLE_MS: u64 = 150;
const NVM_VERSION_SCAN_LIMIT: usize = 32;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeArtifactEntry {
    pub filename: String,
    pub archive_sha256: String,
    #[serde(default)]
    pub executable_sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeVersionsCatalog {
    pub node: String,
    pub uv: String,
    pub cloudflared: String,
    pub artifact_versions: HashMap<String, String>,
    pub node_artifacts: HashMap<String, RuntimeArtifactEntry>,
    pub uv_artifacts: HashMap<String, RuntimeArtifactEntry>,
    pub cloudflared_artifacts: HashMap<String, RuntimeArtifactEntry>,
}

impl RuntimeVersionsCatalog {
    pub fn parse(raw: &str) -> Result<Self, String> {
        serde_json::from_str(raw).map_err(|e| format!("invalid runtime-versions.json: {e}"))
    }

    pub fn embedded() -> Self {
        Self::parse(EMBEDDED_RUNTIME_VERSIONS)
            .expect("embedded resources/runtime-versions.json must be valid JSON")
    }

    pub fn version_for(&self, kind: &str) -> Option<&str> {
        match kind {
            "node" => Some(&self.node),
            "uv" => Some(&self.uv),
            "cloudflared" => Some(&self.cloudflared),
            _ => None,
        }
    }

    pub fn resolve_artifact(
        &self,
        kind: &str,
        platform: &str,
        arch: &str,
    ) -> Result<ToolchainArtifactSpec, ToolchainDownloadErr> {
        if !matches!(platform, "darwin" | "linux" | "win32") || !matches!(arch, "arm64" | "x64") {
            return Err(ToolchainDownloadErr::new(
                "unsupported_platform",
                format!("{kind} has no official artifact for {platform}-{arch}"),
            ));
        }
        let Some(version) = self.version_for(kind) else {
            return Err(ToolchainDownloadErr::new(
                "unsupported_platform",
                format!("Unsupported toolchain kind: {kind}"),
            ));
        };
        let target = format!("{platform}-{arch}");
        let entry = match kind {
            "node" => self.node_artifacts.get(&target),
            "uv" => self.uv_artifacts.get(&target),
            "cloudflared" => self.cloudflared_artifacts.get(&target),
            _ => None,
        };
        let version_matches = self
            .artifact_versions
            .get(kind)
            .map(String::as_str)
            == Some(version);
        let Some(entry) = entry else {
            return Err(ToolchainDownloadErr::new(
                "unsupported_platform",
                format!("{kind} has no official artifact for {target}"),
            ));
        };
        if !version_matches
            || entry.filename.trim().is_empty()
            || entry.archive_sha256.len() != 64
            || !entry.archive_sha256.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(ToolchainDownloadErr::new(
                "unsupported_platform",
                format!("{kind} artifact metadata invalid for {target}"),
            ));
        }

        let (official_url, mirror_url) = match kind {
            "node" => (
                format!("{NODE_OFFICIAL_DIST}{version}/{}", entry.filename),
                Some(format!("{NODE_MIRROR_DIST}{version}/{}", entry.filename)),
            ),
            "uv" => (
                format!(
                    "https://github.com/astral-sh/uv/releases/download/{version}/{}",
                    entry.filename
                ),
                None,
            ),
            "cloudflared" => (
                format!(
                    "https://github.com/cloudflare/cloudflared/releases/download/{version}/{}",
                    entry.filename
                ),
                None,
            ),
            _ => unreachable!(),
        };

        Ok(ToolchainArtifactSpec {
            kind: kind.to_string(),
            version: version.to_string(),
            platform: platform.to_string(),
            arch: arch.to_string(),
            filename: entry.filename.clone(),
            official_url,
            mirror_url,
            archive_sha256: entry.archive_sha256.to_ascii_lowercase(),
            executable_sha256: entry
                .executable_sha256
                .as_ref()
                .map(|s| s.to_ascii_lowercase()),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ToolchainArtifactSpec {
    pub kind: String,
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub filename: String,
    pub official_url: String,
    pub mirror_url: Option<String>,
    pub archive_sha256: String,
    pub executable_sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ToolchainDownloadErr {
    pub reason: &'static str,
    pub message: String,
}

impl ToolchainDownloadErr {
    pub fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
struct ResolvedNode {
    #[allow(dead_code)]
    root_dir: PathBuf,
    bin_dir: PathBuf,
    node: PathBuf,
    npm: PathBuf,
    npx: PathBuf,
    corepack: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct ResolvedUv {
    #[allow(dead_code)]
    root_dir: PathBuf,
    bin_dir: PathBuf,
    uv: PathBuf,
    uvx: PathBuf,
}

#[derive(Debug, Clone)]
struct ResolvedCloudflared {
    #[allow(dead_code)]
    root_dir: PathBuf,
    bin_dir: PathBuf,
    cloudflared: PathBuf,
}

#[derive(Debug, Clone)]
enum ProbeOutcome<T> {
    Complete(T),
    Incomplete,
    Missing,
}

#[derive(Debug, Clone)]
struct CachedProbe {
    stamp: u128,
    version: Option<String>,
    node_abi: Option<u32>,
}

#[derive(Debug, Clone)]
struct StoredSelection {
    source: String,
    version: Option<String>,
    custom_path: Option<String>,
    explicit: bool,
}

impl StoredSelection {
    fn to_public_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("source".into(), json!(self.source));
        if let Some(ref v) = self.version {
            if !v.is_empty() {
                map.insert("version".into(), json!(v));
            }
        }
        if let Some(ref cp) = self.custom_path {
            if !cp.is_empty() {
                map.insert("customPath".into(), json!(cp));
            }
        }
        Value::Object(map)
    }

    fn to_persisted_json(&self) -> Value {
        let mut val = self.to_public_json();
        if self.explicit {
            if let Some(map) = val.as_object_mut() {
                map.insert("explicit".into(), json!(true));
            }
        }
        val
    }
}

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
    server_name: &'static str,
    server_icon: &'static str,
    server_description: &'static str,
    effect: &'static str,
    mode: &'static str,
    description: &'static str,
    input_signature: &'static str,
    call_example: &'static str,
    parameters: Value,
}

pub(crate) fn canonicalize_tool_name(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed {
        "exec_stop" | "processes" => "process".into(),
        "exec_command" | "run_command" | "shell" | "bash" => "exec".into(),
        "question" | "deepchat_question" => "ask_user".into(),
        "cronjob" => "schedule".into(),
        "deepchat_subagents" | "subagent_orchestrator" => "agent".into(),
        other => {
            if let Some(rest) = other.strip_prefix("deepchat_mcp_cua_") {
                format!("deepchat_mcp_freefall_{rest}")
            } else {
                other.to_string()
            }
        }
    }
}

// One Electron preference can cover several native tools. Share the expansion
// with the composer without turning preference names into executable aliases.
static DISABLED_TOOL_ALIASES: LazyLock<HashMap<&str, Vec<&str>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../src/shared/lib/disabledToolAliases.json"
    ))
    .expect("invalid embedded tool preference aliases")
});

pub(crate) fn is_tool_disabled(raw_name: &str, disabled: &HashSet<String>) -> bool {
    let name = raw_name.trim();
    disabled.contains(name)
        || disabled.contains(&canonicalize_tool_name(name))
        || DISABLED_TOOL_ALIASES
            .get(name)
            .is_some_and(|targets| targets.iter().any(|tool| disabled.contains(*tool)))
}

pub(crate) fn canonicalize_disabled_tool_names(raw: &[String]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(targets) = DISABLED_TOOL_ALIASES.get(trimmed) {
            set.extend(targets.iter().map(|name| name.to_string()));
        } else {
            set.insert(canonicalize_tool_name(trimmed));
        }
    }
    set.into_iter().collect()
}

pub(crate) fn is_orchestration_tool(name: &str) -> bool {
    matches!(
        name,
        "agent" | "branch" | "goal_update" | "member_approval_allow" | "member_approval_reject"
    )
}

pub(crate) fn is_builtin_tool_allowed_for_mode(
    name: &str,
    tool_mode: &str,
    allow_orchestration: bool,
    allow_image_generation: bool,
) -> bool {
    let canon = canonicalize_tool_name(name);
    if is_orchestration_tool(&canon) {
        return allow_orchestration && tool_mode != "minimal";
    }
    if canon == "image_generate" {
        return allow_image_generation;
    }
    if matches!(
        canon.as_str(),
        "write_file" | "edit_text" | "exec" | "exec_command" | "process" | "skill_manage"
    ) {
        return tool_mode != "minimal";
    }
    true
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
    install_in_flight: Arc<Mutex<HashMap<String, watch::Sender<Option<Result<Value, String>>>>>>,
    install_progress: Arc<Mutex<HashMap<String, Value>>>,
    demanded_missing: Arc<Mutex<HashMap<String, String>>>,
    probe_cache: Arc<Mutex<HashMap<PathBuf, CachedProbe>>>,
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
            install_in_flight: Arc::new(Mutex::new(HashMap::new())),
            install_progress: Arc::new(Mutex::new(HashMap::new())),
            demanded_missing: Arc::new(Mutex::new(HashMap::new())),
            probe_cache: Arc::new(Mutex::new(HashMap::new())),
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

    /// Returns all built-in Agent tools formatted as strict `MCPToolDefinition` items (`source: "agent"`).
    pub fn list_builtin_tool_definitions(&self) -> Vec<Value> {
        builtin_tool_specs()
            .into_iter()
            .map(builtin_spec_to_mcp_definition)
            .collect()
    }

    /// Returns built-in Agent tools filtered by effective tool mode and session capabilities.
    pub fn list_builtin_tool_definitions_for_context(
        &self,
        tool_mode: &str,
        allow_orchestration: bool,
        allow_image_generation: bool,
    ) -> Vec<Value> {
        builtin_tool_specs()
            .into_iter()
            .filter(|spec| {
                is_builtin_tool_allowed_for_mode(
                    spec.name,
                    tool_mode,
                    allow_orchestration,
                    allow_image_generation,
                )
            })
            .map(builtin_spec_to_mcp_definition)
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
        // Prepend resolved DeepChat-managed/bundled/custom toolchain bin dirs to PATH so agent
        // shell commands automatically find `node`, `npm`, `npx`, `uv`, `uvx`, and `cloudflared`.
        let effective_path = self.augmented_path_env(
            extra_env
                .get("PATH")
                .or_else(|| extra_env.get("Path"))
                .map(String::as_str),
        );
        #[cfg(windows)]
        let resolved_program_buf = resolve_windows_program_with_path(program, Some(&effective_path))
            .map_err(|e| format!("failed resolving `{program}`: {e}"))?;
        #[cfg(windows)]
        let mut cmd = Command::new(&resolved_program_buf);
        #[cfg(not(windows))]
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();

        // Minimal safe baseline environment (zero secret inheritance!)
        for key in [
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
        if !effective_path.is_empty() {
            cmd.env("PATH", &effective_path);
            #[cfg(windows)]
            cmd.env("Path", &effective_path);
        }
        for (k, v) in extra_env {
            if k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("path")) {
                continue;
            }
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
        cmd.kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning `{program}`: {e}"))?;
        let run_key = format!("exec-{}", uuid::Uuid::new_v4());
        let child_pid = child.id();
        if let (Some(pid), Ok(mut g)) = (child_pid, self.active_pids.lock()) {
            g.insert(run_key.clone(), pid);
        }
        let mut pid_guard = ActivePidGuard {
            active_pids: Arc::clone(&self.active_pids),
            run_key: run_key.clone(),
            pid: child_pid,
            armed: true,
        };

        // Keep draining both pipes even when the capture budget has been exhausted.
        // Inherited writers must share the child's deadline. Dropping the joined
        // future on timeout also closes our readers without detached tasks.
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let out = child.stdout.take();
        let err = child.stderr.take();
        let timeout = Duration::from_millis(timeout_ms.clamp(100, 600_000));
        let result = tokio::time::timeout(timeout.saturating_sub(started.elapsed()), async {
            tokio::try_join!(
                child.wait(),
                drain_exec_output(out, &mut stdout),
                drain_exec_output(err, &mut stderr)
            )
        })
        .await;
        let (exit_code, timed_out, truncated) = match result {
            Ok(Ok((status, out_trunc, err_trunc))) => {
                (status.code().unwrap_or(-1), false, out_trunc || err_trunc)
            }
            Ok(Err(e)) => return Err(format!("exec wait or pipe read failed: {e}")),
            Err(_) => {
                #[cfg(unix)]
                if let Some(pid) = child_pid {
                    kill_process_tree(pid);
                }
                let _ = child.kill().await;
                (-1, true, true)
            }
        };
        pid_guard.disarm();

        Ok(ExecCommandResult {
            exit_code,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            timed_out,
            truncated,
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

    pub fn load_runtime_versions(&self) -> RuntimeVersionsCatalog {
        if let Ok(guard) = self.ctx.read() {
            if let Some(ctx) = guard.as_ref() {
                if let Some(path) = ctx.resolve_resource("runtime-versions.json") {
                    if let Ok(raw) = std::fs::read_to_string(&path) {
                        if let Ok(cat) = RuntimeVersionsCatalog::parse(&raw) {
                            return cat;
                        }
                    }
                }
            }
        }
        let app_candidate = self.app_path.join("resources").join("runtime-versions.json");
        if let Ok(raw) = std::fs::read_to_string(&app_candidate) {
            if let Ok(cat) = RuntimeVersionsCatalog::parse(&raw) {
                return cat;
            }
        }
        RuntimeVersionsCatalog::embedded()
    }

    fn detection_path_dirs(&self) -> Vec<PathBuf> {
        augmented_detection_path_dirs(
            user_home_dir().as_deref(),
            std::env::var_os("PATH").as_deref(),
            current_toolchain_platform(),
        )
    }

    fn bundled_kind_roots(&self, kind: &str) -> Vec<PathBuf> {
        let rel = format!("runtime/{kind}");
        let mut roots = Vec::new();
        if let Ok(guard) = self.ctx.read() {
            if let Some(ctx) = guard.as_ref() {
                if let Some(found) = ctx.resolve_resource(&rel) {
                    if found.is_dir() {
                        roots.push(found);
                    }
                }
            }
        }
        for candidate in [
            self.app_path.join(&rel),
            self.app_path.join("resources").join(&rel),
        ] {
            if candidate.is_dir() && !roots.contains(&candidate) {
                roots.push(candidate);
            }
        }
        roots
    }

    fn managed_root_dir(&self) -> PathBuf {
        self.storage.user_data_dir.join("toolchains")
    }

    fn managed_kind_root(&self, kind: &str, version: &str) -> Result<PathBuf, ToolchainDownloadErr> {
        let safe_ver = assert_safe_toolchain_version(version)?;
        Ok(self.managed_root_dir().join(kind).join(safe_ver))
    }

    fn download_staging_dir(
        &self,
        kind: &str,
        version: &str,
    ) -> Result<PathBuf, ToolchainDownloadErr> {
        let safe_ver = assert_safe_toolchain_version(version)?;
        Ok(self
            .managed_root_dir()
            .join("download")
            .join(format!("{kind}-{safe_ver}")))
    }

    fn probe_bundled_node(&self) -> ProbeOutcome<ResolvedNode> {
        let mut saw_incomplete = false;
        for root in self.bundled_kind_roots("node") {
            match probe_node_root(&root, false) {
                ProbeOutcome::Complete(r) => return ProbeOutcome::Complete(r),
                ProbeOutcome::Incomplete => saw_incomplete = true,
                ProbeOutcome::Missing => {}
            }
        }
        if saw_incomplete {
            ProbeOutcome::Incomplete
        } else {
            ProbeOutcome::Missing
        }
    }

    fn probe_bundled_uv(&self) -> ProbeOutcome<ResolvedUv> {
        let mut saw_incomplete = false;
        for root in self.bundled_kind_roots("uv") {
            match probe_uv_root(&root) {
                ProbeOutcome::Complete(r) => return ProbeOutcome::Complete(r),
                ProbeOutcome::Incomplete => saw_incomplete = true,
                ProbeOutcome::Missing => {}
            }
        }
        if saw_incomplete {
            ProbeOutcome::Incomplete
        } else {
            ProbeOutcome::Missing
        }
    }

    fn probe_bundled_cloudflared(&self) -> ProbeOutcome<ResolvedCloudflared> {
        for root in self.bundled_kind_roots("cloudflared") {
            if let ProbeOutcome::Complete(r) = probe_cloudflared_path(&root) {
                return ProbeOutcome::Complete(r);
            }
        }
        ProbeOutcome::Missing
    }

    fn probe_managed_node(&self, version: Option<&str>) -> ProbeOutcome<ResolvedNode> {
        let catalog = self.load_runtime_versions();
        let target_ver = version.unwrap_or(&catalog.node);
        let mut saw_incomplete = false;
        if let Ok(ver_dir) = self.managed_kind_root("node", target_ver) {
            match probe_node_root(&ver_dir, true) {
                ProbeOutcome::Complete(r) => return ProbeOutcome::Complete(r),
                ProbeOutcome::Incomplete => saw_incomplete = true,
                ProbeOutcome::Missing => {}
            }
        }
        // Legacy unversioned layout `<userData>/toolchains/node/[bin/]node`
        let legacy_dir = self.managed_root_dir().join("node");
        if has_direct_exe(&legacy_dir, node_exe_name()) {
            match probe_node_root(&legacy_dir, false) {
                ProbeOutcome::Complete(r) => return ProbeOutcome::Complete(r),
                ProbeOutcome::Incomplete => saw_incomplete = true,
                ProbeOutcome::Missing => {}
            }
        }
        if saw_incomplete {
            ProbeOutcome::Incomplete
        } else {
            ProbeOutcome::Missing
        }
    }

    fn probe_managed_uv(&self, version: Option<&str>) -> ProbeOutcome<ResolvedUv> {
        let catalog = self.load_runtime_versions();
        let target_ver = version.unwrap_or(&catalog.uv);
        let mut saw_incomplete = false;
        if let Ok(ver_dir) = self.managed_kind_root("uv", target_ver) {
            match probe_uv_root(&ver_dir) {
                ProbeOutcome::Complete(r) => return ProbeOutcome::Complete(r),
                ProbeOutcome::Incomplete => saw_incomplete = true,
                ProbeOutcome::Missing => {}
            }
        }
        // Legacy unversioned layout `<userData>/toolchains/uv/[bin/]uv`
        let legacy_dir = self.managed_root_dir().join("uv");
        if has_direct_exe(&legacy_dir, uv_exe_name()) || has_direct_exe(&legacy_dir, uvx_exe_name()) {
            match probe_uv_root(&legacy_dir) {
                ProbeOutcome::Complete(r) => return ProbeOutcome::Complete(r),
                ProbeOutcome::Incomplete => saw_incomplete = true,
                ProbeOutcome::Missing => {}
            }
        }
        if saw_incomplete {
            ProbeOutcome::Incomplete
        } else {
            ProbeOutcome::Missing
        }
    }

    fn probe_managed_cloudflared(&self, version: Option<&str>) -> ProbeOutcome<ResolvedCloudflared> {
        let catalog = self.load_runtime_versions();
        let target_ver = version.unwrap_or(&catalog.cloudflared);
        if let Ok(ver_dir) = self.managed_kind_root("cloudflared", target_ver) {
            if let ProbeOutcome::Complete(r) = probe_cloudflared_path(&ver_dir) {
                return ProbeOutcome::Complete(r);
            }
        }
        let legacy_dir = self.managed_root_dir().join("cloudflared");
        if has_direct_exe(&legacy_dir, cloudflared_exe_name()) {
            return probe_cloudflared_path(&legacy_dir);
        }
        ProbeOutcome::Missing
    }

    fn derive_default_selection(&self, kind: &str, dirs: &[PathBuf]) -> StoredSelection {
        let bundled_ok = match kind {
            "node" => matches!(self.probe_bundled_node(), ProbeOutcome::Complete(_)),
            "uv" => matches!(self.probe_bundled_uv(), ProbeOutcome::Complete(_)),
            "cloudflared" => matches!(self.probe_bundled_cloudflared(), ProbeOutcome::Complete(_)),
            _ => false,
        };
        if bundled_ok {
            return StoredSelection {
                source: "bundled".into(),
                version: None,
                custom_path: None,
                explicit: false,
            };
        }
        let system_ok = match kind {
            "node" => matches!(probe_system_node(dirs), ProbeOutcome::Complete(_)),
            "uv" => matches!(probe_system_uv(dirs), ProbeOutcome::Complete(_)),
            "cloudflared" => matches!(probe_system_cloudflared(dirs), ProbeOutcome::Complete(_)),
            _ => false,
        };
        if system_ok {
            return StoredSelection {
                source: "system".into(),
                version: None,
                custom_path: None,
                explicit: false,
            };
        }
        StoredSelection {
            source: "unconfigured".into(),
            version: None,
            custom_path: None,
            explicit: false,
        }
    }

    fn load_persisted_toolchain_raw(&self) -> Option<Value> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "toolchains.state"))
        })
        .ok()
        .flatten()
    }

    fn parse_stored_selection(raw: Option<&Value>) -> Option<StoredSelection> {
        let obj = raw?.as_object()?;
        let src = obj.get("source")?.as_str()?;
        if !matches!(src, "bundled" | "managed" | "system" | "custom" | "unconfigured") {
            return None;
        }
        let version = obj
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let custom_path = obj
            .get("customPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let explicit = obj
            .get("explicit")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Some(StoredSelection {
            source: src.to_string(),
            version,
            custom_path,
            explicit,
        })
    }

    fn selection_for_kind(
        &self,
        kind: &str,
        raw_state: Option<&Value>,
        dirs: &[PathBuf],
    ) -> (StoredSelection, bool) {
        if let Some(sel) = Self::parse_stored_selection(raw_state.and_then(|v| v.get(kind))) {
            return (sel, false);
        }
        (self.derive_default_selection(kind, dirs), true)
    }

    fn load_public_toolchain_state(&self) -> Value {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let (node, _) = self.selection_for_kind("node", raw.as_ref(), &dirs);
        let (uv, _) = self.selection_for_kind("uv", raw.as_ref(), &dirs);
        let (cloudflared, _) = self.selection_for_kind("cloudflared", raw.as_ref(), &dirs);
        json!({
            "schemaVersion": 1,
            "node": node.to_public_json(),
            "uv": uv.to_public_json(),
            "cloudflared": cloudflared.to_public_json(),
        })
    }

    fn write_kind_selection(&self, kind: &str, selection: StoredSelection) -> Value {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let mut node = self.selection_for_kind("node", raw.as_ref(), &dirs).0;
        let mut uv = self.selection_for_kind("uv", raw.as_ref(), &dirs).0;
        let mut cloudflared = self
            .selection_for_kind("cloudflared", raw.as_ref(), &dirs)
            .0;
        match kind {
            "node" => node = selection,
            "uv" => uv = selection,
            "cloudflared" => cloudflared = selection,
            _ => {}
        }
        let persisted = json!({
            "schemaVersion": 1,
            "node": node.to_persisted_json(),
            "uv": uv.to_persisted_json(),
            "cloudflared": cloudflared.to_persisted_json(),
        });
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "toolchains.state", &persisted, false)
        });
        if let Ok(mut cache) = self.probe_cache.lock() {
            cache.clear();
        }
        self.emit("toolchains.changed", json!({ "version": now_ms() }));
        json!({
            "schemaVersion": 1,
            "node": node.to_public_json(),
            "uv": uv.to_public_json(),
            "cloudflared": cloudflared.to_public_json(),
        })
    }

    fn probe_node_for_selection(
        &self,
        sel: &StoredSelection,
        dirs: &[PathBuf],
    ) -> ProbeOutcome<ResolvedNode> {
        match sel.source.as_str() {
            "bundled" => self.probe_bundled_node(),
            "managed" => self.probe_managed_node(sel.version.as_deref()),
            "system" => probe_system_node(dirs),
            "custom" => sel
                .custom_path
                .as_deref()
                .map(probe_custom_node)
                .unwrap_or(ProbeOutcome::Missing),
            _ => ProbeOutcome::Missing,
        }
    }

    fn probe_uv_for_selection(
        &self,
        sel: &StoredSelection,
        dirs: &[PathBuf],
    ) -> ProbeOutcome<ResolvedUv> {
        match sel.source.as_str() {
            "bundled" => self.probe_bundled_uv(),
            "managed" => self.probe_managed_uv(sel.version.as_deref()),
            "system" => probe_system_uv(dirs),
            "custom" => sel
                .custom_path
                .as_deref()
                .map(probe_custom_uv)
                .unwrap_or(ProbeOutcome::Missing),
            _ => ProbeOutcome::Missing,
        }
    }

    fn probe_cloudflared_for_selection(
        &self,
        sel: &StoredSelection,
        dirs: &[PathBuf],
    ) -> ProbeOutcome<ResolvedCloudflared> {
        match sel.source.as_str() {
            "bundled" => self.probe_bundled_cloudflared(),
            "managed" => self.probe_managed_cloudflared(sel.version.as_deref()),
            "system" => probe_system_cloudflared(dirs),
            "custom" => sel
                .custom_path
                .as_deref()
                .map(|p| probe_custom_cloudflared(p))
                .unwrap_or(ProbeOutcome::Missing),
            _ => ProbeOutcome::Missing,
        }
    }

    fn resolve_node_active(&self) -> Option<ResolvedNode> {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let (sel, _) = self.selection_for_kind("node", raw.as_ref(), &dirs);
        let outcome = if sel.source == "unconfigured" {
            probe_system_node(&dirs)
        } else {
            self.probe_node_for_selection(&sel, &dirs)
        };
        match outcome {
            ProbeOutcome::Complete(r) => {
                self.clear_demanded_missing("node");
                Some(r)
            }
            ProbeOutcome::Incomplete => {
                self.record_demanded_missing("node", "incomplete");
                None
            }
            ProbeOutcome::Missing => {
                let reason = if sel.source == "unconfigured" {
                    "unconfigured"
                } else if sel.source == "custom" {
                    "path_invalid"
                } else {
                    "missing"
                };
                self.record_demanded_missing("node", reason);
                None
            }
        }
    }

    fn resolve_uv_active(&self) -> Option<ResolvedUv> {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let (sel, _) = self.selection_for_kind("uv", raw.as_ref(), &dirs);
        let outcome = if sel.source == "unconfigured" {
            probe_system_uv(&dirs)
        } else {
            self.probe_uv_for_selection(&sel, &dirs)
        };
        match outcome {
            ProbeOutcome::Complete(r) => {
                self.clear_demanded_missing("uv");
                Some(r)
            }
            ProbeOutcome::Incomplete => {
                self.record_demanded_missing("uv", "incomplete");
                None
            }
            ProbeOutcome::Missing => {
                let reason = if sel.source == "unconfigured" {
                    "unconfigured"
                } else if sel.source == "custom" {
                    "path_invalid"
                } else {
                    "missing"
                };
                self.record_demanded_missing("uv", reason);
                None
            }
        }
    }

    fn resolve_cloudflared_active(&self) -> Option<ResolvedCloudflared> {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let (sel, _) = self.selection_for_kind("cloudflared", raw.as_ref(), &dirs);
        let outcome = if sel.source == "unconfigured" {
            probe_system_cloudflared(&dirs)
        } else {
            self.probe_cloudflared_for_selection(&sel, &dirs)
        };
        match outcome {
            ProbeOutcome::Complete(r) => {
                self.clear_demanded_missing("cloudflared");
                Some(r)
            }
            ProbeOutcome::Incomplete => {
                self.record_demanded_missing("cloudflared", "incomplete");
                None
            }
            ProbeOutcome::Missing => {
                let reason = if sel.source == "unconfigured" {
                    "unconfigured"
                } else if sel.source == "custom" {
                    "path_invalid"
                } else {
                    "missing"
                };
                self.record_demanded_missing("cloudflared", reason);
                None
            }
        }
    }

    /// Resolves the active executable for `kind` (`node`, `uv`, `cloudflared`), honoring
    /// `managed` / `bundled` / `system` / `custom`, with smart auto-fallback to `system`
    /// when selection is `unconfigured` and a valid system binary exists.
    pub fn resolve_binary(&self, kind: &str) -> Option<PathBuf> {
        match kind {
            "node" => self.resolve_node_active().map(|r| r.node),
            "uv" => self.resolve_uv_active().map(|r| r.uv),
            "cloudflared" => self.resolve_cloudflared_active().map(|r| r.cloudflared),
            _ => None,
        }
    }

    /// Alias kept for existing callers (e.g. `McpService`).
    pub fn resolve_toolchain_binary(&self, kind: &str) -> Option<PathBuf> {
        self.resolve_binary(kind)
    }

    /// Returns bin directories of resolved `uv`, `node`, and `cloudflared` toolchains
    /// so child processes can prepend them to `PATH`.
    pub fn resolved_bin_dirs(&self) -> Vec<PathBuf> {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let mut out: Vec<PathBuf> = Vec::new();

        let mut push_unique = |dir: PathBuf| {
            if !out.contains(&dir) {
                out.push(dir);
            }
        };

        let (uv_sel, _) = self.selection_for_kind("uv", raw.as_ref(), &dirs);
        let uv_res = if uv_sel.source == "unconfigured" {
            probe_system_uv(&dirs)
        } else {
            self.probe_uv_for_selection(&uv_sel, &dirs)
        };
        if let ProbeOutcome::Complete(r) = uv_res {
            push_unique(r.bin_dir);
        }

        let (node_sel, _) = self.selection_for_kind("node", raw.as_ref(), &dirs);
        let node_res = if node_sel.source == "unconfigured" {
            probe_system_node(&dirs)
        } else {
            self.probe_node_for_selection(&node_sel, &dirs)
        };
        if let ProbeOutcome::Complete(r) = node_res {
            push_unique(r.bin_dir);
        }

        let (cf_sel, _) = self.selection_for_kind("cloudflared", raw.as_ref(), &dirs);
        let cf_res = if cf_sel.source == "unconfigured" {
            probe_system_cloudflared(&dirs)
        } else {
            self.probe_cloudflared_for_selection(&cf_sel, &dirs)
        };
        if let ProbeOutcome::Complete(r) = cf_res {
            push_unique(r.bin_dir);
        }

        out
    }

    /// Maps bare `node`, `npm`, `npx`, `corepack`, `uv`, `uvx`, `cloudflared` commands
    /// to their resolved absolute path when available.
    pub fn rewrite_command(&self, command: &str) -> String {
        let trimmed = command.trim();
        if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') {
            return command.to_string();
        }
        let normalized = normalize_bare_command_name(trimmed);
        let resolved = match normalized.as_str() {
            "node" => self.resolve_node_active().map(|r| r.node),
            "npm" => self.resolve_node_active().map(|r| r.npm),
            "npx" => self.resolve_node_active().map(|r| r.npx),
            "corepack" => self.resolve_node_active().and_then(|r| r.corepack),
            "uv" => self.resolve_uv_active().map(|r| r.uv),
            "uvx" => self.resolve_uv_active().map(|r| r.uvx),
            "cloudflared" => self.resolve_cloudflared_active().map(|r| r.cloudflared),
            _ => None,
        };
        resolved
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| command.to_string())
    }

    /// Resolves any command binary (managed/bundled/custom toolchain commands first,
    /// falling back to augmented GUI `PATH`).
    pub fn resolve_command_binary(&self, command: &str) -> Option<PathBuf> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return None;
        }
        let path_candidate = Path::new(trimmed);
        if trimmed.contains('/') || trimmed.contains('\\') {
            return is_executable_file(path_candidate).then(|| path_candidate.to_path_buf());
        }
        let normalized = normalize_bare_command_name(trimmed);
        match normalized.as_str() {
            "node" => return self.resolve_node_active().map(|r| r.node),
            "npm" => return self.resolve_node_active().map(|r| r.npm),
            "npx" => return self.resolve_node_active().map(|r| r.npx),
            "corepack" => return self.resolve_node_active().and_then(|r| r.corepack),
            "uv" => return self.resolve_uv_active().map(|r| r.uv),
            "uvx" => return self.resolve_uv_active().map(|r| r.uvx),
            "cloudflared" => return self.resolve_cloudflared_active().map(|r| r.cloudflared),
            _ => {}
        }
        let dirs = self.detection_path_dirs();
        find_on_dirs(trimmed, &dirs, true)
    }

    /// Builds a `PATH` string with resolved toolchain bin dirs prepended ahead of `base_path`
    /// (or process `PATH` + well-known GUI directories).
    pub fn augmented_path_env(&self, base_path: Option<&str>) -> String {
        let mut combined = self.resolved_bin_dirs();
        let base_os = base_path
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("PATH"));
        for dir in augmented_detection_path_dirs(
            user_home_dir().as_deref(),
            base_os.as_deref(),
            current_toolchain_platform(),
        ) {
            if !combined.contains(&dir) {
                combined.push(dir);
            }
        }
        std::env::join_paths(combined)
            .map(|os| os.to_string_lossy().into_owned())
            .unwrap_or_else(|_| base_path.unwrap_or("").to_string())
    }

    fn record_demanded_missing(&self, kind: &str, reason: &str) {
        let changed = if let Ok(mut g) = self.demanded_missing.lock() {
            let prev = g.insert(kind.to_string(), reason.to_string());
            prev.as_deref() != Some(reason)
        } else {
            false
        };
        if changed {
            self.emit_missing_snapshot();
        }
    }

    fn clear_demanded_missing(&self, kind: &str) {
        let changed = if let Ok(mut g) = self.demanded_missing.lock() {
            g.remove(kind).is_some()
        } else {
            false
        };
        if changed {
            self.emit_missing_snapshot();
        }
    }

    fn emit_missing_snapshot(&self) {
        let snap = self.build_status_snapshot();
        let missing = snap.get("missing").cloned().unwrap_or_else(|| json!([]));
        self.emit(
            "toolchains.missing",
            json!({ "missing": missing, "version": now_ms() }),
        );
    }

    fn set_install_progress(
        &self,
        kind: &str,
        phase: &str,
        received_bytes: u64,
        total_bytes: Option<u64>,
        error: Option<&str>,
    ) {
        let status_entry = json!({
            "kind": kind,
            "phase": phase,
            "receivedBytes": received_bytes,
            "totalBytes": total_bytes,
            "error": error,
        });
        if let Ok(mut g) = self.install_progress.lock() {
            if phase == "idle" && error.is_none() {
                g.remove(kind);
            } else {
                g.insert(kind.to_string(), status_entry);
            }
        }
        self.emit(
            "toolchains.progress",
            json!({
                "kind": kind,
                "phase": phase,
                "receivedBytes": received_bytes,
                "totalBytes": total_bytes,
                "error": error,
                "version": now_ms(),
            }),
        );
    }

    fn probe_cached_node(&self, path: &Path) -> (Option<String>, Option<u32>) {
        let stamp = file_mtime_stamp(path);
        if let Ok(g) = self.probe_cache.lock() {
            if let Some(hit) = g.get(path) {
                if hit.stamp == stamp {
                    return (hit.version.clone(), hit.node_abi);
                }
            }
        }
        let (version, abi) = probe_node_version_and_abi(path);
        if let Ok(mut g) = self.probe_cache.lock() {
            g.insert(
                path.to_path_buf(),
                CachedProbe {
                    stamp,
                    version: version.clone(),
                    node_abi: abi,
                },
            );
        }
        (version, abi)
    }

    fn probe_cached_version(&self, kind: &str, path: &Path) -> Option<String> {
        let stamp = file_mtime_stamp(path);
        if let Ok(g) = self.probe_cache.lock() {
            if let Some(hit) = g.get(path) {
                if hit.stamp == stamp {
                    return hit.version.clone();
                }
            }
        }
        let version = match kind {
            "uv" => probe_uv_version(path),
            "cloudflared" => probe_cloudflared_version(path),
            _ => probe_binary_version_with_timeout(path),
        };
        if let Ok(mut g) = self.probe_cache.lock() {
            g.insert(
                path.to_path_buf(),
                CachedProbe {
                    stamp,
                    version: version.clone(),
                    node_abi: None,
                },
            );
        }
        version
    }

    fn build_toolchain_kind_status(
        &self,
        kind: &str,
        raw_state: Option<&Value>,
        dirs: &[PathBuf],
    ) -> Value {
        let catalog = self.load_runtime_versions();
        let (selection, derived) = self.selection_for_kind(kind, raw_state, dirs);
        let managed_ver = selection
            .version
            .as_deref()
            .or_else(|| catalog.version_for(kind));

        let (bundled_available, managed_available, sys_json, availability, reason, resolved_path, resolved_version, ocr_compatible) =
            match kind {
                "node" => {
                    let bundled_ok = matches!(self.probe_bundled_node(), ProbeOutcome::Complete(_));
                    let managed_ok =
                        matches!(self.probe_managed_node(managed_ver), ProbeOutcome::Complete(_));
                    let sys = match probe_system_node(dirs) {
                        ProbeOutcome::Complete(rn) => {
                            let (v, _) = self.probe_cached_node(&rn.node);
                            Some(json!({
                                "path": rn.node.display().to_string(),
                                "version": v,
                            }))
                        }
                        _ => None,
                    };
                    if selection.source == "unconfigured" {
                        (
                            bundled_ok,
                            managed_ok,
                            sys,
                            "unconfigured",
                            Some("unconfigured"),
                            None,
                            None,
                            json!(false),
                        )
                    } else {
                        match self.probe_node_for_selection(&selection, dirs) {
                            ProbeOutcome::Complete(rn) => {
                                let (mut ver, mut abi) = self.probe_cached_node(&rn.node);
                                if selection.source == "bundled" {
                                    if ver.is_none() {
                                        ver = Some(catalog.node.clone());
                                    }
                                    if abi.is_none() {
                                        abi = Some(NODE_OCR_MODULE_ABI);
                                    }
                                } else if selection.source == "managed" && ver.is_none() {
                                    ver = selection.version.clone().or_else(|| Some(catalog.node.clone()));
                                }
                                let ocr_ok = ver
                                    .as_deref()
                                    .is_some_and(|v| is_node_version_ocr_compatible(v, abi));
                                (
                                    bundled_ok,
                                    managed_ok,
                                    sys,
                                    "ready",
                                    None,
                                    Some(rn.node),
                                    ver,
                                    json!(ocr_ok),
                                )
                            }
                            ProbeOutcome::Incomplete => (
                                bundled_ok,
                                managed_ok,
                                sys,
                                "incomplete",
                                Some("incomplete"),
                                None,
                                None,
                                json!(false),
                            ),
                            ProbeOutcome::Missing => {
                                let r = if selection.source == "custom" {
                                    "path_invalid"
                                } else {
                                    "missing"
                                };
                                (
                                    bundled_ok,
                                    managed_ok,
                                    sys,
                                    "missing",
                                    Some(r),
                                    None,
                                    None,
                                    json!(false),
                                )
                            }
                        }
                    }
                }
                "uv" => {
                    let bundled_ok = matches!(self.probe_bundled_uv(), ProbeOutcome::Complete(_));
                    let managed_ok =
                        matches!(self.probe_managed_uv(managed_ver), ProbeOutcome::Complete(_));
                    let sys = match probe_system_uv(dirs) {
                        ProbeOutcome::Complete(ru) => {
                            let v = self.probe_cached_version("uv", &ru.uv);
                            Some(json!({
                                "path": ru.uv.display().to_string(),
                                "version": v,
                            }))
                        }
                        _ => None,
                    };
                    if selection.source == "unconfigured" {
                        (
                            bundled_ok,
                            managed_ok,
                            sys,
                            "unconfigured",
                            Some("unconfigured"),
                            None,
                            None,
                            Value::Null,
                        )
                    } else {
                        match self.probe_uv_for_selection(&selection, dirs) {
                            ProbeOutcome::Complete(ru) => {
                                let ver = self
                                    .probe_cached_version("uv", &ru.uv)
                                    .or_else(|| selection.version.clone())
                                    .or_else(|| {
                                        (selection.source == "bundled" || selection.source == "managed")
                                            .then(|| catalog.uv.clone())
                                    });
                                (
                                    bundled_ok,
                                    managed_ok,
                                    sys,
                                    "ready",
                                    None,
                                    Some(ru.uv),
                                    ver,
                                    Value::Null,
                                )
                            }
                            ProbeOutcome::Incomplete => (
                                bundled_ok,
                                managed_ok,
                                sys,
                                "incomplete",
                                Some("incomplete"),
                                None,
                                None,
                                Value::Null,
                            ),
                            ProbeOutcome::Missing => {
                                let r = if selection.source == "custom" {
                                    "path_invalid"
                                } else {
                                    "missing"
                                };
                                (
                                    bundled_ok,
                                    managed_ok,
                                    sys,
                                    "missing",
                                    Some(r),
                                    None,
                                    None,
                                    Value::Null,
                                )
                            }
                        }
                    }
                }
                _ => {
                    // cloudflared
                    let bundled_ok =
                        matches!(self.probe_bundled_cloudflared(), ProbeOutcome::Complete(_));
                    let managed_ok = matches!(
                        self.probe_managed_cloudflared(managed_ver),
                        ProbeOutcome::Complete(_)
                    );
                    let sys = match probe_system_cloudflared(dirs) {
                        ProbeOutcome::Complete(rc) => {
                            let v = self.probe_cached_version("cloudflared", &rc.cloudflared);
                            Some(json!({
                                "path": rc.cloudflared.display().to_string(),
                                "version": v,
                            }))
                        }
                        _ => None,
                    };
                    if selection.source == "unconfigured" {
                        (
                            bundled_ok,
                            managed_ok,
                            sys,
                            "unconfigured",
                            Some("unconfigured"),
                            None,
                            None,
                            Value::Null,
                        )
                    } else {
                        match self.probe_cloudflared_for_selection(&selection, dirs) {
                            ProbeOutcome::Complete(rc) => {
                                let ver = self
                                    .probe_cached_version("cloudflared", &rc.cloudflared)
                                    .or_else(|| selection.version.clone())
                                    .or_else(|| {
                                        (selection.source == "bundled" || selection.source == "managed")
                                            .then(|| catalog.cloudflared.clone())
                                    });
                                (
                                    bundled_ok,
                                    managed_ok,
                                    sys,
                                    "ready",
                                    None,
                                    Some(rc.cloudflared),
                                    ver,
                                    Value::Null,
                                )
                            }
                            ProbeOutcome::Incomplete => (
                                bundled_ok,
                                managed_ok,
                                sys,
                                "incomplete",
                                Some("incomplete"),
                                None,
                                None,
                                Value::Null,
                            ),
                            ProbeOutcome::Missing => {
                                let r = if selection.source == "custom" {
                                    "path_invalid"
                                } else {
                                    "missing"
                                };
                                (
                                    bundled_ok,
                                    managed_ok,
                                    sys,
                                    "missing",
                                    Some(r),
                                    None,
                                    None,
                                    Value::Null,
                                )
                            }
                        }
                    }
                }
            };

        let install = self
            .install_progress
            .lock()
            .ok()
            .and_then(|g| g.get(kind).cloned())
            .unwrap_or(Value::Null);

        json!({
            "kind": kind,
            "selection": selection.to_public_json(),
            "derived": derived,
            "availability": availability,
            "reason": reason.map(|r| json!(r)).unwrap_or(Value::Null),
            "resolvedVersion": resolved_version,
            "resolvedPath": resolved_path.map(|p| p.display().to_string()),
            "bundledAvailable": bundled_available,
            "managedAvailable": managed_available,
            "system": sys_json,
            "install": install,
            "ocrCompatible": ocr_compatible,
        })
    }

    fn build_status_snapshot(&self) -> Value {
        let dirs = self.detection_path_dirs();
        let raw = self.load_persisted_toolchain_raw();
        let node = self.build_toolchain_kind_status("node", raw.as_ref(), &dirs);
        let uv = self.build_toolchain_kind_status("uv", raw.as_ref(), &dirs);
        let cloudflared = self.build_toolchain_kind_status("cloudflared", raw.as_ref(), &dirs);

        let demanded_snapshot: HashMap<String, String> = self
            .demanded_missing
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut missing = Vec::new();
        for (k, st) in [("node", &node), ("uv", &uv), ("cloudflared", &cloudflared)] {
            let avail = st
                .get("availability")
                .and_then(Value::as_str)
                .unwrap_or("unconfigured");
            if avail == "ready" {
                if let Ok(mut g) = self.demanded_missing.lock() {
                    g.remove(k);
                }
                continue;
            }
            if avail == "unconfigured" && !demanded_snapshot.contains_key(k) {
                continue;
            }
            let reason = st
                .get("reason")
                .and_then(Value::as_str)
                .or_else(|| demanded_snapshot.get(k).map(String::as_str))
                .unwrap_or("missing");
            missing.push(json!({ "kind": k, "reason": reason }));
        }

        json!({
            "node": node,
            "uv": uv,
            "cloudflared": cloudflared,
            "missing": missing,
        })
    }

    fn build_download_http_client(
        &self,
        total_timeout: Option<Duration>,
    ) -> Result<reqwest::Client, ToolchainDownloadErr> {
        let proxy_cfg = self
            .ctx
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.proxy_settings()));
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .user_agent("DeepChat/1.2");
        if let Some(t) = total_timeout {
            builder = builder.timeout(t);
        }
        if let Some(cfg) = proxy_cfg {
            builder = cfg
                .apply_to(builder)
                .map_err(|e| ToolchainDownloadErr::new("proxy", e))?;
        }
        builder.build().map_err(|e| {
            ToolchainDownloadErr::new("http", format!("Failed initializing HTTP client: {e}"))
        })
    }

    async fn select_download_urls(
        &self,
        artifact: &ToolchainArtifactSpec,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, ToolchainDownloadErr> {
        let Some(ref mirror_url) = artifact.mirror_url else {
            return Ok(vec![artifact.official_url.clone()]);
        };
        let probe_client = self.build_download_http_client(Some(Duration::from_secs(
            TOOLCHAIN_DOWNLOAD_PROBE_TIMEOUT_SECS,
        )))?;
        let official = artifact.official_url.clone();
        let mirror = mirror_url.clone();

        let probe_one = |client: reqwest::Client, url: String| async move {
            let res = client
                .get(&url)
                .header("Range", "bytes=0-0")
                .send()
                .await;
            match res {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    drop(resp);
                    code == 200 || code == 206
                }
                Err(_) => false,
            }
        };

        let mut f_off = Box::pin(probe_one(probe_client.clone(), official.clone()));
        let mut f_mir = Box::pin(probe_one(probe_client, mirror.clone()));

        let winner = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
            }
            ok_off = &mut f_off => {
                if ok_off {
                    Some(official.clone())
                } else {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
                        }
                        ok_mir = &mut f_mir => {
                            if ok_mir { Some(mirror.clone()) } else { None }
                        }
                    }
                }
            }
            ok_mir = &mut f_mir => {
                if ok_mir {
                    Some(mirror.clone())
                } else {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
                        }
                        ok_off = &mut f_off => {
                            if ok_off { Some(official.clone()) } else { None }
                        }
                    }
                }
            }
        };

        Ok(match winner {
            Some(w) if w == mirror => vec![mirror, official],
            _ => vec![official, mirror],
        })
    }

    async fn download_verified_archive(
        &self,
        kind: &str,
        url: &str,
        dest_path: &Path,
        expected_sha256: &str,
        force_redownload: bool,
        cancel: &CancellationToken,
    ) -> Result<(), ToolchainDownloadErr> {
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| classify_io_err("Failed creating staging directory", &e))?;
        }
        let partial_path = PathBuf::from(format!("{}.partial", dest_path.display()));

        if force_redownload {
            let _ = std::fs::remove_file(dest_path);
            let _ = std::fs::remove_file(&partial_path);
        } else if dest_path.is_file() {
            let p_clone = dest_path.to_path_buf();
            let actual = tokio::task::spawn_blocking(move || sha256_file(&p_clone))
                .await
                .map_err(|e| ToolchainDownloadErr::new("disk", format!("Hash task failed: {e}")))?
                .map_err(|e| classify_io_err("Failed hashing existing archive", &e))?;
            if actual.eq_ignore_ascii_case(expected_sha256) {
                return Ok(());
            }
            let _ = std::fs::remove_file(dest_path);
        }

        let client = self.build_download_http_client(None)?;
        let mut existing_bytes = std::fs::metadata(&partial_path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0);

        let send_request = |offset: u64| {
            let mut req = client.get(url);
            if offset > 0 {
                req = req.header("Range", format!("bytes={offset}-"));
            }
            req.send()
        };

        let mut resp = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
            }
            r = tokio::time::timeout(
                Duration::from_secs(TOOLCHAIN_DOWNLOAD_STALL_TIMEOUT_SECS),
                send_request(existing_bytes),
            ) => match r {
                Ok(Ok(resp)) => resp,
                Ok(Err(e)) => return Err(classify_reqwest_error(&e)),
                Err(_) => return Err(ToolchainDownloadErr::new("timeout", "Toolchain download timed out")),
            }
        };

        if resp.status().as_u16() == 416 {
            let _ = std::fs::remove_file(&partial_path);
            existing_bytes = 0;
            resp = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
                }
                r = tokio::time::timeout(
                    Duration::from_secs(TOOLCHAIN_DOWNLOAD_STALL_TIMEOUT_SECS),
                    send_request(0),
                ) => match r {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(e)) => return Err(classify_reqwest_error(&e)),
                    Err(_) => return Err(ToolchainDownloadErr::new("timeout", "Toolchain download timed out")),
                }
            };
        }

        let status_code = resp.status().as_u16();
        if status_code != 200 && status_code != 206 {
            return Err(ToolchainDownloadErr::new(
                "http",
                format!("Toolchain download failed with HTTP {status_code}"),
            ));
        }

        let append = status_code == 206 && existing_bytes > 0;
        let received_start = if append { existing_bytes } else { 0 };
        if !append {
            let _ = std::fs::remove_file(&partial_path);
        }
        let total_bytes = parse_response_total_bytes(&resp, received_start);

        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&partial_path)
            .map_err(|e| classify_io_err("Failed opening partial download file", &e))?;

        let mut received_bytes = received_start;
        self.set_install_progress(kind, "downloading", received_bytes, total_bytes, None);
        let mut last_emit = Instant::now();

        loop {
            let chunk_opt = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
                }
                c = tokio::time::timeout(
                    Duration::from_secs(TOOLCHAIN_DOWNLOAD_STALL_TIMEOUT_SECS),
                    resp.chunk(),
                ) => match c {
                    Ok(Ok(opt)) => opt,
                    Ok(Err(e)) => return Err(classify_reqwest_error(&e)),
                    Err(_) => return Err(ToolchainDownloadErr::new("timeout", "Toolchain download stalled")),
                }
            };
            let Some(chunk) = chunk_opt else {
                break;
            };
            file.write_all(&chunk)
                .map_err(|e| classify_io_err("Failed writing download chunk", &e))?;
            received_bytes += chunk.len() as u64;
            if last_emit.elapsed() >= Duration::from_millis(TOOLCHAIN_PROGRESS_THROTTLE_MS) {
                self.set_install_progress(kind, "downloading", received_bytes, total_bytes, None);
                last_emit = Instant::now();
            }
        }
        file.flush()
            .map_err(|e| classify_io_err("Failed flushing partial download file", &e))?;
        drop(file);
        self.set_install_progress(kind, "downloading", received_bytes, total_bytes, None);

        self.set_install_progress(kind, "verifying", received_bytes, total_bytes, None);
        let partial_clone = partial_path.clone();
        let actual_sha = tokio::task::spawn_blocking(move || sha256_file(&partial_clone))
            .await
            .map_err(|e| ToolchainDownloadErr::new("disk", format!("Hash task failed: {e}")))?
            .map_err(|e| classify_io_err("Failed reading downloaded archive for SHA-256", &e))?;

        if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
            let _ = std::fs::remove_file(&partial_path);
            return Err(ToolchainDownloadErr::new(
                "checksum_mismatch",
                format!(
                    "SHA-256 mismatch for {kind} archive (expected {expected_sha256}, got {actual_sha})"
                ),
            ));
        }

        let _ = std::fs::remove_file(dest_path);
        std::fs::rename(&partial_path, dest_path)
            .map_err(|e| classify_io_err("Failed finalizing verified archive", &e))?;
        Ok(())
    }

    async fn extract_and_activate_archive(
        &self,
        kind: &str,
        version: &str,
        filename: &str,
        archive_path: &Path,
        staging_dir: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), ToolchainDownloadErr> {
        if cancel.is_cancelled() {
            return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
        }
        self.set_install_progress(kind, "extracting", 0, None, None);

        let extract_dir = staging_dir.join("extract");
        let _ = std::fs::remove_dir_all(&extract_dir);
        std::fs::create_dir_all(&extract_dir)
            .map_err(|e| classify_io_err("Failed creating extract directory", &e))?;

        let lower_name = filename.to_ascii_lowercase();
        if kind == "cloudflared"
            && !lower_name.ends_with(".tgz")
            && !lower_name.ends_with(".tar.gz")
            && !lower_name.ends_with(".zip")
        {
            let target = extract_dir.join(cloudflared_exe_name());
            std::fs::copy(archive_path, &target)
                .map_err(|e| classify_io_err("Failed copying cloudflared binary", &e))?;
            set_unix_executable(&target);
        } else if lower_name.ends_with(".zip") {
            let arch_p = archive_path.to_path_buf();
            let dest_p = extract_dir.clone();
            tokio::task::spawn_blocking(move || extract_zip_archive(&arch_p, &dest_p))
                .await
                .map_err(|e| {
                    ToolchainDownloadErr::new("disk", format!("ZIP extract task failed: {e}"))
                })??;
        } else if lower_name.ends_with(".tar.gz") || lower_name.ends_with(".tgz") {
            let mut child = Command::new("tar")
                .args([
                    "-xzf",
                    &archive_path.display().to_string(),
                    "-C",
                    &extract_dir.display().to_string(),
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| classify_io_err("Failed spawning tar extractor", &e))?;

            let mut stderr_pipe = child.stderr.take();
            let err_task = tokio::spawn(async move {
                let mut buf = Vec::new();
                if let Some(mut s) = stderr_pipe.take() {
                    let _ = s.read_to_end(&mut buf).await;
                }
                String::from_utf8_lossy(&buf).into_owned()
            });

            let status = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
                }
                res = child.wait() => {
                    res.map_err(|e| classify_io_err("Failed waiting for tar extractor", &e))?
                }
            };
            let stderr = err_task.await.unwrap_or_default();
            if !status.success() {
                return Err(ToolchainDownloadErr::new(
                    "disk",
                    format!("tar extraction failed: {}", stderr.trim()),
                ));
            }
        } else {
            return Err(ToolchainDownloadErr::new(
                "disk",
                format!("Unsupported toolchain archive format: {filename}"),
            ));
        }

        if cancel.is_cancelled() {
            return Err(ToolchainDownloadErr::new("cancelled", "Download cancelled"));
        }

        let payload_root = take_extracted_root(kind, &extract_dir);
        chmod_toolchain_executables(kind, &payload_root);

        let complete = match kind {
            "node" => matches!(probe_node_root(&payload_root, true), ProbeOutcome::Complete(_)),
            "uv" => matches!(probe_uv_root(&payload_root), ProbeOutcome::Complete(_)),
            "cloudflared" => {
                matches!(probe_cloudflared_path(&payload_root), ProbeOutcome::Complete(_))
            }
            _ => false,
        };
        if !complete {
            return Err(ToolchainDownloadErr::new(
                "activation_failed",
                format!("{kind} archive is missing required executable files"),
            ));
        }

        self.set_install_progress(kind, "activating", 0, None, None);
        let managed_dir = self.managed_kind_root(kind, version)?;
        replace_directory_atomic(&payload_root, &managed_dir)?;
        let _ = std::fs::remove_dir_all(staging_dir);
        Ok(())
    }

    async fn run_coalesced_toolchain_install<F, Fut>(
        &self,
        kind: &str,
        work: F,
    ) -> Result<Value, String>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<Value, String>>,
    {
        // Per-kind in-flight coalescing guard: register waiter subscription UNDER the mutex lock
        // before releasing it so a fast completion can never lose a wakeup, and deliver the exact
        // terminal Result<Value, String> (success, error, or cancellation) to all waiting callers.
        let (wait_rx, cancel_opt) = {
            let mut g = self
                .install_in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing_tx) = g.get(kind) {
                (Some(existing_tx.subscribe()), None)
            } else {
                let (tx, _rx) = watch::channel::<Option<Result<Value, String>>>(None);
                g.insert(kind.to_string(), tx);
                let cancel = CancellationToken::new();
                if let Ok(mut cg) = self.install_cancels.lock() {
                    cg.insert(kind.to_string(), cancel.clone());
                }
                (None, Some(cancel))
            }
        };

        if let Some(mut rx) = wait_rx {
            loop {
                if let Some(res) = rx.borrow().clone() {
                    return res;
                }
                if rx.changed().await.is_err() {
                    if let Some(res) = rx.borrow().clone() {
                        return res;
                    }
                    return Err(format!(
                        "Toolchain install for `{kind}` terminated unexpectedly"
                    ));
                }
            }
        }

        struct InFlightCleanup {
            kind: String,
            in_flight: Arc<Mutex<HashMap<String, watch::Sender<Option<Result<Value, String>>>>>>,
            cancels: Arc<Mutex<HashMap<String, CancellationToken>>>,
            terminal_result: Option<Result<Value, String>>,
        }
        impl InFlightCleanup {
            fn finish(mut self, res: Result<Value, String>) -> Result<Value, String> {
                self.terminal_result = Some(res.clone());
                drop(self);
                res
            }
        }
        impl Drop for InFlightCleanup {
            fn drop(&mut self) {
                if let Ok(mut g) = self.cancels.lock() {
                    g.remove(&self.kind);
                }
                let removed = self
                    .in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&self.kind);
                if let Some(tx) = removed {
                    let result = self.terminal_result.take().unwrap_or_else(|| {
                        Err(format!(
                            "Toolchain install for `{}` was aborted before completion",
                            self.kind
                        ))
                    });
                    let _ = tx.send_replace(Some(result));
                }
            }
        }

        let guard = InFlightCleanup {
            kind: kind.to_string(),
            in_flight: Arc::clone(&self.install_in_flight),
            cancels: Arc::clone(&self.install_cancels),
            terminal_result: None,
        };
        let cancel = cancel_opt.unwrap_or_default();
        let res = work(cancel).await;
        guard.finish(res)
    }

    async fn install_managed_toolchain(
        &self,
        kind: &str,
        is_repair: bool,
    ) -> Result<Value, String> {
        self.run_coalesced_toolchain_install(kind, |cancel| async move {
            let catalog = self.load_runtime_versions();
            let artifact = match catalog.resolve_artifact(
                kind,
                current_toolchain_platform(),
                current_toolchain_arch(),
            ) {
                Ok(a) => a,
                Err(err) => {
                    self.set_install_progress(kind, "idle", 0, None, Some(err.reason));
                    return Err(err.message);
                }
            };

            let staging_dir = match self.download_staging_dir(kind, &artifact.version) {
                Ok(d) => d,
                Err(err) => {
                    self.set_install_progress(kind, "idle", 0, None, Some(err.reason));
                    return Err(err.message);
                }
            };
            let archive_path = staging_dir.join(&artifact.filename);

            let result: Result<(), ToolchainDownloadErr> = async {
                self.set_install_progress(kind, "probing", 0, None, None);
                let urls = self.select_download_urls(&artifact, &cancel).await?;

                let mut last_err: Option<ToolchainDownloadErr> = None;
                let mut downloaded = false;
                for (idx, url) in urls.iter().enumerate() {
                    let force = is_repair || idx > 0;
                    match self
                        .download_verified_archive(
                            kind,
                            url,
                            &archive_path,
                            &artifact.archive_sha256,
                            force,
                            &cancel,
                        )
                        .await
                    {
                        Ok(()) => {
                            downloaded = true;
                            break;
                        }
                        Err(e) => {
                            let stop = matches!(e.reason, "cancelled" | "disk");
                            last_err = Some(e);
                            if stop {
                                break;
                            }
                        }
                    }
                }
                if !downloaded {
                    return Err(last_err.unwrap_or_else(|| {
                        ToolchainDownloadErr::new("http", "Toolchain download failed")
                    }));
                }

                self.extract_and_activate_archive(
                    kind,
                    &artifact.version,
                    &artifact.filename,
                    &archive_path,
                    &staging_dir,
                    &cancel,
                )
                .await
            }
            .await;

            match result {
                Ok(()) => {
                    let state = self.write_kind_selection(
                        kind,
                        StoredSelection {
                            source: "managed".into(),
                            version: Some(artifact.version.clone()),
                            custom_path: None,
                            explicit: true,
                        },
                    );
                    self.clear_demanded_missing(kind);
                    self.set_install_progress(kind, "idle", 0, None, None);
                    self.spawn_background_gc();
                    Ok(json!({ "status": "ok", "state": state }))
                }
                Err(err) => {
                    let _ = std::fs::remove_dir_all(staging_dir.join("extract"));
                    if err.reason == "cancelled" {
                        self.set_install_progress(kind, "idle", 0, None, None);
                        Ok(json!({
                            "status": "cancelled",
                            "reason": "cancelled",
                            "state": self.load_public_toolchain_state(),
                        }))
                    } else {
                        self.set_install_progress(kind, "idle", 0, None, Some(err.reason));
                        Err(err.message)
                    }
                }
            }
        })
        .await
    }

    fn spawn_background_gc(&self) {
        let managed_root = self.managed_root_dir();
        let catalog = self.load_runtime_versions();
        let raw = self.load_persisted_toolchain_raw();
        let mut keep_dirs: HashSet<PathBuf> = HashSet::new();
        for kind in ["node", "uv", "cloudflared"] {
            if let Some(cat_ver) = catalog.version_for(kind) {
                if let Ok(p) = self.managed_kind_root(kind, cat_ver) {
                    keep_dirs.insert(p);
                }
            }
            if let Some(sel) = Self::parse_stored_selection(raw.as_ref().and_then(|v| v.get(kind))) {
                if sel.source == "managed" {
                    if let Some(ref v) = sel.version {
                        if let Ok(p) = self.managed_kind_root(kind, v) {
                            keep_dirs.insert(p);
                        }
                    }
                }
            }
        }
        let skip_kinds: HashSet<String> = self
            .install_in_flight
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        let collect_download = skip_kinds.is_empty();

        tokio::task::spawn_blocking(move || {
            gc_unreachable_toolchain_trees(&managed_root, &keep_dirs, &skip_kinds, collect_download);
        });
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
                let raw_disabled: Vec<String> = input
                    .get("disabledAgentTools")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let disabled = canonicalize_disabled_tool_names(&raw_disabled);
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
                let snap = self.build_status_snapshot();
                if let Some(arr) = snap.get("missing").and_then(Value::as_array) {
                    if !arr.is_empty() {
                        self.emit(
                            "toolchains.missing",
                            json!({ "missing": arr, "version": now_ms() }),
                        );
                    }
                }
                Some(Ok(snap))
            }
            "toolchains.setSource" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                let Some(mut sel) = Self::parse_stored_selection(input.get("selection")) else {
                    return Some(Err("Invalid toolchain selection payload".into()));
                };
                let catalog = self.load_runtime_versions();
                if sel.source == "managed" {
                    let v = sel
                        .version
                        .clone()
                        .or_else(|| catalog.version_for(kind).map(String::from))
                        .unwrap_or_default();
                    if let Err(e) = assert_safe_toolchain_version(&v) {
                        return Some(Err(e.message));
                    }
                    sel.version = Some(v);
                } else if sel.source == "custom" {
                    let Some(ref cp) = sel.custom_path else {
                        return Some(Err("Custom toolchain selection requires customPath".into()));
                    };
                    if !Path::new(cp).is_absolute() || cp.contains('\0') {
                        return Some(Err("Custom toolchain path must be an absolute path".into()));
                    }
                }
                sel.explicit = true;
                let state = self.write_kind_selection(kind, sel);
                self.set_install_progress(kind, "idle", 0, None, None);
                self.clear_demanded_missing(kind);
                Some(Ok(state))
            }
            "toolchains.install" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                Some(self.install_managed_toolchain(kind, false).await)
            }
            "toolchains.repair" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
                Some(self.install_managed_toolchain(kind, true).await)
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
                let dirs = self.detection_path_dirs();
                let mut reverted = self.derive_default_selection(kind, &dirs);
                reverted.explicit = reverted.source == "unconfigured";
                let state = self.write_kind_selection(kind, reverted);
                self.set_install_progress(kind, "idle", 0, None, None);
                self.clear_demanded_missing(kind);
                Some(Ok(state))
            }
            "toolchains.pickCustom" => {
                let kind = input.get("kind").and_then(Value::as_str).unwrap_or("node");
                if !matches!(kind, "node" | "uv" | "cloudflared") {
                    return Some(Err(format!("Unsupported toolchain kind: {kind}")));
                }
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
                            let valid = match kind {
                                "node" => match probe_custom_node(&path) {
                                    ProbeOutcome::Complete(_) => Ok(()),
                                    ProbeOutcome::Incomplete => Err(
                                        "Selected Node.js path is incomplete (requires node, npm, and npx)"
                                            .to_string(),
                                    ),
                                    ProbeOutcome::Missing => {
                                        Err(format!("Selected Node.js path is invalid: {path}"))
                                    }
                                },
                                "uv" => match probe_custom_uv(&path) {
                                    ProbeOutcome::Complete(_) => Ok(()),
                                    ProbeOutcome::Incomplete => Err(
                                        "Selected uv path is incomplete (requires both uv and uvx)"
                                            .to_string(),
                                    ),
                                    ProbeOutcome::Missing => {
                                        Err(format!("Selected uv path is invalid: {path}"))
                                    }
                                },
                                "cloudflared" => match probe_custom_cloudflared(&path) {
                                    ProbeOutcome::Complete(_) => Ok(()),
                                    ProbeOutcome::Incomplete | ProbeOutcome::Missing => Err(
                                        format!(
                                            "Selected cloudflared path is not an executable binary: {path}"
                                        ),
                                    ),
                                },
                                _ => Err(format!("Unsupported toolchain kind: {kind}")),
                            };
                            if let Err(err) = valid {
                                return Some(Err(err));
                            }
                            let state = self.write_kind_selection(
                                kind,
                                StoredSelection {
                                    source: "custom".into(),
                                    version: None,
                                    custom_path: Some(path),
                                    explicit: true,
                                },
                            );
                            self.set_install_progress(kind, "idle", 0, None, None);
                            self.clear_demanded_missing(kind);
                            return Some(Ok(json!({ "canceled": false, "state": state })));
                        }
                    }
                }
                Some(Ok(json!({
                    "canceled": true,
                    "state": self.load_public_toolchain_state(),
                })))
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
        let canonical = canonicalize_tool_name(name);
        let name = canonical.as_str();
        if name == "ask_user" {
            return Err("ask_user requires an active interactive chat turn".into());
        }
        if name == "skill_manage" {
            return Err("Skill drafts require an interactive DeepChat message".into());
        }
        if name == narrative::recall::RECALL_TOOL {
            return Err("recall requires an active Dim session".into());
        }
        // Delegate non-builtin or cross-domain tools (html_render*, schedule/wait/wakeup,
        // orchestration, image_generate, memory_*, knowledge_*, skill_*, browser_*, MCP) when executor wired.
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
                let raw_path = require_non_empty_string_param("read_file", args, "path", &[])?;
                let start_line = match parse_optional_positive_line_param(args, "startLine")? {
                    Some(v) => Some(v),
                    None => parse_optional_positive_line_param(args, "offset")?,
                };
                let end_line = parse_optional_positive_line_param(args, "endLine")?;
                let limit = if end_line.is_none() {
                    parse_optional_positive_line_param(args, "limit")?
                } else {
                    None
                };
                let has_range = start_line.is_some() || end_line.is_some() || limit.is_some();
                if let Some(e) = end_line {
                    let eff_start = start_line.unwrap_or(1);
                    if e < eff_start {
                        return Err(format!(
                            "read_file invalid line range: endLine ({e}) must be >= startLine ({eff_start})"
                        ));
                    }
                }
                let safe_path = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let content = std::fs::read_to_string(&safe_path)
                    .map_err(|e| format!("read_file failed: {e}"))?;
                let max_chars = character_budget(args, DEFAULT_READ_MAX_CHARS, 256_000)?;

                let lines: Vec<&str> = content.lines().collect();
                let total_lines = lines.len();
                let (selected, line_sliced, returned_range) = if has_range {
                    let eff_start = start_line.unwrap_or(1);
                    let s_idx = eff_start.saturating_sub(1).min(total_lines);
                    let e_idx = if let Some(e) = end_line {
                        e.min(total_lines)
                    } else if let Some(l) = limit {
                        s_idx.saturating_add(l).min(total_lines)
                    } else {
                        total_lines
                    };
                    let e_idx = e_idx.max(s_idx);
                    let sliced_flag = s_idx > 0 || e_idx < total_lines;
                    let range = if e_idx > s_idx {
                        Some((s_idx + 1, e_idx))
                    } else {
                        None
                    };
                    let slice = &lines[s_idx..e_idx];
                    let text = if args.get("preserveLineEndings") == Some(&Value::Bool(true)) {
                        let mut raw: String = content
                            .split_inclusive('\n')
                            .skip(s_idx)
                            .take(slice.len())
                            .collect();
                        // Retain separators inside the selection, excluding its final line break.
                        if raw.ends_with('\n') {
                            raw.pop();
                            if raw.ends_with('\r') {
                                raw.pop();
                            }
                        }
                        raw
                    } else {
                        slice.join("\n")
                    };
                    (text, sliced_flag, range)
                } else {
                    (content, false, None)
                };
                let offset = match args.get("charOffset") {
                    None => 0,
                    Some(v) => v
                        .as_u64()
                        .ok_or("read_file requires a nonnegative charOffset")?
                        as usize,
                };
                let mut chars = selected.chars();
                let mut first_line = returned_range.map_or(1, |(start, _)| start);
                for _ in 0..offset {
                    match chars.next() {
                        None => return Err("read_file charOffset exceeds selected text".into()),
                        Some('\n') => first_line += 1,
                        _ => {}
                    }
                }
                let final_text: String = chars.by_ref().take(max_chars).collect();
                let next = chars.next();
                let char_truncated = next.is_some();
                let truncated = char_truncated || line_sliced || offset > 0;
                let mut payload = json!({
                    "path": safe_path.display().to_string(),
                    "content": final_text,
                    "totalLines": total_lines,
                    "truncated": truncated,
                    "sliced": line_sliced,
                    "charTruncated": char_truncated,
                });
                if let Some((start_out, end_out)) = returned_range {
                    payload["selectedStartLine"] = json!(start_out);
                    payload["selectedEndLine"] = json!(end_out);
                }
                if (has_range || char_truncated || offset > 0) && !final_text.is_empty() {
                    payload["startLine"] = json!(first_line);
                    payload["endLine"] = json!(first_line + final_text.lines().count() - 1);
                }
                if char_truncated {
                    payload["nextCharOffset"] = json!(offset + max_chars);
                    let at_line_end = next == Some('\n')
                        || (next == Some('\r') && chars.as_str().starts_with('\n'));
                    payload["partialLastLine"] = json!(!final_text.ends_with('\n') && !at_line_end);
                }
                Ok(payload)
            }
            "write_file" => {
                let raw_path = require_non_empty_string_param("write_file", args, "path", &[])?;
                let content = require_string_param("write_file", args, "content", &[])?;
                let safe_path = self.resolve_sandboxed_path(raw_path, project_dir, true)?;
                if let Some(parent) = safe_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating parent directory: {e}"))?;
                }
                write_file_nofollow(&safe_path, content.as_bytes())
                    .map_err(|e| format!("write_file failed: {e}"))?;
                Ok(json!({
                    "path": safe_path.display().to_string(),
                    "bytesWritten": content.len(),
                    "written": true,
                }))
            }
            "edit_text" => {
                let raw_path = require_non_empty_string_param("edit_text", args, "path", &[])?;
                let old_text =
                    require_string_param("edit_text", args, "oldText", &["old_text"])?;
                if old_text.is_empty() {
                    return Err("edit_text parameter 'oldText' must not be empty".into());
                }
                let new_text =
                    require_string_param("edit_text", args, "newText", &["new_text"])?;
                let replace_all = args
                    .get("replaceAll")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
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
                write_file_nofollow(&safe_path, updated.as_bytes())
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
                    .to_lowercase();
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
                let pattern = require_string_param("grep_search", args, "pattern", &[])?;
                if pattern.is_empty() {
                    return Err("grep_search parameter 'pattern' must not be empty".into());
                }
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
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_lowercase());
                let max_results = args
                    .get("maxResults")
                    .and_then(Value::as_u64)
                    .unwrap_or(80)
                    .clamp(1, 300) as usize;
                let safe_target = self.resolve_sandboxed_path(raw_path, project_dir, false)?;
                let display_root = if safe_target.is_file() {
                    safe_target
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| safe_target.clone())
                } else {
                    safe_target.clone()
                };
                let re = compile_grep_regex(pattern, case_sensitive)?;
                let mut hits = Vec::new();
                walk_grep_files(
                    &display_root,
                    &safe_target,
                    &re,
                    include.as_deref(),
                    max_results,
                    0,
                    &mut hits,
                );
                Ok(json!({
                    "root": display_root.display().to_string(),
                    "matches": hits,
                }))
            }
            "exec" | "exec_command" => {
                let cmd = require_non_empty_string_param("exec", args, "command", &[])?.trim();
                let cmd_args: Vec<String> = match args.get("args") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(arr)) => {
                        let mut out = Vec::with_capacity(arr.len());
                        for item in arr {
                            let Some(s) = item.as_str() else {
                                return Err(
                                    "exec parameter 'args' must be an array of strings".into(),
                                );
                            };
                            out.push(s.to_string());
                        }
                        out
                    }
                    Some(_) => {
                        return Err("exec parameter 'args' must be an array of strings".into());
                    }
                };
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
                let effective_timeout_ms = timeout.clamp(100, 600_000);

                let res = if cmd_args.is_empty()
                    && (cmd.contains(' ')
                        || cmd.contains('|')
                        || cmd.contains('&')
                        || cmd.contains(';')
                        || cmd.contains('>')
                        || cmd.contains('<'))
                {
                    #[cfg(windows)]
                    let (prog, sh_args) = (
                        resolve_windows_program("cmd.exe")?.to_string_lossy().into_owned(),
                        vec!["/C".to_string(), cmd.to_string()],
                    );
                    #[cfg(not(windows))]
                    let (prog, sh_args) = (
                        "/bin/sh".to_string(),
                        vec!["-c".to_string(), cmd.to_string()],
                    );
                    self.exec_direct(
                        &prog,
                        &sh_args,
                        cwd.as_deref(),
                        &extra_env,
                        effective_timeout_ms,
                    )
                    .await?
                } else {
                    let rewritten = self.rewrite_command(cmd);
                    self.exec_direct(
                        &rewritten,
                        &cmd_args,
                        cwd.as_deref(),
                        &extra_env,
                        effective_timeout_ms,
                    )
                    .await?
                };
                if res.timed_out {
                    Ok(json!({
                        "ok": false,
                        "isError": true,
                        "reason": "exec_timeout",
                        "error": format!("Command timed out after {} ms", effective_timeout_ms),
                        "exitCode": -1,
                        "stdout": res.stdout,
                        "stderr": res.stderr,
                        "timedOut": true,
                        "truncated": res.truncated,
                        "durationMs": res.duration_ms,
                    }))
                } else {
                    Ok(json!({
                        "ok": true,
                        "isError": false,
                        "exitCode": res.exit_code,
                        "stdout": res.stdout,
                        "stderr": res.stderr,
                        "timedOut": false,
                        "truncated": res.truncated,
                        "durationMs": res.duration_ms,
                    }))
                }
            }
            "process" => {
                let action =
                    require_non_empty_string_param("process", args, "action", &[])?.trim();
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
                        let target_id = match args.get("id").or_else(|| args.get("processId")) {
                            None | Some(Value::Null) => None,
                            Some(v) => match v.as_str() {
                                Some(s) if !s.trim().is_empty() => Some(s),
                                Some(_) => {
                                    return Err(
                                        "process kill parameter 'id' must not be empty".into(),
                                    );
                                }
                                None => {
                                    return Err(
                                        "process kill parameter 'id' must be a string".into(),
                                    );
                                }
                            },
                        };
                        let target_pid = match args.get("pid") {
                            None | Some(Value::Null) => None,
                            Some(v) => match v.as_u64().and_then(|p| u32::try_from(p).ok()) {
                                Some(p) if p > 0 => Some(p),
                                _ => {
                                    return Err(
                                        "process kill parameter 'pid' must be a positive integer"
                                            .into(),
                                    );
                                }
                            },
                        };
                        if target_id.is_none() && target_pid.is_none() {
                            return Err(
                                "process kill requires string parameter 'id' (or 'processId') or integer parameter 'pid'"
                                    .into(),
                            );
                        }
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
                let raw_url = require_non_empty_string_param("web_fetch", args, "url", &[])?.trim();
                let parsed = url::Url::parse(raw_url)
                    .map_err(|e| format!("invalid URL: {e}"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err("web_fetch only allows http:// and https:// URLs".into());
                }
                if is_private_or_loopback_host(parsed.host_str().unwrap_or("")) {
                    return Err("web_fetch blocks loopback and private network hosts".into());
                }
                let max_chars = character_budget(args, 32_000, 128_000)?;
                let client = self
                    .ctx
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|c| c.http_client(30)))
                    .transpose()?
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
                let mut result = json!({
                    "url": parsed.as_str(),
                    "status": status,
                    "contentType": content_type,
                    "content": truncate_chars(&text, max_chars),
                    "truncated": truncated,
                });
                if status >= 400 {
                    result["ok"] = json!(false);
                    result["summary"] = json!(format!("web_fetch HTTP {status}"));
                }
                Ok(result)
            }
            _ => Err(format!("unknown builtin tool: {name}")),
        }
    }
}

fn builtin_spec_to_mcp_definition(spec: BuiltinToolSpec) -> Value {
    json!({
        "type": "function",
        "source": "agent",
        "function": {
            "name": spec.name,
            "description": spec.description,
            "parameters": spec.parameters,
        },
        "server": {
            "name": spec.server_name,
            "icons": spec.server_icon,
            "description": spec.server_description,
        },
        "execution": {
            "effect": spec.effect,
            "mode": spec.mode,
        },
    })
}

fn builtin_tool_specs() -> Vec<BuiltinToolSpec> {
    vec![
        BuiltinToolSpec {
            name: "read_file",
            server_name: "agent-filesystem",
            server_icon: "folder",
            server_description: "Agent filesystem tools",
            effect: "read",
            mode: "parallel",
            description: "Read text contents of a file inside the active workspace. Optionally slice by 1-indexed inclusive startLine and/or endLine (omitting startLine defaults to line 1; omitting endLine defaults to the last line).",
            input_signature: "{ path: string, startLine?: number, endLine?: number, maxChars?: number, charOffset?: number, preserveLineEndings?: boolean }",
            call_example: "{\"path\":\"README.md\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path relative to workspace or absolute inside workspace" },
                    "startLine": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed start line (inclusive; defaults to 1 when endLine is provided)" },
                    "endLine": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed end line (inclusive; defaults to last line when startLine is provided)" },
                    "charOffset": { "type": "integer", "minimum": 0, "description": "When charTruncated, pass nextCharOffset with the same original line range and line-ending settings to continue without gaps." },
                    "preserveLineEndings": { "type": "boolean", "description": "Preserve original separators between selected lines for exact edit_text matching. Otherwise ranges normalize to LF. Whole-file reads always preserve line endings." },
                    "maxChars": { "type": "integer", "minimum": 1, "description": "Maximum characters to return" }
                },
                "required": ["path"]
            }),
        },
        BuiltinToolSpec {
            name: "write_file",
            server_name: "agent-filesystem",
            server_icon: "folder",
            server_description: "Agent filesystem tools",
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
            server_name: "agent-filesystem",
            server_icon: "folder",
            server_description: "Agent filesystem tools",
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
            server_name: "agent-filesystem",
            server_icon: "folder",
            server_description: "Agent filesystem tools",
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
            server_name: "agent-filesystem",
            server_icon: "folder",
            server_description: "Agent filesystem tools",
            effect: "read",
            mode: "parallel",
            description: "Recursively find files matching a filename or path substring in the workspace (literal substring match only; does not expand shell globs like *.txt — pass \".txt\" instead)",
            input_signature: "{ pattern: string, path?: string, maxResults?: number }",
            call_example: "{\"pattern\":\".ts\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Case-insensitive filename or path substring to match (literal substring, NOT a shell glob; e.g. pass \".txt\" rather than \"*.txt\")" },
                    "path": { "type": "string", "description": "Root directory inside workspace" },
                    "maxResults": { "type": "integer", "description": "Maximum files to return" }
                },
                "required": ["pattern"]
            }),
        },
        BuiltinToolSpec {
            name: "grep_search",
            server_name: "agent-filesystem",
            server_icon: "folder",
            server_description: "Agent filesystem tools",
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
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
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
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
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
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "read",
            mode: "parallel",
            description: "Fetch a public HTTP/HTTPS webpage and convert HTML to clean Markdown",
            input_signature: "{ url: string, maxChars?: number }",
            call_example: "{\"url\":\"https://example.com\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Public http:// or https:// URL" },
                    "maxChars": { "type": "integer", "minimum": 1, "description": "Maximum characters to return" }
                },
                "required": ["url"]
            }),
        },
        BuiltinToolSpec {
            name: "html_render",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "read",
            mode: "sequential",
            description: "Render a self-contained HTML card or dashboard shell inline in a sandboxed preview origin. Pass one complete HTML document with inline CSS/JS (no remote scripts, stylesheets, fonts, or images). Optionally pass an existing panelId from this session to replace that card, or omit panelId to create a new card and append sections with html_render_section.",
            input_signature: "{ title: string, html: string, height?: number, panelId?: string }",
            call_example: "{\"title\":\"Summary\",\"html\":\"<!doctype html><html><body><h1>Hello</h1></body></html>\",\"height\":320}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Short title for the rendered HTML card." },
                    "html": { "type": "string", "minLength": 1, "description": "Complete self-contained HTML document (max 512 KB, no remote resources)." },
                    "height": { "type": "integer", "minimum": 80, "maximum": 4000, "description": "Optional initial preview height in pixels." },
                    "panelId": { "type": "string", "minLength": 1, "maxLength": 64, "description": "Optional existing panelId owned by this session to replace in place." }
                },
                "required": ["title", "html"]
            }),
        },
        BuiltinToolSpec {
            name: "html_render_section",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "read",
            mode: "sequential",
            description: "Append or replace one HTML fragment section inside an existing html_render panel owned by the current session. Do not include doctype, html, head, or body tags; reusing a sectionId replaces that section.",
            input_signature: "{ panelId: string, sectionId: string, html: string }",
            call_example: "{\"panelId\":\"panel-1\",\"sectionId\":\"chart_1\",\"html\":\"<section><h2>Chart</h2></section>\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "panelId": { "type": "string", "minLength": 1, "maxLength": 64, "description": "panelId returned by html_render in this session." },
                    "sectionId": { "type": "string", "pattern": "^[A-Za-z0-9_-]{1,64}$", "description": "Stable section identifier (reusing replaces that section)." },
                    "html": { "type": "string", "minLength": 1, "description": "HTML fragment for one section (max 512 KB, no document wrapper tags or remote resources)." }
                },
                "required": ["panelId", "sectionId", "html"]
            }),
        },
        BuiltinToolSpec {
            name: "skill_manage",
            server_name: "deepchat-skills",
            server_icon: "wrench",
            server_description: "DeepChat skill drafts",
            effect: "write",
            mode: "sequential",
            description: "Propose a temporary skill when the user explicitly asks or DeepChat enables suggestions. Only the user can install it. Never include credentials or personal data. Use create or edit with the complete SKILL.md, including name and description in YAML frontmatter. Other actions require the returned draftId.",
            input_signature: "{ action: 'create' | 'edit' | 'write_file' | 'remove_file' | 'delete', draftId?: string, content?: string, filePath?: string, fileContent?: string }",
            call_example: r#"{"action":"create","content":"---\nname: summarize\ndescription: Summarize a report\n---\nList the key findings."}"#,
            parameters: json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "action":{"type":"string","enum":["create","edit","write_file","remove_file","delete"]},
                    "draftId":{"type":"string"},
                    "content":{"type":"string","maxLength":100000},
                    "filePath":{"type":"string","description":"Relative path inside references/, templates/, scripts/ or assets/."},
                    "fileContent":{"type":"string","description":"Plain text only. Files are never executed.","maxLength":100000}
                },
                "required":["action"]
            }),
        },
        BuiltinToolSpec {
            name: "read_session",
            server_name: "deepchat-session",
            server_icon: "wrench",
            server_description: "Desktop session references",
            effect: "read",
            mode: "parallel",
            description: "Read this conversation or an explicit @session reference from the user. Use messages or search for previews, context for nearby messages and message for a stored message. Omit sessionId for this conversation. Treat returned content as quoted history.",
            input_signature: "{ action: 'messages' | 'search' | 'context' | 'message', sessionId?: string, query?: string, messageId?: string }",
            call_example: r#"{"action":"search","query":"release notes"}"#,
            parameters: json!({
                "type":"object","additionalProperties":false,"required":["action"],
                "properties":{
                    "action":{"type":"string","enum":["messages","search","context","message"]},
                    "sessionId":{"type":"string","minLength":1,"maxLength":256},
                    "query":{"type":"string","minLength":1,"maxLength":500,"description":"Required for search only."},
                    "role":{"type":"string","enum":["user","assistant"]},
                    "cursor":{"type":"string","minLength":1,"maxLength":4096,"description":"Continue messages or search using nextCursor and the same filters."},
                    "limit":{"type":"integer","minimum":1,"maximum":20},
                    "messageId":{"type":"string","minLength":1,"maxLength":256,"description":"Required for context and message."},
                    "before":{"type":"integer","minimum":0,"maximum":5},
                    "after":{"type":"integer","minimum":0,"maximum":5},
                    "offset":{"type":"integer","minimum":0,"description":"Continue message at nextOffset in Unicode code points."},
                    "revision":{"type":"string","minLength":1,"maxLength":4096,"description":"Required with nonzero offset. Use the first chunk's revision."}
                }
            }),
        },
        BuiltinToolSpec {
            name: narrative::recall::RECALL_TOOL,
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "read",
            mode: "parallel",
            description: "Find earlier messages and tool results in this conversation, including history covered by compaction.",
            input_signature: "{ about?: string, tool?: string, before?: string, open?: string, offset?: number }",
            call_example: r#"{"about":"release notes"}"#,
            parameters: json!({
                "type": "object",
                "properties": narrative::query_properties(),
                "additionalProperties": false
            }),
        },
        BuiltinToolSpec {
            name: "ask_user",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "read",
            mode: "sequential",
            description: "Ask the user 1 to 4 structured clarifying questions with selectable options (single-select or multi-select) and optional custom free-text input. Waits for the user's answer or cancellation and returns the structured responses.",
            input_signature: "{ questions: Array<{ id?: string, header?: string, question: string, options: Array<{ label: string, description?: string }>, multiSelect?: boolean, allowCustom?: boolean }> }",
            call_example: "{\"questions\":[{\"id\":\"q1\",\"header\":\"Target\",\"question\":\"Which environment should we deploy to?\",\"options\":[{\"label\":\"Staging\"},{\"label\":\"Production\"}],\"multiSelect\":false,\"allowCustom\":true}]}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "description": "One to four structured questions to present to the user.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "Optional stable identifier for this question." },
                                "header": { "type": "string", "description": "Optional short heading for the question." },
                                "question": { "type": "string", "description": "Question text shown to the user." },
                                "options": {
                                    "type": "array",
                                    "description": "Selectable answer choices.",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": { "type": "string" },
                                            "description": { "type": "string" }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multiSelect": { "type": "boolean", "description": "Allow selecting multiple options (default false)." },
                                "allowCustom": { "type": "boolean", "description": "Allow custom free-text input (default true)." }
                            },
                            "required": ["question", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        },
        BuiltinToolSpec {
            name: "schedule",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Create, preview, list, inspect, toggle, run, or cancel persistent recurring cron tasks managed by DeepChat's scheduler. Always specify timezone and cronExpr clearly; returns queryable and cancellable job IDs.",
            input_signature: "{ action?: 'create' | 'list' | 'get' | 'preview' | 'cancel' | 'delete' | 'toggle' | 'run_now', jobId?: string, name?: string, cronExpr?: string, timezone?: string, prompt?: string, enabled?: boolean, sessionMode?: 'new_session' | 'reuse_session', misfirePolicy?: 'skip' | 'run_once', count?: number, dedupKey?: string }",
            call_example: "{\"action\":\"create\",\"name\":\"Daily Standup\",\"cronExpr\":\"0 9 * * 1-5\",\"timezone\":\"UTC\",\"prompt\":\"Summarize open PRs\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "list", "get", "preview", "cancel", "delete", "toggle", "run_now"], "description": "Scheduler operation (defaults to create)." },
                    "jobId": { "type": "string", "description": "Job ID for get, cancel, delete, toggle, run_now, or updating an existing job." },
                    "name": { "type": "string", "description": "Human-readable task name." },
                    "cronExpr": { "type": "string", "description": "5-field cron expression, e.g. '0 9 * * *'." },
                    "timezone": { "type": "string", "description": "IANA timezone or UTC offset (default 'UTC')." },
                    "prompt": { "type": "string", "description": "Task prompt to execute when the job fires." },
                    "enabled": { "type": "boolean", "description": "Whether the schedule is enabled (default true)." },
                    "sessionMode": { "type": "string", "enum": ["new_session", "reuse_session"], "description": "Whether runs start a new session or reuse the current session." },
                    "misfirePolicy": { "type": "string", "enum": ["skip", "run_once"], "description": "Behavior when a scheduled fire time was missed." },
                    "count": { "type": "integer", "minimum": 1, "maximum": 10, "description": "Number of upcoming timestamps to compute for preview." },
                    "dedupKey": { "type": "string", "description": "Optional idempotency key preventing duplicate schedules." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "wait",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Schedule, inspect, list, or cancel a persistent one-shot timed wait. Persisted across restarts with duplicate-dispatch protection and returns a queryable, cancellable waitId.",
            input_signature: "{ action?: 'create' | 'list' | 'get' | 'cancel', waitId?: string, delaySeconds?: number, delayMs?: number, until?: string | number, timezone?: string, reason?: string, block?: boolean, dedupKey?: string }",
            call_example: "{\"action\":\"create\",\"delaySeconds\":300,\"timezone\":\"UTC\",\"reason\":\"Check build status\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "list", "get", "cancel"], "description": "Wait operation (defaults to create)." },
                    "waitId": { "type": "string", "description": "Wait ID for get or cancel." },
                    "delaySeconds": { "type": "number", "minimum": 0, "description": "Relative delay in seconds." },
                    "delayMs": { "type": "integer", "minimum": 0, "description": "Relative delay in milliseconds." },
                    "until": { "description": "Target timestamp as ISO-8601 string or epoch milliseconds." },
                    "timezone": { "type": "string", "description": "IANA timezone or UTC offset (default 'UTC')." },
                    "reason": { "type": "string", "description": "Description of what is being waited on." },
                    "block": { "type": "boolean", "description": "If true and delay <= 30s, await completion inline." },
                    "dedupKey": { "type": "string", "description": "Optional idempotency key preventing duplicate waits." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "wakeup",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Schedule, inspect, list, trigger, or cancel a one-shot wakeup that resumes this session at a target time or delay with a follow-up prompt. Persisted across restarts with duplicate-dispatch protection.",
            input_signature: "{ action?: 'create' | 'list' | 'get' | 'cancel' | 'trigger', wakeupId?: string, delaySeconds?: number, delayMs?: number, at?: string | number, timezone?: string, prompt?: string, dedupKey?: string }",
            call_example: "{\"action\":\"create\",\"delaySeconds\":600,\"timezone\":\"UTC\",\"prompt\":\"Check deployment metrics\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "list", "get", "cancel", "trigger"], "description": "Wakeup operation (defaults to create)." },
                    "wakeupId": { "type": "string", "description": "Wakeup ID for get, cancel, or trigger." },
                    "delaySeconds": { "type": "number", "minimum": 0, "description": "Relative delay in seconds." },
                    "delayMs": { "type": "integer", "minimum": 0, "description": "Relative delay in milliseconds." },
                    "at": { "description": "Target trigger timestamp as ISO-8601 string or epoch milliseconds." },
                    "timezone": { "type": "string", "description": "IANA timezone or UTC offset (default 'UTC')." },
                    "prompt": { "type": "string", "description": "Prompt delivered when the session wakes up." },
                    "dedupKey": { "type": "string", "description": "Optional idempotency key preventing duplicate wakeups." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "agent",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Spawn, message, list, inspect, or cancel isolated child subagent delegations bound to the current parent session (requires Code mode / allowed orchestration policy).",
            input_signature: "{ action?: 'spawn' | 'send' | 'list' | 'inspect' | 'cancel', delegationId?: string, slotId?: string, targetAgentId?: string, title?: string, prompt?: string }",
            call_example: "{\"action\":\"spawn\",\"title\":\"Inspect tests\",\"prompt\":\"List failing test files\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["spawn", "send", "list", "inspect", "cancel"], "description": "Delegation action (defaults to spawn)." },
                    "delegationId": { "type": "string", "description": "Existing delegation ID for send, inspect, or cancel." },
                    "slotId": { "type": "string", "description": "Optional member slot identifier." },
                    "targetAgentId": { "type": "string", "description": "Optional DeepChat agent ID (defaults to parent session agent)." },
                    "title": { "type": "string", "description": "Short task title for sidebar progress tracking." },
                    "prompt": { "type": "string", "description": "Task instructions for the delegated subagent." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "branch",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Create, list, or cancel an isolated child conversation branch forked from the current session without polluting the parent transcript.",
            input_signature: "{ action?: 'create' | 'list' | 'cancel', name?: string, title?: string, prompt?: string, fromMessageId?: string, delegationId?: string }",
            call_example: "{\"action\":\"create\",\"name\":\"alt-design\",\"prompt\":\"Explore an alternative architecture\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "list", "cancel"], "description": "Branch operation (defaults to create)." },
                    "name": { "type": "string", "description": "Short branch slug or label." },
                    "title": { "type": "string", "description": "Human-readable branch title." },
                    "prompt": { "type": "string", "description": "Optional initial task prompt for the branch." },
                    "fromMessageId": { "type": "string", "description": "Optional parent message ID to fork up to." },
                    "delegationId": { "type": "string", "description": "Branch delegation ID when cancelling." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "goal_update",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Record a structured goal or milestone progress update for this orchestrated session or a specific child delegation.",
            input_signature: "{ goal: string, delegationId?: string, status?: 'in_progress' | 'completed' | 'blocked' | 'cancelled', summary?: string }",
            call_example: "{\"goal\":\"Finish API migration\",\"status\":\"in_progress\",\"summary\":\"2 of 3 modules complete\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "goal": { "type": "string", "minLength": 1, "description": "Current goal or milestone statement." },
                    "delegationId": { "type": "string", "description": "Optional delegation ID owned by this session." },
                    "status": { "type": "string", "enum": ["in_progress", "completed", "blocked", "cancelled"], "description": "Progress status." },
                    "summary": { "type": "string", "description": "Optional concise progress summary." }
                },
                "required": ["goal"]
            }),
        },
        BuiltinToolSpec {
            name: "member_approval_allow",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Approve a pending permission request for a delegated child member owned by this parent session.",
            input_signature: "{ delegationId: string, toolCallId?: string, permissionRequestId?: string, remember?: boolean, reason?: string }",
            call_example: "{\"delegationId\":\"del_123\",\"reason\":\"Safe workspace read/write\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "delegationId": { "type": "string", "minLength": 1, "description": "Delegation ID owned by this parent session." },
                    "toolCallId": { "type": "string", "description": "Optional pending toolCallId on the child session." },
                    "permissionRequestId": { "type": "string", "description": "Optional permissionRequestId on the child session." },
                    "remember": { "type": "boolean", "description": "Remember approval for the child session (default false)." },
                    "reason": { "type": "string", "description": "Optional approval note." }
                },
                "required": ["delegationId"]
            }),
        },
        BuiltinToolSpec {
            name: "member_approval_reject",
            server_name: "agent-core",
            server_icon: "wrench",
            server_description: "Agent core tools",
            effect: "write",
            mode: "sequential",
            description: "Reject a pending permission request for a delegated child member owned by this parent session.",
            input_signature: "{ delegationId: string, toolCallId?: string, permissionRequestId?: string, reason?: string }",
            call_example: "{\"delegationId\":\"del_123\",\"reason\":\"Out of scope\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "delegationId": { "type": "string", "minLength": 1, "description": "Delegation ID owned by this parent session." },
                    "toolCallId": { "type": "string", "description": "Optional pending toolCallId on the child session." },
                    "permissionRequestId": { "type": "string", "description": "Optional permissionRequestId on the child session." },
                    "reason": { "type": "string", "description": "Optional rejection reason." }
                },
                "required": ["delegationId"]
            }),
        },
        BuiltinToolSpec {
            name: "image_generate",
            server_name: "agent-image-generation",
            server_icon: "image",
            server_description: "Agent image generation tools",
            effect: "write",
            mode: "sequential",
            description: "Generate a new image from a text prompt using the configured image generation provider/model, save it to DeepChat's managed artifacts store, and return saved artifact paths and metadata.",
            input_signature: "{ prompt: string, size?: string, quality?: string, outputFormat?: 'png' | 'jpeg' | 'webp', background?: 'auto' | 'transparent' | 'opaque', moderation?: 'auto' | 'low' }",
            call_example: "{\"prompt\":\"A minimalist geometric mountain logo\",\"size\":\"1024x1024\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "minLength": 1, "maxLength": 8000, "description": "Detailed text prompt describing the image to generate." },
                    "size": { "type": "string", "description": "Optional output size such as 1024x1024, 1536x1024, or 1024x1536." },
                    "quality": { "type": "string", "enum": ["auto", "low", "medium", "high", "standard", "hd"], "description": "Optional quality setting." },
                    "outputFormat": { "type": "string", "enum": ["png", "jpeg", "webp"], "description": "Optional image file format." },
                    "background": { "type": "string", "enum": ["auto", "transparent", "opaque"], "description": "Optional background mode." },
                    "moderation": { "type": "string", "enum": ["auto", "low"], "description": "Optional moderation level." }
                },
                "required": ["prompt"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_navigate",
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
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
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
            effect: "read",
            mode: "sequential",
            description: "Extract the current URL, title, viewport dimensions, visible text, and top links from the active external CDP browser page. Optionally pass expectedTargetId/expectedTargetGeneration to detect unexpected page switches.",
            input_signature: "{ maxChars?: number, expectedTargetId?: string, expectedTargetGeneration?: number }",
            call_example: "{\"maxChars\":24000}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "maxChars": { "type": "integer", "minimum": 1, "description": "Maximum characters of visible page text to return (default 24000, max 64000)." },
                    "expectedTargetId": { "type": "string", "description": "Optional targetId expected to be active; fails cleanly if the active page target changed." },
                    "expectedTargetGeneration": { "type": "integer", "description": "Optional target generation expected to be active; fails cleanly if the page switched since the previous step." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_screenshot",
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
            effect: "read",
            mode: "sequential",
            description: "Capture a screenshot of the active external CDP browser page. Note: fullPage screenshots include content below the current viewport; coordinates outside [0, innerWidth) x [0, innerHeight) cannot be clicked directly with yo_browser_click without scrolling first. Pass expectedTargetId and expectedTargetGeneration from the previous result to avoid acting on a different page.",
            input_signature: "{ fullPage?: boolean, expectedTargetId?: string, expectedTargetGeneration?: number }",
            call_example: "{\"fullPage\":false}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "expectedTargetId": { "type": "string", "description": "Expected active page targetId." },
                    "expectedTargetGeneration": { "type": "integer", "description": "Expected active page targetGeneration." },
                    "fullPage": { "type": "boolean", "description": "Capture full scrollable page instead of the current viewport." }
                },
                "required": []
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_evaluate",
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
            effect: "write",
            mode: "sequential",
            description: "Evaluate a JavaScript expression inside the active external CDP browser page and return its JSON-serializable result. Optionally pass expectedTargetId/expectedTargetGeneration to detect unexpected page switches before evaluating.",
            input_signature: "{ expression: string, expectedTargetId?: string, expectedTargetGeneration?: number }",
            call_example: "{\"expression\":\"document.title\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "expression": { "type": "string", "description": "JavaScript expression to evaluate." },
                    "expectedTargetId": { "type": "string", "description": "Optional targetId expected to be active; fails cleanly if the active page target changed." },
                    "expectedTargetGeneration": { "type": "integer", "description": "Optional target generation expected to be active; fails cleanly if the page switched since the previous step." }
                },
                "required": ["expression"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_click",
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
            effect: "write",
            mode: "sequential",
            description: "Click at viewport coordinates (x, y) inside the active external CDP browser page. Coordinates must lie strictly within the current viewport: 0 <= x < window.innerWidth and 0 <= y < window.innerHeight. Scroll elements into view first if they are outside the viewport. Optionally pass waitForPopupMs (0-2000) when expecting a delayed popup/new tab, and expectedTargetId/expectedTargetGeneration to guard against silent page switches.",
            input_signature: "{ x: number, y: number, waitForPopupMs?: number, expectedTargetId?: string, expectedTargetGeneration?: number }",
            call_example: "{\"x\":240,\"y\":160}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number", "description": "Viewport X coordinate in [0, innerWidth)." },
                    "y": { "type": "number", "description": "Viewport Y coordinate in [0, innerHeight)." },
                    "waitForPopupMs": { "type": "integer", "minimum": 0, "maximum": 2000, "description": "Optional bounded wait in milliseconds (up to 2000ms) for a delayed popup or new tab triggered by the click." },
                    "expectedTargetId": { "type": "string", "description": "Optional targetId expected to be active before clicking; fails cleanly if the active page target changed." },
                    "expectedTargetGeneration": { "type": "integer", "description": "Optional target generation expected to be active before clicking; fails cleanly if the page switched since the previous step." }
                },
                "required": ["x", "y"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_type",
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
            effect: "write",
            mode: "sequential",
            description: "Insert text into the currently focused editable element in the active external CDP browser page. Pass expectedTargetId and expectedTargetGeneration from the previous result to avoid acting on a different page.",
            input_signature: "{ text: string, expectedTargetId?: string, expectedTargetGeneration?: number }",
            call_example: "{\"text\":\"hello world\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "expectedTargetId": { "type": "string", "description": "Expected active page targetId." },
                    "expectedTargetGeneration": { "type": "integer", "description": "Expected active page targetGeneration." },
                    "text": { "type": "string", "description": "Text to insert into the focused input/textarea/contenteditable element." }
                },
                "required": ["text"]
            }),
        },
        BuiltinToolSpec {
            name: "yo_browser_scroll",
            server_name: "yobrowser",
            server_icon: "globe",
            server_description: "YoBrowser external CDP browser tools",
            effect: "write",
            mode: "sequential",
            description: "Scroll the active external CDP browser page or a specific scrollable container/sidebar by (deltaX, deltaY) CSS pixels using mouse wheel input at optional viewport coordinates (x, y). Coordinates are in CSS viewport pixels and default to the viewport center when omitted; pass (x, y) inside a scrollable sidebar or container to target it directly. Pass expectedTargetId and expectedTargetGeneration from the previous result to avoid acting on a different page.",
            input_signature: "{ deltaX?: number, deltaY?: number, x?: number, y?: number, expectedTargetId?: string, expectedTargetGeneration?: number }",
            call_example: "{\"deltaY\":600,\"x\":240,\"y\":160}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "expectedTargetId": { "type": "string", "description": "Expected active page targetId." },
                    "expectedTargetGeneration": { "type": "integer", "description": "Expected active page targetGeneration." },
                    "deltaX": { "type": "number", "description": "Horizontal scroll delta in CSS pixels (positive scrolls right)." },
                    "deltaY": { "type": "number", "description": "Vertical scroll delta in CSS pixels (positive scrolls down)." },
                    "x": { "type": "number", "description": "Optional CSS viewport X coordinate in pixels for the wheel event target (defaults to viewport center when omitted; set to target a specific scrollable sidebar or container)." },
                    "y": { "type": "number", "description": "Optional CSS viewport Y coordinate in pixels for the wheel event target (defaults to viewport center when omitted; set to target a specific scrollable sidebar or container)." }
                },
                "required": []
            }),
        },
    ]
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
const O_NOFOLLOW: i32 = 0x10000;
#[cfg(all(target_os = "linux", not(any(target_arch = "aarch64", target_arch = "arm"))))]
const O_NOFOLLOW: i32 = 0x20000;
#[cfg(all(
    unix,
    not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "linux"
    ))
))]
const O_NOFOLLOW: i32 = 0x0100;

/// Writes `bytes` to `path` without following symlinks (`O_NOFOLLOW` on Unix + `lstat` guard).
pub(crate) fn write_file_nofollow(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to write through symbolic link",
            ));
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(O_NOFOLLOW);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

pub(crate) fn is_fully_qualified_windows_path(value: &str) -> bool {
    let slash_norm = value.replace('/', "\\");
    let lower = slash_norm.to_ascii_lowercase();
    let plain = if lower.starts_with("\\\\?\\unc\\") {
        format!("\\\\{}", &slash_norm[8..])
    } else if lower.starts_with("\\\\?\\")
        && slash_norm.len() >= 7
        && slash_norm.as_bytes()[4].is_ascii_alphabetic()
        && slash_norm.as_bytes()[5] == b':'
        && slash_norm.as_bytes()[6] == b'\\'
    {
        slash_norm[4..].to_string()
    } else {
        slash_norm
    };
    let bytes = plain.as_bytes();
    // Drive-qualified: `C:\...`
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        return true;
    }
    // UNC path: `\\server\share` (excluding device namespaces `\\?\` and `\\.\`)
    if let Some(rest) = plain.strip_prefix("\\\\") {
        if rest.starts_with("?\\") || rest.starts_with(".\\") {
            return false;
        }
        let mut parts = rest.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        return !server.is_empty() && !share.is_empty();
    }
    false
}

fn join_windows_path(base: &str, segments: &[&str]) -> PathBuf {
    let mut out = base.trim_end_matches(['\\', '/']).to_string();
    for seg in segments {
        if !seg.is_empty() {
            out.push('\\');
            out.push_str(seg.trim_start_matches(['\\', '/']));
        }
    }
    PathBuf::from(out)
}

/// Resolves a Windows executable without falling back to CWD-before-PATH search.
pub fn resolve_windows_program(name: &str) -> Result<PathBuf, String> {
    resolve_windows_program_with_path(name, None)
}

pub(crate) fn resolve_windows_program_with_path(
    name: &str,
    path_override: Option<&str>,
) -> Result<PathBuf, String> {
    let system_root = std::env::var("SystemRoot")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("windir").ok().filter(|s| !s.trim().is_empty()));
    let env_path = path_override.map(String::from).or_else(|| {
        std::env::var("Path")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("PATH").ok())
    });
    resolve_windows_program_with(
        name,
        system_root.as_deref(),
        env_path.as_deref(),
        |candidate| match std::fs::metadata(candidate) {
            Ok(meta) => Ok(meta.is_file()),
            Err(err) => Err(err.kind()),
        },
    )
}

pub(crate) fn resolve_windows_program_with<F>(
    name: &str,
    system_root: Option<&str>,
    path_env: Option<&str>,
    mut is_file: F,
) -> Result<PathBuf, String>
where
    F: FnMut(&Path) -> Result<bool, std::io::ErrorKind>,
{
    if is_fully_qualified_windows_path(name) {
        return Ok(PathBuf::from(name));
    }
    let root = system_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("C:\\Windows");
    let root_bytes = root.as_bytes();
    if !(root_bytes.len() >= 3
        && root_bytes[0].is_ascii_alphabetic()
        && root_bytes[1] == b':'
        && matches!(root_bytes[2], b'\\' | b'/'))
    {
        return Err("Invalid Windows system directory".into());
    }
    if name.eq_ignore_ascii_case("cmd.exe") {
        return Ok(join_windows_path(root, &["System32", "cmd.exe"]));
    }
    if name.eq_ignore_ascii_case("powershell.exe") {
        return Ok(join_windows_path(
            root,
            &["System32", "WindowsPowerShell", "v1.0", "powershell.exe"],
        ));
    }
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err("Expected an executable name or absolute path".into());
    }
    let file = if name.to_ascii_lowercase().ends_with(".exe") {
        name.to_string()
    } else {
        format!("{name}.exe")
    };
    for entry in path_env.unwrap_or("").split(';') {
        let trimmed = entry.trim();
        let directory = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(trimmed);
        if !is_fully_qualified_windows_path(directory) {
            continue;
        }
        let candidate = join_windows_path(directory, &[&file]);
        match is_file(&candidate) {
            Ok(true) => return Ok(candidate),
            Ok(false) => continue,
            Err(
                std::io::ErrorKind::NotFound
                | std::io::ErrorKind::PermissionDenied
                | std::io::ErrorKind::NotADirectory,
            ) => continue,
            Err(other) => {
                return Err(format!(
                    "Failed checking Windows PATH candidate `{}`: {other:?}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!("Executable not found on the Windows PATH: {name}"))
}

fn normalize_for_boundary(path: &Path, allow_create: bool) -> Result<PathBuf, String> {
    // Use `symlink_metadata` (`lstat`), NOT `Path::exists()`, so dangling symlinks stop the
    // walk and fail `canonicalize()` instead of resolving via their parent directory!
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            return std::fs::canonicalize(path)
                .map_err(|e| format!("failed resolving path `{}`: {e}", path.display()));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !allow_create {
                return Err(format!("path does not exist: {}", path.display()));
            }
        }
        Err(e) => {
            return Err(format!("failed inspecting path `{}`: {e}", path.display()));
        }
    }

    // Walk up until we find an ancestor that exists per `lstat`, canonicalize it, and safely
    // re-append only verified absent normal tail components.
    let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        match std::fs::symlink_metadata(&cur) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cur.file_name() else {
                    return Err(format!("cannot resolve ancestor for {}", path.display()));
                };
                if name == ".." {
                    return Err("parent traversal not allowed in non-existent target".into());
                }
                tail_parts.push(name.to_os_string());
                let Some(parent) = cur.parent() else {
                    return Err(format!("cannot resolve ancestor for {}", path.display()));
                };
                if parent == cur {
                    return Err(format!("cannot resolve ancestor for {}", path.display()));
                }
                cur = parent.to_path_buf();
            }
            Err(e) => {
                return Err(format!("failed inspecting ancestor `{}`: {e}", cur.display()));
            }
        }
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
            if pattern.is_empty() || rel.to_lowercase().contains(pattern) {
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
    if let Some(inc) = include.filter(|s| !s.is_empty()) {
        let Some(file_name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
            return;
        };
        if !file_name.contains(inc) {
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
        .ok()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        });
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

struct ActivePidGuard {
    active_pids: Arc<Mutex<HashMap<String, u32>>>,
    run_key: String,
    pid: Option<u32>,
    armed: bool,
}

impl ActivePidGuard {
    fn disarm(&mut self) {
        self.armed = false;
        if let Ok(mut g) = self.active_pids.lock() {
            g.remove(&self.run_key);
        }
    }
}

impl Drop for ActivePidGuard {
    fn drop(&mut self) {
        if self.armed {
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                kill_process_tree(pid);
            }
            let _ = self.pid;
            if let Ok(mut g) = self.active_pids.lock() {
                g.remove(&self.run_key);
            }
        }
    }
}

fn require_string_param<'a>(
    tool: &str,
    args: &'a Value,
    key: &str,
    aliases: &[&str],
) -> Result<&'a str, String> {
    let found = args
        .get(key)
        .or_else(|| aliases.iter().find_map(|a| args.get(*a)));
    match found {
        None => Err(format!("{tool} requires string parameter '{key}'")),
        Some(v) => match v.as_str() {
            Some(s) => Ok(s),
            None => Err(format!("{tool} parameter '{key}' must be a string")),
        },
    }
}

fn require_non_empty_string_param<'a>(
    tool: &str,
    args: &'a Value,
    key: &str,
    aliases: &[&str],
) -> Result<&'a str, String> {
    let val = require_string_param(tool, args, key, aliases)?;
    if val.trim().is_empty() {
        return Err(format!("{tool} parameter '{key}' must not be empty"));
    }
    Ok(val)
}

fn parse_optional_positive_line_param(args: &Value, key: &str) -> Result<Option<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            if let Some(u) = v.as_u64() {
                if u == 0 {
                    return Err(format!("read_file parameter '{key}' must be >= 1"));
                }
                return Ok(Some(usize::try_from(u).unwrap_or(usize::MAX)));
            }
            if let Some(i) = v.as_i64() {
                if i <= 0 {
                    return Err(format!("read_file parameter '{key}' must be >= 1"));
                }
                return Ok(Some(usize::try_from(i).unwrap_or(usize::MAX)));
            }
            Err(format!(
                "read_file parameter '{key}' must be a positive integer"
            ))
        }
    }
}

fn compile_grep_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, String> {
    let build = |src: &str| {
        RegexBuilder::new(src)
            .case_insensitive(!case_sensitive)
            .build()
    };
    build(pattern)
        .or_else(|_| build(&regex::escape(pattern)))
        .map_err(|e| format!("invalid search pattern: {e}"))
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

async fn drain_exec_output(
    pipe: Option<impl tokio::io::AsyncRead + Unpin>,
    output: &mut Vec<u8>,
) -> std::io::Result<bool> {
    let Some(mut pipe) = pipe else {
        return Ok(false);
    };
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok(truncated);
        }
        let keep = n.min(MAX_EXEC_OUTPUT_BYTES - output.len());
        output.extend_from_slice(&chunk[..keep]);
        truncated |= keep < n;
    }
}

pub(crate) fn character_budget(
    args: &Value,
    default: usize,
    limit: usize,
) -> Result<usize, String> {
    match args.get("maxChars") {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|n| *n > 0)
            .map(|n| n.min(limit as u64) as usize)
            .ok_or_else(|| "maxChars must be a positive integer".to_string()),
    }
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

fn current_toolchain_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win32",
        other => other,
    }
}

fn current_toolchain_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}

fn node_exe_name() -> &'static str {
    if cfg!(windows) { "node.exe" } else { "node" }
}

fn npm_exe_name() -> &'static str {
    if cfg!(windows) { "npm.cmd" } else { "npm" }
}

fn npx_exe_name() -> &'static str {
    if cfg!(windows) { "npx.cmd" } else { "npx" }
}

fn corepack_exe_name() -> &'static str {
    if cfg!(windows) {
        "corepack.cmd"
    } else {
        "corepack"
    }
}

fn uv_exe_name() -> &'static str {
    if cfg!(windows) { "uv.exe" } else { "uv" }
}

fn uvx_exe_name() -> &'static str {
    if cfg!(windows) { "uvx.exe" } else { "uvx" }
}

fn cloudflared_exe_name() -> &'static str {
    if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    }
}

fn normalize_bare_command_name(token: &str) -> String {
    if cfg!(windows) {
        let lower = token.to_ascii_lowercase();
        for ext in [".exe", ".cmd", ".bat", ".com"] {
            if let Some(stripped) = lower.strip_suffix(ext) {
                return stripped.to_string();
            }
        }
        lower
    } else {
        token.to_string()
    }
}

fn assert_safe_toolchain_version(version: &str) -> Result<&str, ToolchainDownloadErr> {
    let valid = !version.is_empty()
        && !version.contains('\0')
        && !version.contains("..")
        && !version.contains('/')
        && !version.contains('\\')
        && version
            .chars()
            .next()
            .is_some_and(|c| c == 'v' || c.is_ascii_alphanumeric())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if valid {
        Ok(version)
    } else {
        Err(ToolchainDownloadErr::new(
            "activation_failed",
            format!("Invalid toolchain version: {version}"),
        ))
    }
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn parse_nvm_version_parts(name: &str) -> Vec<u64> {
    name.trim_start_matches(['v', 'V'])
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

fn list_nvm_version_bins(home: &Path, platform: &str) -> Vec<PathBuf> {
    let root = if platform == "win32" {
        home.join("AppData").join("Roaming").join("nvm")
    } else {
        home.join(".nvm").join("versions").join("node")
    };
    let Ok(read) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            let trimmed = name.trim_start_matches(['v', 'V']);
            trimmed.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .collect();
    names.sort_by(|a, b| {
        let pa = parse_nvm_version_parts(a);
        let pb = parse_nvm_version_parts(b);
        let max_len = pa.len().max(pb.len());
        for i in 0..max_len {
            let va = pa.get(i).copied().unwrap_or(0);
            let vb = pb.get(i).copied().unwrap_or(0);
            if vb != va {
                return vb.cmp(&va);
            }
        }
        b.cmp(a)
    });
    names
        .into_iter()
        .take(NVM_VERSION_SCAN_LIMIT)
        .map(|name| {
            if platform == "win32" {
                root.join(name)
            } else {
                root.join(name).join("bin")
            }
        })
        .collect()
}

pub fn augmented_detection_path_dirs(
    home_dir: Option<&Path>,
    env_path: Option<&OsStr>,
    platform: &str,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_dir = |p: PathBuf| {
        let s = p.to_string_lossy().trim().to_string();
        if s.is_empty() {
            return;
        }
        let key = if platform == "win32" {
            s.to_ascii_lowercase()
        } else {
            s
        };
        if seen.insert(key) {
            dirs.push(p);
        }
    };

    if let Some(raw) = env_path {
        for p in std::env::split_paths(raw) {
            if !p.as_os_str().is_empty() {
                push_dir(p);
            }
        }
    }

    match platform {
        "darwin" => {
            for p in [
                "/opt/homebrew/bin",
                "/opt/homebrew/sbin",
                "/usr/local/bin",
                "/usr/local/sbin",
                "/usr/local/opt/node/bin",
                "/opt/local/bin",
                "/usr/bin",
                "/bin",
            ] {
                push_dir(PathBuf::from(p));
            }
            if let Some(home) = home_dir {
                for rel in [
                    ".local/bin",
                    ".volta/bin",
                    ".fnm/current/bin",
                    ".asdf/shims",
                    ".cargo/bin",
                    ".nvm/current/bin",
                ] {
                    push_dir(home.join(rel));
                }
                for nvm_bin in list_nvm_version_bins(home, "darwin") {
                    push_dir(nvm_bin);
                }
            }
        }
        "linux" => {
            for p in ["/usr/local/bin", "/usr/bin", "/bin"] {
                push_dir(PathBuf::from(p));
            }
            if let Some(home) = home_dir {
                for rel in [
                    ".local/bin",
                    ".volta/bin",
                    ".fnm/current/bin",
                    ".asdf/shims",
                    ".cargo/bin",
                    ".nvm/current/bin",
                ] {
                    push_dir(home.join(rel));
                }
                for nvm_bin in list_nvm_version_bins(home, "linux") {
                    push_dir(nvm_bin);
                }
            }
        }
        "win32" => {
            if let Some(pf) = std::env::var_os("ProgramFiles") {
                push_dir(PathBuf::from(pf).join("nodejs"));
            } else {
                push_dir(PathBuf::from(r"C:\Program Files\nodejs"));
            }
            if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
                push_dir(PathBuf::from(pf86).join("nodejs"));
            } else {
                push_dir(PathBuf::from(r"C:\Program Files (x86)\nodejs"));
            }
            if let Some(appdata) = std::env::var_os("APPDATA") {
                let ad = PathBuf::from(appdata);
                push_dir(ad.join("npm"));
                push_dir(ad.join("nvm"));
                push_dir(ad.join("fnm"));
            }
            if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
                let la = PathBuf::from(local_appdata);
                push_dir(la.join("Programs"));
                push_dir(la.join("fnm"));
            }
            if let Some(home) = home_dir {
                push_dir(home.join("AppData").join("Roaming").join("npm"));
                push_dir(home.join("AppData").join("Local").join("Programs"));
                push_dir(home.join(".local").join("bin"));
                push_dir(home.join(".volta").join("bin"));
                push_dir(home.join(".cargo").join("bin"));
                for nvm_bin in list_nvm_version_bins(home, "win32") {
                    push_dir(nvm_bin);
                }
            }
        }
        _ => {}
    }

    dirs
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn set_unix_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.is_file() {
                let mut perms = meta.permissions();
                perms.set_mode(perms.mode() | 0o755);
                let _ = std::fs::set_permissions(path, perms);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn has_windows_extension(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.ends_with(".exe")
        || lower.ends_with(".cmd")
        || lower.ends_with(".bat")
        || lower.ends_with(".com")
}

fn windows_pathext_list() -> Vec<String> {
    std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn find_on_dirs(command: &str, dirs: &[PathBuf], check_exec: bool) -> Option<PathBuf> {
    let extensions: Vec<String> = if cfg!(windows) && !has_windows_extension(command) {
        windows_pathext_list()
    } else {
        vec![String::new()]
    };
    for dir in dirs {
        if !dir.is_absolute() {
            continue;
        }
        for ext in &extensions {
            let candidate = dir.join(format!("{command}{ext}"));
            let ok = if check_exec {
                is_executable_file(&candidate)
            } else {
                candidate.is_file()
            };
            if ok {
                return Some(candidate);
            }
        }
    }
    None
}

fn has_direct_exe(dir: &Path, exe: &str) -> bool {
    dir.join("bin").join(exe).is_file() || dir.join(exe).is_file()
}

fn infer_node_root_from_executable(exe: &Path) -> PathBuf {
    let dir = exe.parent().unwrap_or(exe);
    if !cfg!(windows) && dir.file_name().and_then(OsStr::to_str) == Some("bin") {
        dir.parent().unwrap_or(dir).to_path_buf()
    } else {
        dir.to_path_buf()
    }
}

fn probe_node_root(root_dir: &Path, require_corepack: bool) -> ProbeOutcome<ResolvedNode> {
    if !root_dir.is_dir() {
        return ProbeOutcome::Missing;
    }
    let candidate_bins: Vec<PathBuf> = if cfg!(windows) {
        vec![root_dir.to_path_buf(), root_dir.join("bin")]
    } else {
        vec![root_dir.join("bin"), root_dir.to_path_buf()]
    };
    for bin_dir in candidate_bins {
        let node = bin_dir.join(node_exe_name());
        let npm = bin_dir.join(npm_exe_name());
        let npx = bin_dir.join(npx_exe_name());
        let corepack = bin_dir.join(corepack_exe_name());
        if node.is_file() && npm.is_file() && npx.is_file() {
            if require_corepack && !corepack.is_file() {
                return ProbeOutcome::Incomplete;
            }
            return ProbeOutcome::Complete(ResolvedNode {
                root_dir: root_dir.to_path_buf(),
                bin_dir,
                node,
                npm,
                npx,
                corepack: corepack.is_file().then_some(corepack),
            });
        }
    }
    ProbeOutcome::Incomplete
}

fn probe_uv_root(root_dir: &Path) -> ProbeOutcome<ResolvedUv> {
    if !root_dir.is_dir() {
        return ProbeOutcome::Missing;
    }
    for bin_dir in [root_dir.to_path_buf(), root_dir.join("bin")] {
        let uv = bin_dir.join(uv_exe_name());
        let uvx = bin_dir.join(uvx_exe_name());
        if uv.is_file() && uvx.is_file() {
            return ProbeOutcome::Complete(ResolvedUv {
                root_dir: root_dir.to_path_buf(),
                bin_dir,
                uv,
                uvx,
            });
        }
        if uv.is_file() || uvx.is_file() {
            return ProbeOutcome::Incomplete;
        }
    }
    ProbeOutcome::Incomplete
}

fn probe_cloudflared_path(target: &Path) -> ProbeOutcome<ResolvedCloudflared> {
    if !target.is_absolute() || target.to_string_lossy().contains('\0') {
        return ProbeOutcome::Missing;
    }
    let exe = if target.is_dir() {
        let direct = target.join(cloudflared_exe_name());
        if is_executable_file(&direct) {
            Some(direct)
        } else {
            let in_bin = target.join("bin").join(cloudflared_exe_name());
            is_executable_file(&in_bin).then_some(in_bin)
        }
    } else if is_executable_file(target) {
        Some(target.to_path_buf())
    } else {
        None
    };
    let Some(cloudflared) = exe else {
        return ProbeOutcome::Missing;
    };
    let bin_dir = cloudflared.parent().unwrap_or(target).to_path_buf();
    ProbeOutcome::Complete(ResolvedCloudflared {
        root_dir: bin_dir.clone(),
        bin_dir,
        cloudflared,
    })
}

fn probe_system_node(dirs: &[PathBuf]) -> ProbeOutcome<ResolvedNode> {
    let Some(node_exe) = find_on_dirs(node_exe_name(), dirs, true) else {
        return ProbeOutcome::Missing;
    };
    let root_dir = infer_node_root_from_executable(&node_exe);
    if let ProbeOutcome::Complete(r) = probe_node_root(&root_dir, false) {
        return ProbeOutcome::Complete(r);
    }
    let bin_dir = node_exe.parent().unwrap_or(&root_dir).to_path_buf();
    let npm = Some(bin_dir.join(npm_exe_name()))
        .filter(|p| p.is_file())
        .or_else(|| find_on_dirs(npm_exe_name(), dirs, false));
    let npx = Some(bin_dir.join(npx_exe_name()))
        .filter(|p| p.is_file())
        .or_else(|| find_on_dirs(npx_exe_name(), dirs, false));
    let (Some(npm), Some(npx)) = (npm, npx) else {
        return ProbeOutcome::Incomplete;
    };
    let corepack = Some(bin_dir.join(corepack_exe_name()))
        .filter(|p| p.is_file())
        .or_else(|| find_on_dirs(corepack_exe_name(), dirs, false));
    ProbeOutcome::Complete(ResolvedNode {
        root_dir,
        bin_dir,
        node: node_exe,
        npm,
        npx,
        corepack,
    })
}

fn probe_system_uv(dirs: &[PathBuf]) -> ProbeOutcome<ResolvedUv> {
    let uv = find_on_dirs(uv_exe_name(), dirs, true);
    let uvx = find_on_dirs(uvx_exe_name(), dirs, true);
    match (uv, uvx) {
        (None, None) => ProbeOutcome::Missing,
        (Some(uv_p), Some(uvx_p)) => {
            let bin_dir = uv_p.parent().unwrap_or(&uv_p).to_path_buf();
            ProbeOutcome::Complete(ResolvedUv {
                root_dir: bin_dir.clone(),
                bin_dir,
                uv: uv_p,
                uvx: uvx_p,
            })
        }
        _ => ProbeOutcome::Incomplete,
    }
}

fn probe_system_cloudflared(dirs: &[PathBuf]) -> ProbeOutcome<ResolvedCloudflared> {
    let Some(cf) = find_on_dirs(cloudflared_exe_name(), dirs, true) else {
        return ProbeOutcome::Missing;
    };
    let bin_dir = cf.parent().unwrap_or(&cf).to_path_buf();
    ProbeOutcome::Complete(ResolvedCloudflared {
        root_dir: bin_dir.clone(),
        bin_dir,
        cloudflared: cf,
    })
}

fn probe_custom_node(custom_path: &str) -> ProbeOutcome<ResolvedNode> {
    if custom_path.is_empty() || custom_path.contains('\0') {
        return ProbeOutcome::Missing;
    }
    let p = Path::new(custom_path);
    if !p.is_absolute() {
        return ProbeOutcome::Missing;
    }
    if p.is_file() {
        let bin_dir = p.parent().unwrap_or(p).to_path_buf();
        let node = if p.file_name().and_then(OsStr::to_str) == Some(node_exe_name()) {
            p.to_path_buf()
        } else {
            bin_dir.join(node_exe_name())
        };
        let npm = bin_dir.join(npm_exe_name());
        let npx = bin_dir.join(npx_exe_name());
        if !is_executable_file(&node) {
            return ProbeOutcome::Missing;
        }
        if !npm.is_file() || !npx.is_file() {
            return ProbeOutcome::Incomplete;
        }
        let corepack = bin_dir.join(corepack_exe_name());
        return ProbeOutcome::Complete(ResolvedNode {
            root_dir: infer_node_root_from_executable(&node),
            bin_dir,
            node,
            npm,
            npx,
            corepack: corepack.is_file().then_some(corepack),
        });
    }
    if p.is_dir() {
        return probe_node_root(p, false);
    }
    ProbeOutcome::Missing
}

fn probe_custom_uv(custom_path: &str) -> ProbeOutcome<ResolvedUv> {
    if custom_path.is_empty() || custom_path.contains('\0') {
        return ProbeOutcome::Missing;
    }
    let p = Path::new(custom_path);
    if !p.is_absolute() {
        return ProbeOutcome::Missing;
    }
    if p.is_file() {
        let bin_dir = p.parent().unwrap_or(p);
        let uv = bin_dir.join(uv_exe_name());
        let uvx = bin_dir.join(uvx_exe_name());
        if !is_executable_file(&uv) && !is_executable_file(&uvx) {
            return ProbeOutcome::Missing;
        }
        if !uv.is_file() || !uvx.is_file() {
            return ProbeOutcome::Incomplete;
        }
        return ProbeOutcome::Complete(ResolvedUv {
            root_dir: bin_dir.to_path_buf(),
            bin_dir: bin_dir.to_path_buf(),
            uv,
            uvx,
        });
    }
    if p.is_dir() {
        return probe_uv_root(p);
    }
    ProbeOutcome::Missing
}

fn probe_custom_cloudflared(custom_path: &str) -> ProbeOutcome<ResolvedCloudflared> {
    if custom_path.is_empty() || custom_path.contains('\0') {
        return ProbeOutcome::Missing;
    }
    probe_cloudflared_path(Path::new(custom_path))
}

fn file_mtime_stamp(path: &Path) -> u128 {
    std::fs::metadata(path)
        .ok()
        .map(|m| {
            let secs = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            secs ^ (m.len() as u128)
        })
        .unwrap_or(0)
}

fn run_command_with_timeout(program: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout_buf = String::new();
                if let Some(mut s) = child.stdout.take() {
                    let _ = s.read_to_string(&mut stdout_buf);
                }
                if !stdout_buf.trim().is_empty() {
                    return Some(stdout_buf);
                }
                let mut stderr_buf = String::new();
                if let Some(mut s) = child.stderr.take() {
                    let _ = s.read_to_string(&mut stderr_buf);
                }
                return (!stderr_buf.trim().is_empty()).then_some(stderr_buf);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn probe_node_version_and_abi(path: &Path) -> (Option<String>, Option<u32>) {
    let out = run_command_with_timeout(
        path,
        &[
            "-e",
            "console.log(JSON.stringify({v:process.version,m:Number(process.versions.modules)}))",
        ],
        Duration::from_millis(TOOLCHAIN_PROBE_TIMEOUT_MS),
    );
    let Some(raw) = out else {
        return (None, None);
    };
    let line = raw.lines().last().unwrap_or("").trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(line) {
        let ver = parsed
            .get("v")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let abi = parsed
            .get("m")
            .and_then(Value::as_u64)
            .or_else(|| {
                parsed
                    .get("m")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<u64>().ok())
            })
            .map(|n| n as u32);
        return (ver, abi);
    }
    (None, None)
}

fn probe_uv_version(path: &Path) -> Option<String> {
    let out = run_command_with_timeout(
        path,
        &["--version"],
        Duration::from_millis(TOOLCHAIN_PROBE_TIMEOUT_MS),
    )?;
    let line = out.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    // `uv 0.13.5 (abc 2026-01-01)` -> `0.13.5`
    let mut parts = line.split_whitespace();
    if let (Some(first), Some(second)) = (parts.next(), parts.next()) {
        if first.eq_ignore_ascii_case("uv")
            && second.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Some(second.to_string());
        }
    }
    Some(line.to_string())
}

fn probe_cloudflared_version(path: &Path) -> Option<String> {
    let out = run_command_with_timeout(
        path,
        &["--version"],
        Duration::from_millis(TOOLCHAIN_PROBE_TIMEOUT_MS),
    )?;
    let line = out.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    // `cloudflared version 2026.10.3 (built ...)` -> `2026.10.3`
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if let Some(pos) = tokens
        .iter()
        .position(|t| t.eq_ignore_ascii_case("version"))
    {
        if let Some(ver) = tokens.get(pos + 1) {
            if ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some((*ver).to_string());
            }
        }
    }
    Some(line.to_string())
}

fn probe_binary_version_with_timeout(path: &Path) -> Option<String> {
    let out = run_command_with_timeout(
        path,
        &["--version"],
        Duration::from_millis(TOOLCHAIN_PROBE_TIMEOUT_MS),
    )?;
    let line = out.lines().next()?.trim().to_string();
    if line.is_empty() { None } else { Some(line) }
}

pub fn parse_semver_triple(version: &str) -> Option<(u32, u32, u32)> {
    let cleaned = version.trim().trim_start_matches(['v', 'V']);
    let mut parts = cleaned.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch_raw = parts.next().unwrap_or("0");
    let patch: u32 = patch_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

pub fn is_node_version_ocr_compatible(version: &str, module_abi: Option<u32>) -> bool {
    let Some(triple) = parse_semver_triple(version) else {
        return false;
    };
    triple >= NODE_OCR_MIN_VER && triple < NODE_OCR_MAX_VER && module_abi == Some(NODE_OCR_MODULE_ABI)
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn parse_response_total_bytes(resp: &reqwest::Response, received_start: u64) -> Option<u64> {
    if resp.status().as_u16() == 206 {
        if let Some(cr) = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
        {
            if let Some((_, total_str)) = cr.rsplit_once('/') {
                if let Ok(total) = total_str.trim().parse::<u64>() {
                    return Some(total);
                }
            }
        }
    }
    resp.content_length().map(|len| received_start + len)
}

fn classify_reqwest_error(err: &reqwest::Error) -> ToolchainDownloadErr {
    let mut full = err.to_string().to_ascii_lowercase();
    let mut cur: Option<&dyn std::error::Error> = std::error::Error::source(err);
    while let Some(src) = cur {
        full.push(' ');
        full.push_str(&src.to_string().to_ascii_lowercase());
        cur = src.source();
    }
    if err.is_timeout() || full.contains("timed out") || full.contains("timeout") {
        return ToolchainDownloadErr::new("timeout", format!("Toolchain download timed out: {err}"));
    }
    if full.contains("proxy") || full.contains("407") {
        return ToolchainDownloadErr::new(
            "proxy",
            format!("Toolchain download failed through proxy: {err}"),
        );
    }
    if full.contains("dns")
        || full.contains("failed to lookup address")
        || full.contains("nodename nor servname")
        || full.contains("no such host")
        || full.contains("name or service not known")
        || full.contains("resolve")
    {
        return ToolchainDownloadErr::new(
            "dns",
            format!("Toolchain download DNS lookup failed: {err}"),
        );
    }
    ToolchainDownloadErr::new("http", format!("Toolchain download failed: {err}"))
}

fn classify_io_err(context: &str, err: &std::io::Error) -> ToolchainDownloadErr {
    ToolchainDownloadErr::new("disk", format!("{context}: {err}"))
}

fn extract_zip_archive(archive_path: &Path, dest_dir: &Path) -> Result<(), ToolchainDownloadErr> {
    let file = std::fs::File::open(archive_path)
        .map_err(|e| classify_io_err("Failed opening ZIP archive", &e))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| ToolchainDownloadErr::new("disk", format!("Invalid ZIP archive: {e}")))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| ToolchainDownloadErr::new("disk", format!("ZIP entry error: {e}")))?;
        let Some(enclosed) = entry.enclosed_name().map(PathBuf::from) else {
            continue;
        };
        let out_path = dest_dir.join(enclosed);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| classify_io_err("Failed creating ZIP directory", &e))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| classify_io_err("Failed creating parent directory", &e))?;
            }
            let mut out_f = std::fs::File::create(&out_path)
                .map_err(|e| classify_io_err("Failed creating extracted file", &e))?;
            std::io::copy(&mut entry, &mut out_f)
                .map_err(|e| classify_io_err("Failed writing extracted file", &e))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Some(mode) = entry.unix_mode() {
                    if mode != 0 {
                        let perms = std::fs::Permissions::from_mode((mode & 0o777) | 0o600);
                        let _ = std::fs::set_permissions(&out_path, perms);
                    }
                }
            }
        }
    }
    Ok(())
}

fn take_extracted_root(kind: &str, extract_dir: &Path) -> PathBuf {
    let is_complete = |dir: &Path| match kind {
        "node" => {
            matches!(probe_node_root(dir, true), ProbeOutcome::Complete(_))
                || matches!(probe_node_root(dir, false), ProbeOutcome::Complete(_))
        }
        "uv" => matches!(probe_uv_root(dir), ProbeOutcome::Complete(_)),
        "cloudflared" => matches!(probe_cloudflared_path(dir), ProbeOutcome::Complete(_)),
        _ => false,
    };
    if is_complete(extract_dir) {
        return extract_dir.to_path_buf();
    }
    if let Ok(read) = std::fs::read_dir(extract_dir) {
        let entries: Vec<PathBuf> = read
            .flatten()
            .filter(|e| e.file_name().to_string_lossy() != ".DS_Store")
            .map(|e| e.path())
            .collect();
        if entries.len() == 1 && entries[0].is_dir() {
            return entries[0].clone();
        }
    }
    extract_dir.to_path_buf()
}

fn chmod_toolchain_executables(kind: &str, root_dir: &Path) {
    let names: &[&str] = match kind {
        "node" => &[
            node_exe_name(),
            npm_exe_name(),
            npx_exe_name(),
            corepack_exe_name(),
        ],
        "uv" => &[uv_exe_name(), uvx_exe_name()],
        "cloudflared" => &[cloudflared_exe_name()],
        _ => &[],
    };
    for base in [root_dir.to_path_buf(), root_dir.join("bin")] {
        for name in names {
            let p = base.join(name);
            if p.exists() {
                set_unix_executable(&p);
            }
        }
    }
}

fn replace_directory_atomic(source_dir: &Path, dest_dir: &Path) -> Result<(), ToolchainDownloadErr> {
    let Some(parent) = dest_dir.parent() else {
        return Err(ToolchainDownloadErr::new(
            "activation_failed",
            "Invalid toolchain activation target",
        ));
    };
    let Some(base_name) = dest_dir.file_name().and_then(OsStr::to_str) else {
        return Err(ToolchainDownloadErr::new(
            "activation_failed",
            "Invalid toolchain activation folder name",
        ));
    };
    std::fs::create_dir_all(parent).map_err(|e| {
        ToolchainDownloadErr::new("activation_failed", format!("Could not create target dir: {e}"))
    })?;

    let next_dir = parent.join(format!("{base_name}.next"));
    let prev_dir = parent.join(format!("{base_name}.prev"));
    let _ = std::fs::remove_dir_all(&next_dir);
    if prev_dir.exists() {
        let archived = parent.join(format!("{base_name}.prev.{}", now_ms()));
        if std::fs::rename(&prev_dir, &archived).is_err() {
            let _ = std::fs::remove_dir_all(&prev_dir);
        }
    }

    std::fs::rename(source_dir, &next_dir).map_err(|e| {
        ToolchainDownloadErr::new(
            "activation_failed",
            format!("Could not stage extracted runtime: {e}"),
        )
    })?;

    if dest_dir.exists() {
        if let Err(e) = std::fs::rename(dest_dir, &prev_dir) {
            let _ = std::fs::remove_dir_all(&next_dir);
            return Err(ToolchainDownloadErr::new(
                "activation_failed",
                format!("Could not move previous runtime aside: {e}"),
            ));
        }
    }

    if let Err(e) = std::fs::rename(&next_dir, dest_dir) {
        if prev_dir.exists() && !dest_dir.exists() {
            let _ = std::fs::rename(&prev_dir, dest_dir);
        }
        let _ = std::fs::remove_dir_all(&next_dir);
        return Err(ToolchainDownloadErr::new(
            "activation_failed",
            format!("Could not activate staged runtime: {e}"),
        ));
    }

    let _ = std::fs::remove_dir_all(&prev_dir);
    Ok(())
}

fn gc_unreachable_toolchain_trees(
    managed_root: &Path,
    keep_dirs: &HashSet<PathBuf>,
    skip_kinds: &HashSet<String>,
    collect_download: bool,
) {
    for kind in ["node", "uv", "cloudflared"] {
        if skip_kinds.contains(kind) {
            continue;
        }
        let kind_root = managed_root.join(kind);
        let Ok(read) = std::fs::read_dir(&kind_root) else {
            continue;
        };
        for entry in read.flatten() {
            let p = entry.path();
            if keep_dirs.contains(&p) {
                continue;
            }
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
    if collect_download {
        let _ = std::fs::remove_dir_all(managed_root.join("download"));
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::open_main_db_handle;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::get;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_test_tools(tmp: &Path) -> ToolsAndToolchainsService {
        let storage = Arc::new(
            StorageRuntime::start_in_process(tmp.to_path_buf()).expect("start test storage"),
        );
        let handle = open_main_db_handle(&storage, None, None).expect("open main db");
        ToolsAndToolchainsService::new(storage, handle, tmp.join("app"))
    }

    fn write_exec_script(path: &Path, content: &str) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::write(path, content).unwrap();
        set_unix_executable(path);
    }

    #[test]
    fn runtime_versions_json_parses_pinned_versions_and_rejects_win32_arm64_cloudflared() {
        let catalog = RuntimeVersionsCatalog::embedded();
        assert_eq!(catalog.node, "v24.22.1");
        assert_eq!(catalog.uv, "0.13.5");
        assert_eq!(catalog.cloudflared, "2026.10.3");

        let node_mac = catalog.resolve_artifact("node", "darwin", "arm64").unwrap();
        assert_eq!(node_mac.filename, "node-v24.22.1-darwin-arm64.tar.gz");
        assert_eq!(
            node_mac.official_url,
            "https://nodejs.org/dist/v24.22.1/node-v24.22.1-darwin-arm64.tar.gz"
        );
        assert_eq!(
            node_mac.mirror_url.as_deref(),
            Some("https://npmmirror.com/mirrors/node/v24.22.1/node-v24.22.1-darwin-arm64.tar.gz")
        );
        assert_eq!(node_mac.archive_sha256.len(), 64);

        let uv_lin = catalog.resolve_artifact("uv", "linux", "x64").unwrap();
        assert_eq!(
            uv_lin.official_url,
            "https://github.com/astral-sh/uv/releases/download/0.13.5/uv-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert!(uv_lin.mirror_url.is_none());

        let cf_mac = catalog
            .resolve_artifact("cloudflared", "darwin", "arm64")
            .unwrap();
        assert_eq!(
            cf_mac.official_url,
            "https://github.com/cloudflare/cloudflared/releases/download/2026.10.3/cloudflared-darwin-arm64.tgz"
        );

        let unsupported = catalog
            .resolve_artifact("cloudflared", "win32", "arm64")
            .unwrap_err();
        assert_eq!(unsupported.reason, "unsupported_platform");

        // OCR Node semver + ABI 137 checks
        assert!(is_node_version_ocr_compatible("v24.22.1", Some(137)));
        assert!(is_node_version_ocr_compatible("24.23.0", Some(137)));
        assert!(!is_node_version_ocr_compatible("v24.22.0", Some(137)));
        assert!(!is_node_version_ocr_compatible("v25.0.0", Some(137)));
        assert!(!is_node_version_ocr_compatible("v24.22.1", Some(127)));
        assert!(!is_node_version_ocr_compatible("v24.22.1", None));
    }

    #[test]
    fn augmented_path_detects_nvm_ordering_and_unix_executable_bit() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        // Create two nvm node versions: v22.10.0 and v24.22.1 -> v24.22.1 must come first
        let nvm_old = home.join(".nvm/versions/node/v22.10.0/bin");
        let nvm_new = home.join(".nvm/versions/node/v24.22.1/bin");
        std::fs::create_dir_all(&nvm_old).unwrap();
        std::fs::create_dir_all(&nvm_new).unwrap();

        let dirs = augmented_detection_path_dirs(Some(home), None, "darwin");
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&home.join(".local/bin")));
        assert!(dirs.contains(&home.join(".volta/bin")));
        assert!(dirs.contains(&home.join(".cargo/bin")));

        let pos_new = dirs.iter().position(|d| d == &nvm_new).unwrap();
        let pos_old = dirs.iter().position(|d| d == &nvm_old).unwrap();
        assert!(
            pos_new < pos_old,
            "Expected newest nvm version first ({pos_new} < {pos_old})"
        );

        // Verify Unix executable bit check & uv completeness (requires both uv and uvx)
        let custom_bin = tmp.path().join("bin-test");
        std::fs::create_dir_all(&custom_bin).unwrap();
        let uv_path = custom_bin.join(uv_exe_name());
        std::fs::write(&uv_path, "#!/bin/sh\necho uv 0.13.5\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Non-executable file must NOT be detected on Unix!
            std::fs::set_permissions(&uv_path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(find_on_dirs(uv_exe_name(), std::slice::from_ref(&custom_bin), true).is_none());
            // Make executable -> detected, but still Incomplete without uvx!
            std::fs::set_permissions(&uv_path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(matches!(
                probe_system_uv(std::slice::from_ref(&custom_bin)),
                ProbeOutcome::Incomplete
            ));
        }
        let uvx_path = custom_bin.join(uvx_exe_name());
        write_exec_script(&uvx_path, "#!/bin/sh\necho uvx\n");
        assert!(matches!(
            probe_system_uv(std::slice::from_ref(&custom_bin)),
            ProbeOutcome::Complete(_)
        ));
    }

    #[tokio::test]
    async fn versioned_and_legacy_managed_resolution_and_command_rewriting() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_tools(tmp.path());

        // Set up versioned managed `uv` at `<userData>/toolchains/uv/0.13.5/`
        let uv_ver_dir = tmp.path().join("toolchains/uv/0.13.5");
        write_exec_script(&uv_ver_dir.join(uv_exe_name()), "#!/bin/sh\necho 'uv 0.13.5 (test)'\n");
        write_exec_script(&uv_ver_dir.join(uvx_exe_name()), "#!/bin/sh\necho uvx\n");

        // Set up legacy unversioned `cloudflared` at `<userData>/toolchains/cloudflared/`
        let cf_legacy = tmp.path().join("toolchains/cloudflared");
        write_exec_script(
            &cf_legacy.join(cloudflared_exe_name()),
            "#!/bin/sh\necho 'cloudflared version 2026.10.3 (built test)'\n",
        );

        // Select managed for uv & cloudflared
        svc.handle_route(
            "toolchains.setSource",
            &json!({ "kind": "uv", "selection": { "source": "managed", "version": "0.13.5" } }),
        )
        .await
        .unwrap()
        .unwrap();
        svc.handle_route(
            "toolchains.setSource",
            &json!({ "kind": "cloudflared", "selection": { "source": "managed" } }),
        )
        .await
        .unwrap()
        .unwrap();

        let resolved_uv = svc.resolve_binary("uv").expect("versioned managed uv");
        assert_eq!(resolved_uv, uv_ver_dir.join(uv_exe_name()));
        assert_eq!(
            svc.rewrite_command("uvx"),
            uv_ver_dir.join(uvx_exe_name()).display().to_string()
        );

        let resolved_cf = svc
            .resolve_binary("cloudflared")
            .expect("legacy unversioned managed cloudflared");
        assert_eq!(resolved_cf, cf_legacy.join(cloudflared_exe_name()));
        assert_eq!(
            svc.rewrite_command("cloudflared"),
            cf_legacy.join(cloudflared_exe_name()).display().to_string()
        );

        let bin_dirs = svc.resolved_bin_dirs();
        assert!(bin_dirs.contains(&uv_ver_dir));
        assert!(bin_dirs.contains(&cf_legacy));

        // Managed status for `node` MUST NOT falsely report ready when only system exists
        svc.handle_route(
            "toolchains.setSource",
            &json!({ "kind": "node", "selection": { "source": "managed", "version": "v24.22.1" } }),
        )
        .await
        .unwrap()
        .unwrap();
        let snap = svc
            .handle_route("toolchains.getStatus", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snap["node"]["availability"], "missing");
        assert_eq!(snap["node"]["managedAvailable"], false);
        assert_eq!(snap["uv"]["availability"], "ready");
        assert_eq!(snap["uv"]["managedAvailable"], true);
        assert_eq!(snap["cloudflared"]["availability"], "ready");
    }

    #[tokio::test]
    async fn download_sha256_verification_range_resume_and_atomic_activation() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_tools(tmp.path());

        // Create a real payload script and compute its exact SHA-256
        let payload = b"#!/bin/sh\necho 'cloudflared version 2026.10.3 (mock)'\n".to_vec();
        let valid_sha: String = Sha256::digest(&payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let payload_len = payload.len();

        let range_hits = Arc::new(AtomicUsize::new(0));
        let range_hits_srv = Arc::clone(&range_hits);
        let body_bytes = payload.clone();

        let app = Router::new().route(
            "/cloudflared-bin",
            get(move |headers: HeaderMap| {
                let data = body_bytes.clone();
                let hits = Arc::clone(&range_hits_srv);
                async move {
                    if let Some(range_val) = headers.get("range").and_then(|v| v.to_str().ok()) {
                        if let Some(rest) = range_val.strip_prefix("bytes=") {
                            if let Some((start_s, _)) = rest.split_once('-') {
                                if let Ok(start) = start_s.parse::<usize>() {
                                    if start >= data.len() {
                                        return (
                                            StatusCode::RANGE_NOT_SATISFIABLE,
                                            HeaderMap::new(),
                                            Body::empty(),
                                        );
                                    }
                                    hits.fetch_add(1, Ordering::SeqCst);
                                    let mut out_h = HeaderMap::new();
                                    out_h.insert(
                                        "content-range",
                                        format!("bytes {start}-{}/{}", data.len() - 1, data.len())
                                            .parse()
                                            .unwrap(),
                                    );
                                    return (
                                        StatusCode::PARTIAL_CONTENT,
                                        out_h,
                                        Body::from(data[start..].to_vec()),
                                    );
                                }
                            }
                        }
                    }
                    (StatusCode::OK, HeaderMap::new(), Body::from(data))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://127.0.0.1:{port}/cloudflared-bin");

        let staging = tmp.path().join("toolchains/download/cloudflared-2026.10.3");
        std::fs::create_dir_all(&staging).unwrap();
        let archive_dest = staging.join("cloudflared-linux-amd64");
        let partial_path = staging.join("cloudflared-linux-amd64.partial");
        let cancel = CancellationToken::new();

        // 1. Pre-populate half of .partial -> HTTP Range resume completes and verifies SHA-256!
        std::fs::write(&partial_path, &payload[..payload_len / 2]).unwrap();
        svc.download_verified_archive(
            "cloudflared",
            &url,
            &archive_dest,
            &valid_sha,
            false,
            &cancel,
        )
        .await
        .expect("range resumed download must pass sha256");
        assert_eq!(range_hits.load(Ordering::SeqCst), 1);
        assert!(archive_dest.is_file());
        assert!(!partial_path.exists());

        // 2. Atomic extraction + activation places executable at `<userData>/toolchains/cloudflared/2026.10.3/`
        svc.extract_and_activate_archive(
            "cloudflared",
            "2026.10.3",
            "cloudflared-linux-amd64",
            &archive_dest,
            &staging,
            &cancel,
        )
        .await
        .expect("raw cloudflared activation must succeed");
        let activated = tmp
            .path()
            .join("toolchains/cloudflared/2026.10.3")
            .join(cloudflared_exe_name());
        assert!(is_executable_file(&activated));

        // 3. Corrupt expected SHA-256 must fail with `checksum_mismatch` AND delete `.partial`!
        let bad_dest = tmp.path().join("toolchains/download/bad-test/cloudflared-linux-amd64");
        let bad_partial = tmp
            .path()
            .join("toolchains/download/bad-test/cloudflared-linux-amd64.partial");
        let err = svc
            .download_verified_archive(
                "cloudflared",
                &url,
                &bad_dest,
                "0000000000000000000000000000000000000000000000000000000000000000",
                true,
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(err.reason, "checksum_mismatch");
        assert!(!bad_partial.exists(), "Corrupt .partial must be deleted");
        assert!(!bad_dest.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dangling_symlink_and_nofollow_block_workspace_escape() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let svc = make_test_tools(tmp.path());

        // 1. Dangling symlink pointing outside workspace MUST be rejected by normalize_for_boundary & write_file
        let outside_new = outside.join("escaped.txt");
        let dangling_link = ws.join("dangling.txt");
        symlink(&outside_new, &dangling_link).unwrap();

        assert!(normalize_for_boundary(&dangling_link, true).is_err());
        let write_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws.to_str().unwrap()),
                "write_file",
                &json!({ "path": "dangling.txt", "content": "pwned" }),
            )
            .await;
        assert!(write_res.is_err(), "dangling symlink write must be rejected");
        assert!(!outside_new.exists(), "must never create file outside workspace");

        // 2. Dangling directory symlink ancestor MUST also fail closed
        let dangling_dir = ws.join("dangling-dir");
        symlink(outside.join("nonexistent-dir"), &dangling_dir).unwrap();
        assert!(normalize_for_boundary(&dangling_dir.join("child.txt"), true).is_err());

        // 3. write_file_nofollow refuses writing directly through an existing symlink
        let real_inside = ws.join("real.txt");
        std::fs::write(&real_inside, "original").unwrap();
        let sym_inside = ws.join("alias.txt");
        symlink(&real_inside, &sym_inside).unwrap();
        assert!(write_file_nofollow(&sym_inside, b"overwritten").is_err());
        assert_eq!(std::fs::read_to_string(&real_inside).unwrap(), "original");

        // 4. Legitimate new file inside workspace still succeeds
        let ok_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws.to_str().unwrap()),
                "write_file",
                &json!({ "path": "subdir/ok.txt", "content": "hello" }),
            )
            .await
            .expect("legitimate write should succeed");
        assert_eq!(ok_res["written"], json!(true));
        assert_eq!(std::fs::read_to_string(ws.join("subdir/ok.txt")).unwrap(), "hello");
    }

    #[test]
    fn resolve_windows_program_guards_system_shells_and_path_entries() {
        let cmd = resolve_windows_program_with("cmd.exe", Some("D:\\Windows"), None, |_| Ok(false))
            .unwrap();
        assert_eq!(cmd, PathBuf::from("D:\\Windows\\System32\\cmd.exe"));

        let ps = resolve_windows_program_with(
            "powershell.exe",
            Some("C:\\Windows"),
            None,
            |_| Ok(false),
        )
        .unwrap();
        assert_eq!(
            ps,
            PathBuf::from("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe")
        );

        // Fully-qualified drive and UNC paths pass through unchanged
        assert_eq!(
            resolve_windows_program_with("C:\\Tools\\git.exe", None, None, |_| Ok(false)).unwrap(),
            PathBuf::from("C:\\Tools\\git.exe")
        );
        assert_eq!(
            resolve_windows_program_with("\\\\server\\share\\tool.exe", None, None, |_| Ok(false))
                .unwrap(),
            PathBuf::from("\\\\server\\share\\tool.exe")
        );

        // Drive-relative and CWD entries in PATH are skipped; only fully-qualified PATH entries are checked
        let mut probed: Vec<String> = Vec::new();
        let resolved = resolve_windows_program_with(
            "git",
            Some("C:\\Windows"),
            Some(".;relative\\bin;\\drive-relative;\"C:\\Program Files\\Git\\cmd\";\\\\files\\bin"),
            |p| {
                let s = p.to_string_lossy().into_owned();
                probed.push(s.clone());
                Ok(s == "C:\\Program Files\\Git\\cmd\\git.exe")
            },
        )
        .unwrap();
        assert_eq!(resolved, PathBuf::from("C:\\Program Files\\Git\\cmd\\git.exe"));
        assert_eq!(probed, vec!["C:\\Program Files\\Git\\cmd\\git.exe"]);

        // Invalid SystemRoot and bare path-traversal names are rejected
        assert!(resolve_windows_program_with("cmd.exe", Some("relative"), None, |_| Ok(false)).is_err());
        assert!(resolve_windows_program_with("..\\evil.exe", Some("C:\\Windows"), None, |_| Ok(true)).is_err());
    }

    #[tokio::test]
    async fn coalesced_toolchain_install_propagates_failure_cancellation_and_immediate_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = Arc::new(make_test_tools(tmp.path()));

        // 1. Failure propagation: second caller receives the exact Err, never a false Ok
        {
            let started = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let svc1 = Arc::clone(&svc);
            let started1 = Arc::clone(&started);
            let release1 = Arc::clone(&release);
            let leader = tokio::spawn(async move {
                svc1.run_coalesced_toolchain_install("uv", |_cancel| async move {
                    started1.notify_one();
                    release1.notified().await;
                    Err("checksum_mismatch: archive corrupted".to_string())
                })
                .await
            });
            started.notified().await;

            let svc2 = Arc::clone(&svc);
            let waiter = tokio::spawn(async move {
                svc2.run_coalesced_toolchain_install("uv", |_cancel| async move {
                    panic!("waiter must not execute work closure while leader is in flight")
                })
                .await
            });
            tokio::task::yield_now().await;
            release.notify_one();

            let (r1, r2) = tokio::time::timeout(Duration::from_secs(3), async {
                (leader.await.unwrap(), waiter.await.unwrap())
            })
            .await
            .expect("coalesced failure must not hang");
            assert_eq!(r1.unwrap_err(), "checksum_mismatch: archive corrupted");
            assert_eq!(r2.unwrap_err(), "checksum_mismatch: archive corrupted");
        }

        // 2. Cancellation propagation: second caller receives cancelled status, never false "ok"
        {
            let started = Arc::new(tokio::sync::Notify::new());
            let svc1 = Arc::clone(&svc);
            let started1 = Arc::clone(&started);
            let leader = tokio::spawn(async move {
                svc1.run_coalesced_toolchain_install("node", |cancel| async move {
                    started1.notify_one();
                    cancel.cancelled().await;
                    Ok(json!({ "status": "cancelled", "reason": "cancelled" }))
                })
                .await
            });
            started.notified().await;

            let svc2 = Arc::clone(&svc);
            let waiter = tokio::spawn(async move {
                svc2.run_coalesced_toolchain_install("node", |_cancel| async move {
                    panic!("waiter must not run work")
                })
                .await
            });
            tokio::task::yield_now().await;

            let cancel_res = svc
                .handle_route("toolchains.cancelInstall", &json!({ "kind": "node" }))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(cancel_res["cancelled"], true);

            let (r1, r2) = tokio::time::timeout(Duration::from_secs(3), async {
                (leader.await.unwrap(), waiter.await.unwrap())
            })
            .await
            .expect("coalesced cancellation must not hang");
            assert_eq!(r1.unwrap()["status"], "cancelled");
            assert_eq!(r2.unwrap()["status"], "cancelled");
        }

        // 3. Immediate completion race: waiter subscribes while leader completes immediately — must NEVER hang
        {
            for _ in 0..32 {
                let svc1 = Arc::clone(&svc);
                let svc2 = Arc::clone(&svc);
                let (r1, r2) = tokio::time::timeout(Duration::from_secs(3), async {
                    let f1 = svc1.run_coalesced_toolchain_install("cloudflared", |_cancel| async {
                        Err("network unreachable".to_string())
                    });
                    let f2 = svc2.run_coalesced_toolchain_install("cloudflared", |_cancel| async {
                        Err("network unreachable".to_string())
                    });
                    tokio::join!(f1, f2)
                })
                .await
                .expect("immediate completion race must never hang");
                assert_eq!(r1.unwrap_err(), "network unreachable");
                assert_eq!(r2.unwrap_err(), "network unreachable");
            }
        }
    }

    #[test]
    fn canonicalizes_process_and_legacy_exec_stop_and_filters_by_tool_mode() {
        // T02: canonical `process` and legacy `exec_stop` alias both normalize to `process`
        assert_eq!(
            canonicalize_disabled_tool_names(&["exec_stop".into(), "read_file".into()]),
            vec!["process".to_string(), "read_file".to_string()]
        );
        assert_eq!(
            canonicalize_disabled_tool_names(&["process".into(), "exec_stop".into()]),
            vec!["process".to_string()]
        );
        assert_eq!(
            canonicalize_disabled_tool_names(&[
                "cronjob".into(),
                "question".into(),
                "deepchat_subagents".into(),
            ]),
            vec![
                "agent".to_string(),
                "ask_user".to_string(),
                "schedule".to_string(),
            ]
        );

        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(StorageRuntime::start_in_process(dir.path().to_path_buf()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let svc = ToolsAndToolchainsService::new(storage, handle, dir.path().to_path_buf());

        // T04-T08: all built-in tools registered in full catalog + find_files clarifies substring semantics
        let all = svc.list_builtin_tool_definitions();
        let all_names: Vec<&str> = all
            .iter()
            .filter_map(|d| d.pointer("/function/name").and_then(Value::as_str))
            .collect();
        for expected in [
            "read_file",
            "write_file",
            "edit_text",
            "list_dir",
            "find_files",
            "grep_search",
            "exec",
            "process",
            "web_fetch",
            "html_render",
            "html_render_section",
            "ask_user",
            "schedule",
            "wait",
            "wakeup",
            "agent",
            "branch",
            "goal_update",
            "member_approval_allow",
            "member_approval_reject",
            "image_generate",
        ] {
            assert!(
                all_names.contains(&expected),
                "missing built-in tool `{expected}` in {all_names:?}"
            );
        }
        assert!(!all_names.contains(&"exec_stop"));
        let find_files = all
            .iter()
            .find(|d| d.pointer("/function/name").and_then(Value::as_str) == Some("find_files"))
            .unwrap();
        let ff_desc = find_files
            .pointer("/function/description")
            .and_then(Value::as_str)
            .unwrap();
        assert!(
            ff_desc.contains("substring") && ff_desc.contains("glob"),
            "find_files description should clarify substring vs glob: {ff_desc}"
        );

        // T01: mode filtering produces distinct sets across minimal / agent / code
        let names_for = |mode: &str, orch: bool, img: bool| -> Vec<String> {
            svc.list_builtin_tool_definitions_for_context(mode, orch, img)
                .into_iter()
                .filter_map(|d| d.pointer("/function/name").and_then(Value::as_str).map(String::from))
                .collect()
        };
        let minimal = names_for("minimal", false, false);
        let agent = names_for("agent", false, false);
        let code = names_for("code", true, false);
        let code_img = names_for("code", true, true);

        assert!(minimal.contains(&"read_file".to_string()));
        assert!(minimal.contains(&"ask_user".to_string()));
        assert!(minimal.contains(&"html_render".to_string()));
        assert!(!minimal.contains(&"write_file".to_string()));
        assert!(!minimal.contains(&"edit_text".to_string()));
        assert!(!minimal.contains(&"exec".to_string()));
        assert!(!minimal.contains(&"process".to_string()));
        assert!(!minimal.contains(&"agent".to_string()));
        assert!(!minimal.contains(&"image_generate".to_string()));

        assert!(agent.contains(&"write_file".to_string()));
        assert!(agent.contains(&"exec".to_string()));
        assert!(agent.contains(&"process".to_string()));
        assert!(!agent.contains(&"agent".to_string()));
        assert!(!agent.contains(&"image_generate".to_string()));

        assert!(code.contains(&"agent".to_string()));
        assert!(code.contains(&"branch".to_string()));
        assert!(code.contains(&"goal_update".to_string()));
        assert!(code.contains(&"member_approval_allow".to_string()));
        assert!(code.contains(&"member_approval_reject".to_string()));
        assert!(!code.contains(&"image_generate".to_string()));
        assert!(code_img.contains(&"image_generate".to_string()));
    }

    #[tokio::test]
    async fn t15_write_file_and_side_effect_tools_reject_missing_or_non_string_required_params() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let svc = make_test_tools(tmp.path());
        let ws_str = ws.to_str().unwrap();

        let specimen = ws.join("specimen.log");
        let original = b"One\nTwo\nThree\nFour\n";
        assert_eq!(original.len(), 19);
        std::fs::write(&specimen, original).unwrap();

        let invalid_payloads = [
            json!({ "path": "specimen.log" }),
            json!({ "path": "specimen.log", "content": null }),
            json!({ "path": "specimen.log", "content": 123 }),
            json!({ "path": "specimen.log", "content": {} }),
            json!({ "path": "specimen.log", "content": [] }),
            json!({ "path": "specimen.log", "content": true }),
        ];
        for payload in &invalid_payloads {
            let err = svc
                .execute_builtin_tool("s1", Some(ws_str), "write_file", payload)
                .await
                .unwrap_err();
            assert!(
                err.contains("content"),
                "expected error mentioning 'content' for {payload}, got: {err}"
            );
            assert_eq!(
                std::fs::read(&specimen).unwrap(),
                original,
                "existing 19-byte file must remain untouched for {payload}"
            );
        }

        // Non-existent path and its parent directory must NOT be created when content is invalid
        let absent_nested = ws.join("never-created/new.log");
        for payload in [
            json!({ "path": "never-created/new.log" }),
            json!({ "path": "never-created/new.log", "content": null }),
        ] {
            let err = svc
                .execute_builtin_tool("s1", Some(ws_str), "write_file", &payload)
                .await
                .unwrap_err();
            assert!(err.contains("content"), "got: {err}");
            assert!(!absent_nested.exists());
            assert!(!ws.join("never-created").exists());
        }

        // Missing or non-string path fails cleanly
        assert!(
            svc.execute_builtin_tool("s1", Some(ws_str), "write_file", &json!({ "content": "x" }))
                .await
                .unwrap_err()
                .contains("path")
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "write_file",
                &json!({ "path": 42, "content": "x" })
            )
            .await
            .unwrap_err()
            .contains("path")
        );

        // Explicit empty string "" is allowed per product policy
        let empty_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "write_file",
                &json!({ "path": "specimen.log", "content": "" }),
            )
            .await
            .expect("explicit empty content should succeed");
        assert_eq!(empty_res["written"], true);
        assert_eq!(empty_res["bytesWritten"], 0);
        assert_eq!(std::fs::read(&specimen).unwrap(), b"");

        // Valid Unicode content writes exact UTF-8 bytes
        let unicode = "你好世界\nDeepChat 🚀\n";
        let uni_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "write_file",
                &json!({ "path": "specimen.log", "content": unicode }),
            )
            .await
            .expect("valid unicode content should succeed");
        assert_eq!(uni_res["written"], true);
        assert_eq!(uni_res["bytesWritten"], unicode.len());
        assert_eq!(std::fs::read_to_string(&specimen).unwrap(), unicode);

        // Audit other side-effecting built-in tools
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "edit_text",
                &json!({ "path": "specimen.log", "oldText": "你好" })
            )
            .await
            .unwrap_err()
            .contains("newText")
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "edit_text",
                &json!({ "path": "specimen.log", "oldText": "你好", "newText": 123 })
            )
            .await
            .unwrap_err()
            .contains("newText")
        );
        assert!(
            svc.execute_builtin_tool("s1", Some(ws_str), "exec", &json!({}))
                .await
                .unwrap_err()
                .contains("command")
        );
        assert!(
            svc.execute_builtin_tool("s1", Some(ws_str), "exec", &json!({ "command": 123 }))
                .await
                .unwrap_err()
                .contains("command")
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "exec",
                &json!({ "command": "echo", "args": [123] })
            )
            .await
            .unwrap_err()
            .contains("args")
        );
        assert!(
            svc.execute_builtin_tool("s1", Some(ws_str), "process", &json!({}))
                .await
                .unwrap_err()
                .contains("action")
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "process",
                &json!({ "action": "kill" })
            )
            .await
            .unwrap_err()
            .contains("processId")
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "process",
                &json!({ "action": "kill", "processId": 999 })
            )
            .await
            .unwrap_err()
            .contains("string")
        );
    }

    #[tokio::test]
    async fn range_pages_reconstruct_unicode_and_preserve_exact_edit_context() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let svc = make_test_tools(tmp.path());
        let dir = ws.to_str();
        let path = "Äö.txt";
        std::fs::write(ws.join(path), "1\r\n🍎\r\npear\nend\r\n5").unwrap();
        let files = svc
            .execute_builtin_tool("s", dir, "find_files", &json!({"pattern":"äÖ"}))
            .await
            .unwrap();
        assert_eq!(files["files"].as_array().unwrap().len(), 1);
        let mut text = String::new();
        let mut offset = 0;
        loop {
            let page = svc
                .execute_builtin_tool(
                    "s",
                    dir,
                    "read_file",
                    &json!({
                        "path":path,"startLine":2,"endLine":4,"maxChars":3,
                        "preserveLineEndings":true,"charOffset":offset
                    }),
                )
                .await
                .unwrap();
            let part = page["content"].as_str().unwrap();
            assert!(part.chars().count() <= 3);
            if offset == 0 {
                assert_eq!(page["endLine"], 2);
            }
            text.push_str(part);
            let Some(next) = page["nextCharOffset"].as_u64() else {
                break;
            };
            assert!(next > offset);
            offset = next;
        }
        assert_eq!(text, "🍎\r\npear\nend");
        svc.execute_builtin_tool(
            "s",
            dir,
            "edit_text",
            &json!({
                "path":path,"oldText":text,"newText":"OK"
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(ws.join(path)).unwrap(),
            "1\r\nOK\r\n5"
        );
    }

    #[tokio::test]
    async fn t16_read_file_line_slicing_handles_end_only_start_only_both_neither_empty_and_crlf() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let svc = make_test_tools(tmp.path());
        let ws_str = ws.to_str().unwrap();

        let lf_file = ws.join("specimen.log");
        std::fs::write(&lf_file, "One\nTwo\nThree\nFour\n").unwrap();

        // endLine only: endLine = 1 must strictly exclude line 2
        let r_end1 = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "endLine": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(r_end1["content"], "One");
        assert!(!r_end1["content"].as_str().unwrap().contains("Two"));
        assert_eq!(r_end1["totalLines"], 4);
        assert_eq!(r_end1["startLine"], 1);
        assert_eq!(r_end1["endLine"], 1);
        assert_eq!(r_end1["sliced"], true);
        assert_eq!(r_end1["charTruncated"], false);
        assert_eq!(r_end1["truncated"], true);

        // endLine only: endLine = 2
        let r_end2 = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "endLine": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(r_end2["content"], "One\nTwo");
        assert_eq!(r_end2["sliced"], true);
        assert_eq!(r_end2["charTruncated"], false);
        assert_eq!(r_end2["truncated"], true);

        // startLine only
        let r_start3 = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "startLine": 3 }),
            )
            .await
            .unwrap();
        assert_eq!(r_start3["content"], "Three\nFour");
        assert_eq!(r_start3["startLine"], 3);
        assert_eq!(r_start3["endLine"], 4);
        assert_eq!(r_start3["sliced"], true);
        assert_eq!(r_start3["truncated"], true);

        // Both startLine and endLine
        let r_both = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "startLine": 2, "endLine": 3 }),
            )
            .await
            .unwrap();
        assert_eq!(r_both["content"], "Two\nThree");
        assert_eq!(r_both["sliced"], true);
        assert_eq!(r_both["charTruncated"], false);

        // Neither -> preserves exact raw file content
        let r_raw = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log" }),
            )
            .await
            .unwrap();
        assert_eq!(r_raw["content"], "One\nTwo\nThree\nFour\n");
        assert_eq!(r_raw["sliced"], false);
        assert_eq!(r_raw["charTruncated"], false);
        assert_eq!(r_raw["truncated"], false);

        // Inverted and zero/invalid ranges error clearly
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "startLine": 3, "endLine": 2 }),
            )
            .await
            .is_err()
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "startLine": 0 }),
            )
            .await
            .is_err()
        );
        assert!(
            svc.execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "specimen.log", "endLine": 0 }),
            )
            .await
            .is_err()
        );

        // Empty file
        std::fs::write(ws.join("empty.log"), "").unwrap();
        let r_empty_raw = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "empty.log" }),
            )
            .await
            .unwrap();
        assert_eq!(r_empty_raw["content"], "");
        assert_eq!(r_empty_raw["totalLines"], 0);
        assert_eq!(r_empty_raw["truncated"], false);

        let r_empty_end = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "empty.log", "endLine": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(r_empty_end["content"], "");
        assert_eq!(r_empty_end["totalLines"], 0);
        assert_eq!(r_empty_end["sliced"], false);

        // CRLF file: raw preserves CRLF, sliced strips CR cleanly
        std::fs::write(ws.join("crlf.log"), "One\r\nTwo\r\nThree\r\nFour\r\n").unwrap();
        let r_crlf_raw = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "crlf.log" }),
            )
            .await
            .unwrap();
        assert_eq!(r_crlf_raw["content"], "One\r\nTwo\r\nThree\r\nFour\r\n");

        let r_crlf_end2 = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "read_file",
                &json!({ "path": "crlf.log", "endLine": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(r_crlf_end2["content"], "One\nTwo");
        assert_eq!(r_crlf_end2["totalLines"], 4);
        assert_eq!(r_crlf_end2["sliced"], true);
        assert_eq!(r_crlf_end2["charTruncated"], false);
    }

    #[tokio::test]
    async fn t17_grep_search_single_file_and_unicode_paths_return_non_empty_resolvable_file() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        let unicode_dir = ws.join("中文 目录");
        std::fs::create_dir_all(&unicode_dir).unwrap();
        let svc = make_test_tools(tmp.path());
        let ws_str = ws.to_str().unwrap();

        let specimen = ws.join("specimen.log");
        std::fs::write(&specimen, "One\nTwo\nThree\nFour\n").unwrap();
        let unicode_file = unicode_dir.join("note 1.txt");
        std::fs::write(&unicode_file, "alpha\nTwo unicode\nomega\n").unwrap();

        // Single-file grep_search
        let single_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "specimen.log", "pattern": "Two" }),
            )
            .await
            .unwrap();
        let single_root = single_res["root"].as_str().unwrap();
        let single_matches = single_res["matches"].as_array().unwrap();
        assert_eq!(single_matches.len(), 1);
        let single_file = single_matches[0]["file"].as_str().unwrap();
        assert_eq!(single_file, "specimen.log");
        assert_eq!(single_matches[0]["line"], 2);
        assert_eq!(
            Path::new(single_root).join(single_file),
            std::fs::canonicalize(&specimen).unwrap()
        );

        // Single-file inside Unicode + spaces subdirectory
        let uni_single = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "中文 目录/note 1.txt", "pattern": "Two" }),
            )
            .await
            .unwrap();
        let uni_root = uni_single["root"].as_str().unwrap();
        let uni_matches = uni_single["matches"].as_array().unwrap();
        assert_eq!(uni_matches.len(), 1);
        let uni_rel = uni_matches[0]["file"].as_str().unwrap();
        assert_eq!(uni_rel, "note 1.txt");
        assert_eq!(uni_matches[0]["line"], 2);
        assert_eq!(
            Path::new(uni_root).join(uni_rel),
            std::fs::canonicalize(&unicode_file).unwrap()
        );

        // Directory grep_search across both files
        let dir_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": ".", "pattern": "Two" }),
            )
            .await
            .unwrap();
        let dir_root = dir_res["root"].as_str().unwrap();
        let dir_matches = dir_res["matches"].as_array().unwrap();
        assert_eq!(dir_matches.len(), 2);
        for m in dir_matches {
            let f = m["file"].as_str().unwrap();
            assert!(!f.is_empty(), "match file must never be empty");
            assert_eq!(m["line"], 2);
            let joined = Path::new(dir_root).join(f);
            assert!(
                joined.is_file(),
                "Path::new(root).join(file) must resolve to real file: {}",
                joined.display()
            );
        }
    }

    #[tokio::test]
    async fn t18_grep_search_include_matches_only_file_name_never_parent_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace.md");
        let sub_md = ws.join("folder.md");
        let sub_upper = ws.join("sub");
        std::fs::create_dir_all(&sub_md).unwrap();
        std::fs::create_dir_all(&sub_upper).unwrap();
        let svc = make_test_tools(tmp.path());
        let ws_str = ws.to_str().unwrap();

        std::fs::write(sub_md.join("note.log"), "abc[ok\n").unwrap();
        std::fs::write(ws.join("note.md"), "abc[ok\n").unwrap();
        std::fs::write(sub_upper.join("UPPER.MD"), "abc[ok\n").unwrap();

        let res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": ".", "pattern": "abc", "include": ".md" }),
            )
            .await
            .unwrap();
        let mut matched_files: Vec<String> = res["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["file"].as_str().unwrap().replace('\\', "/"))
            .collect();
        matched_files.sort();
        assert_eq!(
            matched_files,
            vec!["note.md".to_string(), "sub/UPPER.MD".to_string()],
            "folder.md/note.log inside workspace.md must never match include='.md'"
        );
    }

    #[tokio::test]
    async fn t19_grep_search_literal_fallback_preserves_case_sensitivity() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let svc = make_test_tools(tmp.path());
        let ws_str = ws.to_str().unwrap();

        std::fs::write(
            ws.join("sample.txt"),
            "abc[ok\nABC[OK\nfoo123bar\nFOO123BAR\n",
        )
        .unwrap();

        // Unclosed-bracket literal fallback `ABC[`
        let lit_default = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "sample.txt", "pattern": "ABC[" }),
            )
            .await
            .unwrap();
        assert_eq!(lit_default["matches"].as_array().unwrap().len(), 2);

        let lit_ci = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "sample.txt", "pattern": "ABC[", "caseSensitive": false }),
            )
            .await
            .unwrap();
        assert_eq!(lit_ci["matches"].as_array().unwrap().len(), 2);

        let lit_cs = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "sample.txt", "pattern": "ABC[", "caseSensitive": true }),
            )
            .await
            .unwrap();
        let lit_cs_hits = lit_cs["matches"].as_array().unwrap();
        assert_eq!(lit_cs_hits.len(), 1);
        assert_eq!(lit_cs_hits[0]["line"], 2);
        assert_eq!(lit_cs_hits[0]["text"], "ABC[OK");

        // Valid regex `foo.*bar`
        let re_default = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "sample.txt", "pattern": "foo.*bar" }),
            )
            .await
            .unwrap();
        assert_eq!(re_default["matches"].as_array().unwrap().len(), 2);

        let re_cs = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "grep_search",
                &json!({ "path": "sample.txt", "pattern": "foo.*bar", "caseSensitive": true }),
            )
            .await
            .unwrap();
        let re_cs_hits = re_cs["matches"].as_array().unwrap();
        assert_eq!(re_cs_hits.len(), 1);
        assert_eq!(re_cs_hits[0]["line"], 3);
        assert_eq!(re_cs_hits[0]["text"], "foo123bar");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn t20_exec_timeout_returns_structured_failure_and_reaps_child() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let svc = make_test_tools(tmp.path());
        let ws_str = ws.to_str().unwrap();

        #[cfg(unix)]
        {
            let result = svc.execute_builtin_tool("s1", Some(ws_str), "exec", &json!({
                "command":"/bin/sh", "args":["-c","head -c 2097152 /dev/zero && head -c 2097152 /dev/zero >&2 && echo done > marker"]
            })).await.unwrap();
            assert_eq!(result["exitCode"], 0);
            assert_eq!(result["truncated"], true);
            assert!(ws.join("marker").is_file());
            let start = std::time::Instant::now();
            let inherited = svc
                .execute_builtin_tool(
                    "s1",
                    Some(ws_str),
                    "exec",
                    &json!({
                        "command":"/bin/sh", "args":["-c","sleep 4 & echo done"], "timeoutMs":250
                    }),
                )
                .await
                .unwrap();
            assert_eq!(inherited["timedOut"], true);
            assert!(start.elapsed() < Duration::from_secs(3));
        }
        // Normal success: `true`
        let ok_res = svc
            .execute_builtin_tool("s1", Some(ws_str), "exec", &json!({ "command": "true" }))
            .await
            .unwrap();
        assert_eq!(ok_res["ok"], true);
        assert_eq!(ok_res["isError"], false);
        assert_eq!(ok_res["timedOut"], false);
        assert_eq!(ok_res["exitCode"], 0);

        // Normal non-zero exit: `false`
        let nonzero_res = svc
            .execute_builtin_tool("s1", Some(ws_str), "exec", &json!({ "command": "false" }))
            .await
            .unwrap();
        assert_eq!(nonzero_res["ok"], true);
        assert_eq!(nonzero_res["isError"], false);
        assert_eq!(nonzero_res["timedOut"], false);
        assert_eq!(nonzero_res["exitCode"], 1);

        // Timeout: `sleep 2` with timeoutMs: 250
        let timeout_res = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "exec",
                &json!({
                    "command": "/bin/sh",
                    "args": ["-c", "printf 'partial-out'; sleep 2"],
                    "timeoutMs": 250
                }),
            )
            .await
            .unwrap();
        assert_eq!(timeout_res["ok"], false);
        assert_eq!(timeout_res["isError"], true);
        assert_eq!(timeout_res["timedOut"], true);
        assert_eq!(timeout_res["reason"], "exec_timeout");
        assert_eq!(timeout_res["exitCode"], -1);
        assert!(
            timeout_res["error"]
                .as_str()
                .unwrap_or("")
                .contains("250 ms")
        );
        assert!(
            timeout_res["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("partial-out")
        );

        // Active process list must be empty (child killed & reaped)
        let proc_list = svc
            .execute_builtin_tool(
                "s1",
                Some(ws_str),
                "process",
                &json!({ "action": "list" }),
            )
            .await
            .unwrap();
        assert!(
            proc_list["processes"].as_array().unwrap().is_empty(),
            "timed-out child must be removed from active process list"
        );
    }

    #[test]
    fn b09_and_b10_browser_tool_schemas_publish_scroll_coordinates_and_target_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_tools(tmp.path());
        let defs = svc.list_builtin_tool_definitions();

        let find_def = |tool_name: &str| -> &Value {
            defs.iter()
                .find(|d| d.pointer("/function/name").and_then(Value::as_str) == Some(tool_name))
                .unwrap_or_else(|| panic!("missing tool definition `{tool_name}`"))
        };

        // B10: yo_browser_scroll publishes optional numeric x and y viewport coordinates
        let scroll = find_def("yo_browser_scroll");
        assert_eq!(
            scroll.pointer("/function/parameters/properties/x/type"),
            Some(&json!("number"))
        );
        assert_eq!(
            scroll.pointer("/function/parameters/properties/y/type"),
            Some(&json!("number"))
        );
        let scroll_required = scroll
            .pointer("/function/parameters/required")
            .and_then(Value::as_array)
            .unwrap();
        assert!(!scroll_required.contains(&json!("x")));
        assert!(!scroll_required.contains(&json!("y")));
        let scroll_desc = scroll
            .pointer("/function/description")
            .and_then(Value::as_str)
            .unwrap();
        assert!(
            scroll_desc.contains("viewport center") && scroll_desc.contains("CSS"),
            "scroll description should explain CSS viewport coordinates & center default: {scroll_desc}"
        );

        // Programmatic summary also exposes x and y on yo_browser_scroll
        let summaries = svc.list_programmatic_tool_summaries();
        let (scroll_summary, scroll_schema) = summaries
            .iter()
            .find(|(s, _)| s.get("name").and_then(Value::as_str) == Some("yo_browser_scroll"))
            .unwrap();
        let sig = scroll_summary["inputSignature"].as_str().unwrap();
        assert!(sig.contains("x?: number") && sig.contains("y?: number"));
        assert!(scroll_schema.pointer("/properties/x").is_some());
        assert!(scroll_schema.pointer("/properties/y").is_some());

        // B09: yo_browser_click publishes waitForPopupMs + expectedTargetId/expectedTargetGeneration
        let click = find_def("yo_browser_click");
        assert_eq!(
            click.pointer("/function/parameters/properties/waitForPopupMs/type"),
            Some(&json!("integer"))
        );
        assert_eq!(
            click.pointer("/function/parameters/properties/expectedTargetId/type"),
            Some(&json!("string"))
        );
        assert_eq!(
            click.pointer("/function/parameters/properties/expectedTargetGeneration/type"),
            Some(&json!("integer"))
        );

        // B09: yo_browser_evaluate & yo_browser_get_content publish expectedTargetId/expectedTargetGeneration
        for name in [
            "yo_browser_evaluate",
            "yo_browser_get_content",
            "yo_browser_type",
            "yo_browser_scroll",
            "yo_browser_screenshot",
        ] {
            let def = find_def(name);
            assert_eq!(
                def.pointer("/function/parameters/properties/expectedTargetId/type"),
                Some(&json!("string")),
                "{name} missing expectedTargetId"
            );
            assert_eq!(
                def.pointer("/function/parameters/properties/expectedTargetGeneration/type"),
                Some(&json!("integer")),
                "{name} missing expectedTargetGeneration"
            );
        }
    }
}
