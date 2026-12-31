use super::*;

pub struct ProcessSpec {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

#[derive(Debug)]
pub struct ProcessSpecError {
    pub code: &'static str,
    pub reason: String,
}

fn default_true() -> bool {
    true
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SandboxBackendRequest {
    #[serde(default = "default_true")]
    pub network: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SandboxBackend {
    Available,
    WriteOnly { reason: &'static str },
    Unavailable { reason: &'static str },
    Failed { reason: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    BackendUnavailable,
    BackendFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchBoundary {
    Open,
    Workspace,
    WriteOnlyWorkspace,
    StrictWorkspace,
    Refused {
        kind: RefusalKind,
        reason: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffectiveShellBoundary {
    Unconfined,
    Open,
    Workspace { network: bool },
    WriteOnlyWorkspace,
    StrictWorkspace { network: bool },
    Refused,
}

pub fn launch_boundary(
    backend: SandboxBackend,
    strict_boundary: bool,
    settings: &crate::host_platform::execution_settings::Switches,
) -> LaunchBoundary {
    if !settings.sandbox {
        return LaunchBoundary::Open;
    }
    match backend {
        SandboxBackend::Available if strict_boundary => LaunchBoundary::StrictWorkspace,
        SandboxBackend::Available => LaunchBoundary::Workspace,
        SandboxBackend::WriteOnly { .. } if !settings.network => LaunchBoundary::Refused {
            kind: RefusalKind::BackendUnavailable,
            reason: WRITE_ONLY_NETWORK_OFF_UNSUPPORTED,
        },
        SandboxBackend::WriteOnly { .. } if strict_boundary => LaunchBoundary::Refused {
            kind: RefusalKind::BackendUnavailable,
            reason: WRITE_ONLY_STRICT_UNSUPPORTED,
        },
        SandboxBackend::WriteOnly { .. } => LaunchBoundary::WriteOnlyWorkspace,
        SandboxBackend::Failed { reason } => LaunchBoundary::Refused {
            kind: RefusalKind::BackendFailed,
            reason,
        },
        SandboxBackend::Unavailable { reason } if settings.strict || strict_boundary => {
            LaunchBoundary::Refused {
                kind: RefusalKind::BackendUnavailable,
                reason,
            }
        }
        SandboxBackend::Unavailable { .. } => LaunchBoundary::Open,
    }
}

#[allow(dead_code, reason = "held for its Drop cleanup lifecycle")]
pub(crate) enum SandboxTemporary {
    PerCommand(TemporaryDirectory),
    Session(Arc<temp_scope::SessionTempDir>),
}

pub(crate) struct PreparedProcess {
    pub(crate) spec: ProcessSpec,
    pub(crate) temporary: Option<SandboxTemporary>,
    #[cfg(windows)]
    pub(crate) sandbox: Option<windows_sandbox::WindowsSandboxLaunch>,
}

impl PreparedProcess {
    pub(crate) fn direct(spec: ProcessSpec) -> Self {
        Self {
            spec,
            temporary: None,
            #[cfg(windows)]
            sandbox: None,
        }
    }

    #[cfg(unix)]
    pub(crate) fn with_temporary(spec: ProcessSpec, temporary: Option<SandboxTemporary>) -> Self {
        Self { spec, temporary }
    }
}

pub(crate) struct TemporaryDirectory {
    pub(crate) path: PathBuf,
    pub(crate) stubs: Option<PathBuf>,
}
impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.path);
        let stubs = self.stubs.take();
        let remove = move || {
            if let Some(stubs) = stubs {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ =
                        std::fs::set_permissions(&stubs, std::fs::Permissions::from_mode(0o700));
                    for entry in ["d", "f"] {
                        let _ = std::fs::set_permissions(
                            stubs.join(entry),
                            std::fs::Permissions::from_mode(0o700),
                        );
                    }
                }
                let _ = std::fs::remove_dir_all(stubs);
            }
            if !path.as_os_str().is_empty() {
                let _ = std::fs::remove_dir_all(path);
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(remove)),
            Err(_) => remove(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitStatus {
    Running,
    Exited,
    Signaled,
    TimedOut,
    Cancelled,
    Failed,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitReply {
    pub status: WaitStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    pub output_bytes: u64,
    pub output_truncated: bool,
    pub preview: String,
    pub preview_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TaskFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum TaskFailure {
    OutputWriteFailed { message: String },
    TerminateFailed { message: String },
    JobUnavailable { message: String },
    ShellExited,
    ShellReset,
    CommandFailed,
    UnknownExit,
    OwnerUnloaded,
}

impl std::fmt::Display for TaskFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutputWriteFailed { message }
            | Self::TerminateFailed { message }
            | Self::JobUnavailable { message } => f.write_str(message),
            Self::ShellExited => f.write_str("shell exited"),
            Self::ShellReset => f.write_str("shell reset"),
            Self::CommandFailed => f.write_str("command failed"),
            Self::UnknownExit => f.write_str("command ended with an unknown exit"),
            Self::OwnerUnloaded => f.write_str("execution owner unloaded"),
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPageReply {
    pub text: String,
    pub bytes: u64,
    pub total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<u64>,
    pub truncated: bool,
    pub retained_from: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SandboxGrant {
    pub path: String,
    pub kind: dim_agent_types::grant::GrantKind,
    pub mode: dim_agent_types::grant::GrantMode,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellRequest {
    pub task_id: String,
    pub cwd: String,
    pub workspace: String,
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<SandboxGrant>,
    pub output_dir: String,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "SpawnConfine::is_settings")]
    pub confine: SpawnConfine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_scope: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellWrite {
    pub task_id: String,
    pub data: String,
    #[serde(default)]
    pub command: Option<ShellCommandStart>,
    #[serde(default)]
    pub job: Option<ShellJobStart>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellJobStart {
    pub task_id: String,
    pub end_marker: String,
    pub output_path: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellCommandStart {
    pub task_id: String,
    pub start_marker: String,
    pub end_marker: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellResize {
    pub task_id: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputLimits {
    pub stdout: usize,
    pub stderr: usize,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfinedRequest {
    pub program: String,
    pub args: Vec<String>,
    pub read: Vec<String>,
    pub write: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub timeout_ms: u64,
    pub output_limit: OutputLimits,
    pub services: confined::SystemServices,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfinedReply {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub confined: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChildPathRequest {
    pub directories: Vec<String>,
    pub base: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveOutputDirectoryRequest {
    pub path: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpawnWithStdinRequest {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub remove_env_prefixes: Vec<String>,
    pub stdin: Option<String>,
    pub timeout_ms: u64,
    pub limits: OutputLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnWithStdinStatus {
    Exited,
    Signaled,
    Cancelled,
    TimedOut,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnWithStdinReply {
    pub status: SpawnWithStdinStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnConfine {
    #[default]
    Settings,
    Unsandboxed,
    None,
}

impl SpawnConfine {
    fn is_settings(&self) -> bool {
        matches!(self, Self::Settings)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnStdin {
    #[default]
    Null,
    Pipe,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StdoutSink {
    #[default]
    Capture,
    Pipe,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StderrSink {
    #[default]
    Merge,
    Tail {
        bytes: usize,
    },
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpawnRequest {
    pub task_id: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    pub workspace: String,
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<SandboxGrant>,
    pub output_dir: String,
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub confine: SpawnConfine,
    #[serde(default)]
    pub stdin: SpawnStdin,
    #[serde(default)]
    pub stdout: StdoutSink,
    #[serde(default)]
    pub stderr: StderrSink,
    #[serde(default)]
    pub env: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub remove_env_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_scope: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TempScopeRequest {
    pub temp_scope: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadOutputRequest {
    pub task_id: String,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub limit: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOutputReply {
    pub data: String,
    pub eof: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StderrTailRequest {
    pub task_id: String,
    #[serde(default)]
    pub limit: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StderrTailReply {
    pub data: String,
    pub truncated: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnReply {
    pub task_id: String,
    #[serde(default)]
    pub output_path: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskRequest {
    pub task_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitRequest {
    pub task_id: String,
    pub timeout_ms: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputRequest {
    pub task_id: String,
    pub cursor: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputFileRequest {
    pub path: String,
    pub cursor: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPathReply {
    pub output_path: String,
}

#[derive(Debug, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPlatformError {
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("invalid path {path}: {reason}")]
    InvalidPath { path: String, reason: String },
    #[error("the confined helper exceeded its timeout")]
    TimedOut,
    #[error("the confined helper reached its {stream} limit")]
    OutputLimit { stream: ConfinedStream },
    #[error("unknown execution task")]
    TaskUnknown,
    #[error("execution task already exists")]
    TaskExists,
    #[error("execution task is still running")]
    TaskRunning,
    #[error("execution task has ended")]
    TaskEnded,
    #[error("output unavailable: {0}")]
    OutputUnavailable(String),
    #[error("cancelled")]
    Cancelled,
    #[error("execution host closed")]
    Closed,
    #[error("{0}")]
    Io(String),
    #[error("isolation configuration is invalid: {0}")]
    IsolationConfigInvalid(String),
    #[error("isolation is unavailable: {0}")]
    IsolationUnavailable(String),
    #[error("exec shell configuration is invalid: {0}")]
    ExecShellConfigInvalid(String),
    #[error("exec shell is unavailable: {0}")]
    ExecShellUnavailable(String),
    #[error("exec shell does not support this working directory: {0}")]
    ExecShellCwdUnsupported(String),
    #[error("working directory not found: {0}")]
    CwdNotFound(String),
    #[error("exec shell path mapping failed: {0}")]
    ExecShellPathMappingFailed(String),
    #[error("{0}")]
    Failed(String),
}

impl From<output::OutputPageError> for HostPlatformError {
    fn from(error: output::OutputPageError) -> Self {
        Self::OutputUnavailable(error.to_string())
    }
}

impl From<command::CaptureError> for HostPlatformError {
    fn from(error: command::CaptureError) -> Self {
        match error {
            command::CaptureError::Unknown => Self::TaskUnknown,
            command::CaptureError::Unavailable(reason) => Self::OutputUnavailable(reason),
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub os: Os,
    pub arch: String,
    pub home: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub exec_root: String,
    pub platform_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protected_product_homes: Vec<String>,
    pub backend: SandboxBackend,
    pub exec_shell: ShellStatus,
}
