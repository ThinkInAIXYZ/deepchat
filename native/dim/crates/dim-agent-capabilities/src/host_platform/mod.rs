pub mod execution_settings;
pub(crate) mod os_string;
pub mod timestamp;
pub mod toolchain;
use crate::file_storage::{FileStorage, ReadRequest, RootRef};
use crate::host::cancelled_on;
use crate::host_platform::execution_settings::{ExecutionSettings, Switches};
use crate::host_platform::toolchain::{InstalledToolchain, Toolchains};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_runtime::Names;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, Key, TypeKey};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io,
    path::{Component, Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout},
    sync::{Mutex, watch},
};
use tokio_util::sync::CancellationToken;

pub(crate) mod command;
mod confined;
mod exec_shell_settings;
#[cfg(unix)]
mod isolation;
pub(crate) mod output;
pub(crate) mod path;
mod sandbox_policy;
mod task;
mod temp_scope;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(windows)]
mod windows_sandbox;

pub use output::{Decoder, OutputPage, OutputPageError, truncate_preview};
pub use path::{FileToolBoundary, canonical_prefix, strip_windows_verbatim};
pub(crate) use task::{OutputRecord, TaskKind, TaskRecord, TaskStatus, Terminal};

#[cfg(feature = "testing")]
pub use confined::confined_for_test;
pub use confined::{
    ConfinedError, ConfinedOutput, ConfinedSpec, ConfinedStream, Confinement, SystemServices,
};
pub use exec_shell_settings::{
    ExecShellSettings, ExecShellSettingsError, ExecShellSettingsService, ShellChoice,
    UpdateExecShellSettings,
};

pub const EXEC_SHELL_CONFIG_INVALID: &str = "EXEC_SHELL_CONFIG_INVALID";
pub const EXEC_SHELL_UNAVAILABLE: &str = "EXEC_SHELL_UNAVAILABLE";

const SHELL_COMMAND_STOP_WAIT_MS: u64 = 2_000;

pub(crate) const WRITE_ONLY_NETWORK_OFF_UNSUPPORTED: &str = "Kernel network-off isolation is unsupported on the legacy Windows write-only sandbox; keep network enabled or use Windows 11 container isolation";
pub(crate) const WRITE_ONLY_STRICT_UNSUPPORTED: &str =
    "Strict read/write workspace isolation is unsupported on the legacy Windows write-only sandbox";

#[cfg(windows)]
pub fn maybe_run_windows_sandbox_helper() {
    windows_sandbox::maybe_run_helper();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Os {
    #[serde(rename = "darwin")]
    Macos,
    #[serde(rename = "linux")]
    Linux,
    #[serde(rename = "win32")]
    Windows,
}
impl Os {
    pub const CURRENT: Os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Macos
    } else {
        Os::Linux
    };
    pub fn node_platform(self) -> &'static str {
        match self {
            Os::Macos => "darwin",
            Os::Linux => "linux",
            Os::Windows => "win32",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShellEdition {
    Bash,
    Zsh,
    Sh,
    Dash,
    Ksh,
    GitBash,
    Pwsh,
    WindowsPowershell,
    Cmd,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Posix,
    Powershell,
    Cmd,
}
impl ShellEdition {
    pub fn kind(self) -> ShellKind {
        match self {
            Self::Pwsh | Self::WindowsPowershell => ShellKind::Powershell,
            Self::Cmd => ShellKind::Cmd,
            _ => ShellKind::Posix,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Sh => "sh",
            Self::Dash => "dash",
            Self::Ksh => "ksh",
            Self::GitBash => "git-bash",
            Self::Pwsh => "pwsh",
            Self::WindowsPowershell => "windows-powershell",
            Self::Cmd => "cmd",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellSource {
    Explicit,
    Login,
    Fallback,
    Automatic,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputEncoding {
    Utf8,
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecShellRuntime {
    #[serde(rename = "executable")]
    pub executable_path: String,
    pub edition: ShellEdition,
    pub source: ShellSource,
    pub output_encoding: OutputEncoding,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum ShellStatus {
    Available(ExecShellRuntime),
    Unavailable { code: &'static str, reason: String },
}

pub const PLATFORM_ROOTS: &[&str] = sandbox_policy::PLATFORM_ROOTS;

fn platform_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for path in PLATFORM_ROOTS {
        let path = PathBuf::from(path);
        if !roots.contains(&path) {
            roots.push(path.clone());
        }
        if let Ok(canonical) = std::fs::canonicalize(&path)
            && !roots.contains(&canonical)
        {
            roots.push(canonical);
        }
    }
    roots
}

const ENVIRONMENT: &[&str] = sandbox_policy::ENVIRONMENT;

fn is_proxy_url_var(name: &OsStr) -> bool {
    ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
        .iter()
        .any(|key| name.to_string_lossy().eq_ignore_ascii_case(key))
}

fn strip_proxy_scheme(text: &str) -> &str {
    let Some((prefix, rest)) = text.split_once(':') else {
        return text;
    };
    let mut chars = prefix.chars();
    let valid_scheme = chars.next().is_some_and(|ch| ch.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'));
    if valid_scheme { rest } else { text }
}

fn proxy_has_userinfo(value: &OsStr) -> bool {
    let Some(text) = value.to_str() else {
        return true;
    };
    let trimmed = text.trim();
    if trimmed
        .chars()
        .any(|ch| ch.is_ascii_control() && !matches!(ch, '\t' | '\n' | '\r'))
    {
        return true;
    }
    let cleaned: String = trimmed
        .chars()
        .filter(|ch| !matches!(ch, '\t' | '\n' | '\r'))
        .collect();
    let after_scheme = strip_proxy_scheme(cleaned.trim()).trim_start_matches([' ', '/', '\\']);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
}

pub(super) fn is_default_allowed_env(name: &OsStr, value: &OsStr) -> bool {
    if !ENVIRONMENT.iter().any(|allowed| env_name_eq(name, allowed)) {
        return false;
    }
    !(is_proxy_url_var(name) && proxy_has_userinfo(value))
}

pub(super) fn is_agent_allowed_env(name: &OsStr, value: &OsStr, user_allowed: &[String]) -> bool {
    is_default_allowed_env(name, value)
        || user_allowed
            .iter()
            .any(|allowed| env_name_eq(name, allowed))
}

pub struct HostFacts {
    pub home: PathBuf,
    pub os: Os,
    pub arch: String,
    pub timezone: Option<String>,
    pub env: Vec<(OsString, OsString)>,
    pub platform_roots: Vec<PathBuf>,
    pub shell: ShellStatus,
    pub execution: Option<Arc<ExecutionSettings>>,
    pub toolchain: Option<Toolchains>,
}

pub(crate) fn process_home() -> PathBuf {
    let env: Vec<_> = std::env::vars_os().collect();
    native::home(&env).unwrap_or_else(|_| std::env::temp_dir())
}

impl HostFacts {
    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home = home.into();
        self
    }
    pub fn from_process(shell: ShellStatus) -> io::Result<Self> {
        let env: Vec<_> = std::env::vars_os().collect();
        Ok(Self {
            home: native::home(&env)?,
            os: Os::CURRENT,
            arch: match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86_64" => "x64",
                "x86" => "ia32",
                other => other,
            }
            .into(),
            timezone: iana_time_zone::get_timezone().ok(),
            env,
            platform_roots: platform_roots(),
            shell,
            execution: None,
            toolchain: None,
        })
    }
}

#[derive(Clone)]
pub struct HostPlatform {
    home: PathBuf,
    process_home: Option<PathBuf>,
    os: Os,
    arch: String,
    timezone: Option<String>,
    env: Vec<(OsString, OsString)>,
    platform_roots: Vec<PathBuf>,
    commands: Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<TaskRecord>>>>,
    command_shutdown: CancellationToken,
    command_workers: tokio_util::task::TaskTracker,
    stopping: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    shell: Arc<Mutex<ResolvedShell>>,
    shell_file: Option<(Arc<FileStorage>, usize, PathBuf)>,
    execution: Option<Arc<ExecutionSettings>>,
    toolchain: Option<Arc<Toolchains>>,
    product_home: Option<PathBuf>,
    protected_files: Vec<PathBuf>,
    strict_boundary: bool,
    #[cfg(any(test, feature = "testing"))]
    backend_override: Option<SandboxBackend>,
    #[cfg(any(test, feature = "testing"))]
    revoked_write_roots: Arc<std::sync::Mutex<Vec<PathBuf>>>,
    #[cfg(windows)]
    windows_backend: Arc<std::sync::OnceLock<windows_sandbox::WindowsBackend>>,
    #[cfg(windows)]
    windows_sandbox_helper: Option<PathBuf>,
    #[cfg(all(unix, not(target_os = "macos")))]
    bwrap_probe: Arc<std::sync::Mutex<isolation::BwrapProbeCache>>,
    #[cfg(all(unix, not(target_os = "macos")))]
    bwrap_watcher_running: Arc<std::sync::Mutex<bool>>,
    backend_changes: watch::Sender<u64>,
    session_temps: Arc<temp_scope::SandboxTempPool>,
}

struct ResolvedShell {
    config: Result<Option<Vec<u8>>, String>,
    status: ShellStatus,
}

impl std::fmt::Debug for HostPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostPlatform")
            .field("home", &self.home)
            .field("os", &self.os)
            .field("arch", &self.arch)
            .field("timezone", &self.timezone)
            .field("env", &self.env)
            .field(
                "shell",
                &self.shell.try_lock().ok().map(|shell| shell.status.clone()),
            )
            .finish_non_exhaustive()
    }
}

mod configured;
mod env;
mod plugins;
mod process;
mod pty;
pub(crate) mod shell;
mod shell_detect;
#[cfg(test)]
mod tests;
mod types;
pub(crate) use configured::*;
pub(crate) use env::env_var;
use env::*;
pub use plugins::{HostPlatformConfig, HostPlatformPlugin, SessionTempScopePlugin};
pub(crate) use process::ProcessStdin;
pub use process::{ProcessStderr, ProcessStdout, ProcessTree};
pub(crate) use pty::job_tree;
use pty::*;
pub use pty::{PtyProcessTree, PtySize, kill_job};
pub use shell_detect::resolve_shell;
use shell_detect::*;
pub use types::*;

fn utf8_path(path: &Path, label: &str) -> Result<String, HostPlatformError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| HostPlatformError::Invalid(format!("{label} must be valid UTF-8")))
}

#[rutis::service]
impl HostPlatform {
    pub fn current(shell: ShellStatus) -> io::Result<Self> {
        Self::from_facts(HostFacts::from_process(shell)?)
    }
    pub fn from_facts(facts: HostFacts) -> io::Result<Self> {
        let process_home = native::home(&facts.env).ok();
        Ok(Self {
            home: facts.home,
            process_home,
            os: facts.os,
            arch: facts.arch,
            timezone: facts.timezone,
            env: facts.env,
            platform_roots: facts.platform_roots,
            shell: Arc::new(Mutex::new(ResolvedShell {
                config: Ok(None),
                status: facts.shell,
            })),
            shell_file: None,
            commands: Arc::default(),
            command_shutdown: CancellationToken::new(),
            command_workers: tokio_util::task::TaskTracker::new(),
            stopping: Arc::default(),
            execution: facts.execution.clone(),
            toolchain: facts.toolchain.map(Arc::new),
            product_home: None,
            protected_files: Vec::new(),
            strict_boundary: false,
            #[cfg(any(test, feature = "testing"))]
            backend_override: None,
            #[cfg(any(test, feature = "testing"))]
            revoked_write_roots: Arc::default(),
            #[cfg(windows)]
            windows_backend: Arc::new(std::sync::OnceLock::new()),
            #[cfg(windows)]
            windows_sandbox_helper: None,
            #[cfg(all(unix, not(target_os = "macos")))]
            bwrap_probe: Arc::default(),
            #[cfg(all(unix, not(target_os = "macos")))]
            bwrap_watcher_running: Arc::new(std::sync::Mutex::new(false)),
            backend_changes: watch::channel(0).0,
            session_temps: Arc::default(),
        })
    }
    #[cfg(windows)]
    fn windows_backend(&self) -> windows_sandbox::WindowsBackend {
        *self
            .windows_backend
            .get_or_init(windows_sandbox::probe_backend)
    }
    pub fn has_strict_boundary(&self) -> bool {
        self.strict_boundary
    }
    pub(crate) fn os(&self) -> Os {
        self.os
    }
    pub(crate) fn process_home(&self) -> Option<&Path> {
        self.process_home.as_deref()
    }
    fn command(spec: &ProcessSpec, stdin: Stdio) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&spec.executable);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(spec.env.iter().map(|(key, value)| (key, value)))
            .stdin(stdin);
        command
    }
    fn spawn_tree(&self, spec: ProcessSpec) -> io::Result<ProcessTree> {
        ProcessTree::spawn(Self::command(&spec, Stdio::null()))
    }
    pub(crate) fn spawn_tree_with_stdin(&self, spec: ProcessSpec) -> io::Result<ProcessTree> {
        ProcessTree::spawn(Self::command(&spec, Stdio::piped()))
    }
    pub(crate) fn spawn_prepared_tree(
        &self,
        prepared: PreparedProcess,
        stdin: SpawnStdin,
    ) -> io::Result<ProcessTree> {
        let mut tree = {
            #[cfg(windows)]
            if let Some(launch) = prepared.sandbox {
                windows_sandbox::spawn_tree(prepared.spec, launch, stdin)?
            } else {
                match stdin {
                    SpawnStdin::Null => self.spawn_tree(prepared.spec)?,
                    SpawnStdin::Pipe => self.spawn_tree_with_stdin(prepared.spec)?,
                }
            }
            #[cfg(not(windows))]
            match stdin {
                SpawnStdin::Null => self.spawn_tree(prepared.spec)?,
                SpawnStdin::Pipe => self.spawn_tree_with_stdin(prepared.spec)?,
            }
        };
        tree.hold(prepared.temporary);
        Ok(tree)
    }
    pub async fn spawn_confined(
        &self,
        request: ConfinedRequest,
        cancelled: crate::host::CancelledFn,
    ) -> Result<ConfinedReply, HostPlatformError> {
        let cancel = CancellationToken::new();
        let waiter = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let _ = cancelled().await;
                cancel.cancel();
            })
        };
        let spec = confined::ConfinedSpec {
            executable: request.program.into(),
            args: request.args.into_iter().map(Into::into).collect(),
            env: request
                .env
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        };
        let confinement = confined::Confinement {
            read: request.read.into_iter().map(PathBuf::from).collect(),
            write: request.write.into_iter().map(PathBuf::from).collect(),
            timeout: Duration::from_millis(request.timeout_ms),
            stdout_limit: request.output_limit.stdout,
            stderr_limit: request.output_limit.stderr,
            services: request.services,
        };
        let result = self.spawn_confined_process(spec, confinement, cancel).await;
        waiter.abort();
        let output = result.map_err(|error| match error {
            confined::ConfinedError::InvalidPath { path, reason } => {
                match path.into_os_string().into_string() {
                    Ok(path) => HostPlatformError::InvalidPath { path, reason },
                    Err(raw) => HostPlatformError::InvalidPath {
                        path: String::new(),
                        reason: format!("non-UTF-8 path {raw:?}: {reason}"),
                    },
                }
            }
            confined::ConfinedError::TimedOut => HostPlatformError::TimedOut,
            confined::ConfinedError::OutputLimit { stream } => {
                HostPlatformError::OutputLimit { stream }
            }
            confined::ConfinedError::Cancelled => HostPlatformError::Cancelled,
            confined::ConfinedError::Spawn(error) | confined::ConfinedError::Cleanup(error) => {
                HostPlatformError::Io(error.to_string())
            }
        })?;
        Ok(ConfinedReply {
            status: output.status.code(),
            stdout: STANDARD.encode(output.stdout),
            stderr: STANDARD.encode(output.stderr),
            confined: output.confined,
        })
    }

    pub fn child_path(&self, request: ChildPathRequest) -> Option<String> {
        self.child_path_process(&request.directories, OsStr::new(&request.base))
            .and_then(|path| path.to_str().map(str::to_owned))
    }

    pub async fn remove_output_directory(
        &self,
        request: RemoveOutputDirectoryRequest,
    ) -> Result<(), HostPlatformError> {
        let platform = self.clone();
        let path = PathBuf::from(request.path);
        tokio::task::spawn_blocking(move || platform.remove_exec_directory(&path))
            .await
            .map_err(|error| HostPlatformError::Io(error.to_string()))?
            .map_err(|error| {
                if error.kind() == io::ErrorKind::InvalidInput {
                    HostPlatformError::Invalid(error.to_string())
                } else {
                    HostPlatformError::Io(error.to_string())
                }
            })
    }

    pub async fn spawn_with_stdin(
        &self,
        request: SpawnWithStdinRequest,
        cancelled: crate::host::CancelledFn,
    ) -> Result<SpawnWithStdinReply, HostPlatformError> {
        let started = Instant::now();
        let stdin = STANDARD
            .decode(request.stdin.unwrap_or_default())
            .map_err(|error| HostPlatformError::Invalid(error.to_string()))?;
        let cancel = CancellationToken::new();
        let waiter = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let _ = cancelled().await;
                cancel.cancel();
            })
        };
        let program = match (request.program, request.command.is_empty()) {
            (Some(program), true) if !program.is_empty() => ConfiguredProgram::Program {
                program,
                args: request.args,
            },
            (None, false) => ConfiguredProgram::Shell(request.command),
            _ => {
                return Err(HostPlatformError::Invalid(
                    "name either a shell command or a program with arguments".into(),
                ));
            }
        };
        let command = ConfiguredCommand {
            program,
            cwd: PathBuf::from(request.cwd),
            env: request
                .env
                .into_iter()
                .map(|(key, value)| (key.into(), value.map(Into::into)))
                .collect(),
            remove_env_prefixes: request.remove_env_prefixes,
            stdin,
            timeout: Duration::from_millis(request.timeout_ms),
            stdout_limit: request.limits.stdout,
            stderr_limit: request.limits.stderr,
        };
        let end = self.configured(command, &cancel, None).await;
        waiter.abort();
        let end = end.map_err(|error| match error {
            ConfiguredError::Prepare(error) => Self::process_error(error),
            ConfiguredError::Unloaded => HostPlatformError::Closed,
            ConfiguredError::Spawn(error) => HostPlatformError::Io(error.to_string()),
            ConfiguredError::Wait(error, stderr) => {
                let reason = format!("wait failed: {error}");
                HostPlatformError::Io(if stderr.is_empty() {
                    reason
                } else {
                    format!("{reason}: {}", String::from_utf8_lossy(&stderr))
                })
            }
        })?;
        let duration_ms = started.elapsed().as_millis() as u64;
        let (status, exit_code, signal, stdout, stderr, stdout_truncated, stderr_truncated) =
            match end {
                ConfiguredEnd::Exited {
                    status,
                    stdout,
                    stderr,
                    stdout_truncated,
                    stderr_truncated,
                } => {
                    let signal = signal_name(status);
                    let exit_code = status.code();
                    let status = if signal.is_some() {
                        SpawnWithStdinStatus::Signaled
                    } else {
                        SpawnWithStdinStatus::Exited
                    };
                    (
                        status,
                        exit_code,
                        signal,
                        stdout,
                        stderr,
                        stdout_truncated,
                        stderr_truncated,
                    )
                }
                ConfiguredEnd::Cancelled => (
                    SpawnWithStdinStatus::Cancelled,
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                    false,
                    false,
                ),
                ConfiguredEnd::TimedOut => (
                    SpawnWithStdinStatus::TimedOut,
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                    false,
                    false,
                ),
            };
        Ok(SpawnWithStdinReply {
            status,
            exit_code,
            signal,
            duration_ms,
            stdout: STANDARD.encode(stdout),
            stderr: STANDARD.encode(stderr),
            stdout_truncated,
            stderr_truncated,
        })
    }

    fn spawn_with_stdin_process(
        &self,
        spec: ProcessSpec,
        stdin: Vec<u8>,
    ) -> io::Result<ProcessTree> {
        let mut tree = ProcessTree::spawn(Self::command(&spec, Stdio::piped()))?;
        if let Some(mut pipe) = tree.stdin() {
            tokio::spawn(async move {
                let _ = pipe.write_all(&stdin).await;
            });
        }
        Ok(tree)
    }

    pub(crate) async fn execution_settings(&self) -> Result<Switches, ProcessSpecError> {
        let source = self.execution.as_ref().ok_or_else(|| ProcessSpecError {
            code: "isolation_config_invalid",
            reason:
                "The host has no execution settings port, so the sandbox switches cannot be read"
                    .into(),
        })?;
        source
            .read(cancelled_on(&CancellationToken::new()))
            .await
            .map_err(|error| ProcessSpecError {
                code: "isolation_config_invalid",
                reason: error.to_string(),
            })
    }

    pub async fn exec_shell(&self) -> ShellStatus {
        let mut resolved = self.shell.lock().await;
        if let Some((storage, root, relative)) = &self.shell_file {
            let config = read_config(storage, *root, relative).await;
            if config != resolved.config
                || matches!(
                    resolved.status,
                    ShellStatus::Unavailable {
                        code: EXEC_SHELL_UNAVAILABLE,
                        ..
                    }
                )
            {
                let status = resolve_shell(config.clone(), &self.env).await;
                *resolved = ResolvedShell { config, status };
            }
        }
        resolved.status.clone()
    }

    #[cfg(windows)]
    pub fn sandbox_backend(&self) -> SandboxBackend {
        #[cfg(any(test, feature = "testing"))]
        if let Some(backend) = self.backend_override {
            return backend;
        }
        windows_sandbox::sandbox_backend(self.windows_backend())
    }

    #[cfg(target_os = "macos")]
    pub fn sandbox_backend(&self) -> SandboxBackend {
        #[cfg(any(test, feature = "testing"))]
        if let Some(backend) = self.backend_override {
            return backend;
        }
        SandboxBackend::Available
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn sandbox_backend(&self) -> SandboxBackend {
        #[cfg(any(test, feature = "testing"))]
        if let Some(backend) = self.backend_override {
            return backend;
        }
        let (backend, changed) =
            isolation::probe_sandbox_backend(&self.env, &self.bwrap_probe, true, None);
        if changed {
            self.notify_backend_changed();
        }
        backend
    }

    pub async fn sandbox_backend_for(
        &self,
        request: SandboxBackendRequest,
        cancelled: crate::host::CancelledFn,
    ) -> Result<SandboxBackend, HostPlatformError> {
        let cancel = CancellationToken::new();
        let waiter = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let _ = cancelled().await;
                cancel.cancel();
            })
        };
        let backend = self
            .sandbox_backend_for_network_async(request.network, Some(cancel.clone()))
            .await;
        waiter.abort();
        if cancel.is_cancelled() {
            return Err(HostPlatformError::Cancelled);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if matches!(
            backend,
            SandboxBackend::Failed { reason } if reason == isolation::BWRAP_PROBE_CANCELLED
        ) {
            return Err(HostPlatformError::Cancelled);
        }
        Ok(backend)
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    pub(crate) async fn sandbox_backend_for_network_async(
        &self,
        _network: bool,
        _cancel: Option<CancellationToken>,
    ) -> SandboxBackend {
        self.sandbox_backend()
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) async fn sandbox_backend_for_network_async(
        &self,
        network: bool,
        cancel: Option<CancellationToken>,
    ) -> SandboxBackend {
        #[cfg(any(test, feature = "testing"))]
        if let Some(backend) = self.backend_override {
            return backend;
        }
        if let Some((backend, changed)) =
            isolation::cached_sandbox_backend(&self.env, &self.bwrap_probe, network)
        {
            if changed {
                self.notify_backend_changed();
            }
            return backend;
        }
        let env = self.env.clone();
        let cache = self.bwrap_probe.clone();
        let changes = self.backend_changes.clone();
        match tokio::task::spawn_blocking(move || {
            isolation::probe_sandbox_backend(&env, &cache, network, cancel.as_ref())
        })
        .await
        {
            Ok((backend, changed)) => {
                if changed {
                    changes.send_modify(|revision| *revision = revision.wrapping_add(1));
                }
                backend
            }
            Err(_) => SandboxBackend::Failed {
                reason: isolation::BWRAP_PROBE_FAILED,
            },
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn notify_backend_changed(&self) {
        self.backend_changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn warm_sandbox_backend(&self, cancel: &CancellationToken) {
        let _ = isolation::probe_sandbox_backend(&self.env, &self.bwrap_probe, true, Some(cancel));
    }

    pub(crate) fn sandbox_backend_changes(&self) -> watch::Receiver<u64> {
        self.backend_changes.subscribe()
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    pub(crate) fn watch_sandbox_backend(&self) {}

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn watch_sandbox_backend(&self) {
        let _admission = self.commands.lock().unwrap();
        if self.command_shutdown.is_cancelled()
            || self.command_workers.is_closed()
            || self.backend_changes.receiver_count() == 0
        {
            return;
        }
        let mut running = self.bwrap_watcher_running.lock().unwrap();
        if *running {
            return;
        }
        *running = true;
        let platform = self.clone();
        self.command_workers.spawn(async move {
            platform.run_bwrap_watcher().await;
        });
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    async fn run_bwrap_watcher(self) {
        struct WatcherReset {
            running: Arc<std::sync::Mutex<bool>>,
            armed: bool,
        }
        impl Drop for WatcherReset {
            fn drop(&mut self) {
                if self.armed {
                    *self.running.lock().unwrap() = false;
                }
            }
        }
        let mut reset = WatcherReset {
            running: self.bwrap_watcher_running.clone(),
            armed: true,
        };
        loop {
            let interval = self.bwrap_probe.lock().unwrap().watch_interval();
            tokio::select! {
                biased;
                _ = self.command_shutdown.cancelled() => return,
                _ = self.backend_changes.closed() => {
                    let mut running = self.bwrap_watcher_running.lock().unwrap();
                    if self.backend_changes.receiver_count() == 0 {
                        *running = false;
                        reset.armed = false;
                        return;
                    }
                    continue;
                }
                _ = tokio::time::sleep(interval) => {}
            }
            if self.backend_changes.receiver_count() == 0 {
                let mut running = self.bwrap_watcher_running.lock().unwrap();
                if self.backend_changes.receiver_count() == 0 {
                    *running = false;
                    reset.armed = false;
                    return;
                }
            }
            let network = match &self.execution {
                Some(execution) => execution
                    .read(crate::host::cancelled_on(&self.command_shutdown))
                    .await
                    .map(|switches| switches.network)
                    .unwrap_or(true),
                None => true,
            };
            if self.command_shutdown.is_cancelled() {
                return;
            }
            let _ = self
                .sandbox_backend_for_network_async(
                    network,
                    Some(self.command_shutdown.child_token()),
                )
                .await;
        }
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    pub(super) fn invalidate_bwrap_probe_cache(&self) {}

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(super) fn invalidate_bwrap_probe_cache(&self) {
        self.bwrap_probe.lock().unwrap().invalidate();
    }

    fn boundary_from_backend(
        &self,
        settings: &crate::host_platform::execution_settings::Switches,
        backend: SandboxBackend,
    ) -> LaunchBoundary {
        launch_boundary(backend, self.strict_boundary, settings)
    }

    pub(crate) async fn launch_boundary(
        &self,
        settings: &crate::host_platform::execution_settings::Switches,
        cancel: Option<CancellationToken>,
    ) -> LaunchBoundary {
        if !settings.sandbox {
            return LaunchBoundary::Open;
        }
        let backend = self
            .sandbox_backend_for_network_async(settings.network, cancel)
            .await;
        self.boundary_from_backend(settings, backend)
    }

    pub(crate) async fn local_shell_boundary(
        &self,
        confine: SpawnConfine,
    ) -> Result<EffectiveShellBoundary, ProcessSpecError> {
        match confine {
            SpawnConfine::Unsandboxed | SpawnConfine::None => {
                Ok(EffectiveShellBoundary::Unconfined)
            }
            SpawnConfine::Settings => {
                let settings = self.execution_settings().await?;
                let boundary = self
                    .launch_boundary(&settings, Some(self.command_shutdown.child_token()))
                    .await;
                Ok(match boundary {
                    LaunchBoundary::Open => EffectiveShellBoundary::Open,
                    LaunchBoundary::Workspace => EffectiveShellBoundary::Workspace {
                        network: settings.network,
                    },
                    LaunchBoundary::WriteOnlyWorkspace => {
                        EffectiveShellBoundary::WriteOnlyWorkspace
                    }
                    LaunchBoundary::StrictWorkspace => EffectiveShellBoundary::StrictWorkspace {
                        network: settings.network,
                    },
                    LaunchBoundary::Refused { .. } => EffectiveShellBoundary::Refused,
                })
            }
        }
    }

    fn exec_root_path(&self) -> PathBuf {
        let root = self.home.join(".dim").join("exec");
        std::fs::canonicalize(&root).unwrap_or(root)
    }

    pub fn exec_root(&self) -> Result<String, HostPlatformError> {
        self.exec_root_path()
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| HostPlatformError::Invalid("the exec root path is not UTF-8".into()))
    }
    pub async fn info(&self) -> Result<HostInfo, HostPlatformError> {
        let home = self
            .home
            .to_str()
            .ok_or_else(|| HostPlatformError::Invalid("the user home path is not UTF-8".into()))?;
        let exec_root = self.exec_root_path();
        let exec_root = exec_root
            .to_str()
            .ok_or_else(|| HostPlatformError::Invalid("the exec root path is not UTF-8".into()))?;
        let mut platform_roots = Vec::with_capacity(self.platform_roots.len());
        for root in &self.platform_roots {
            platform_roots.push(
                root.to_str()
                    .ok_or_else(|| {
                        HostPlatformError::Invalid("a platform root path is not UTF-8".into())
                    })?
                    .to_owned(),
            );
        }
        let protected_product_homes = protected_product_homes(self)
            .into_iter()
            .filter_map(|path| path.into_os_string().into_string().ok())
            .collect();
        Ok(HostInfo {
            os: self.os,
            arch: self.arch.clone(),
            home: home.to_owned(),
            timezone: self.timezone.clone(),
            exec_root: exec_root.to_owned(),
            platform_roots,
            protected_product_homes,
            backend: self.sandbox_backend_for_network_async(true, None).await,
            exec_shell: self.exec_shell().await,
        })
    }

    fn process_error(error: ProcessSpecError) -> HostPlatformError {
        match error.code {
            "task_exists" => HostPlatformError::TaskExists,
            "task_ended" => HostPlatformError::TaskEnded,
            "cancelled" => HostPlatformError::Cancelled,
            "io" => HostPlatformError::Io(error.reason),
            "isolation_config_invalid" => HostPlatformError::IsolationConfigInvalid(error.reason),
            "isolation_unavailable" => HostPlatformError::IsolationUnavailable(error.reason),
            "exec_shell_config_invalid" | EXEC_SHELL_CONFIG_INVALID => {
                HostPlatformError::ExecShellConfigInvalid(error.reason)
            }
            "exec_shell_unavailable" | EXEC_SHELL_UNAVAILABLE => {
                HostPlatformError::ExecShellUnavailable(error.reason)
            }
            "exec_shell_cwd_unsupported" | "EXEC_SHELL_CWD_UNSUPPORTED" => {
                HostPlatformError::ExecShellCwdUnsupported(error.reason)
            }
            "cwd_not_found" => HostPlatformError::CwdNotFound(error.reason),
            "exec_shell_path_mapping_failed" | "EXEC_SHELL_PATH_MAPPING_FAILED" => {
                HostPlatformError::ExecShellPathMappingFailed(error.reason)
            }
            "invalid_request" | "exec_invalid_request" => {
                HostPlatformError::Invalid(format!("{}: {}", error.code, error.reason))
            }
            _ => HostPlatformError::Failed(format!("{}: {}", error.code, error.reason)),
        }
    }

    pub async fn spawn(
        &self,
        request: SpawnRequest,
        cancelled: crate::host::CancelledFn,
    ) -> Result<SpawnReply, HostPlatformError> {
        if request.task_id.is_empty()
            || request.task_id.contains(['/', '\\', '\0', ':'])
            || matches!(request.task_id.as_str(), "." | "..")
        {
            return Err(HostPlatformError::Invalid(
                "taskId must be a single filename component".into(),
            ));
        }
        if let Some(scope) = &request.temp_scope
            && !valid_temp_scope(scope)
        {
            return Err(HostPlatformError::Invalid(
                "tempScope must be non-empty and NUL-free".into(),
            ));
        }
        let cwd = PathBuf::from(&request.cwd);
        let workspace = PathBuf::from(&request.workspace);
        let output_dir = PathBuf::from(&request.output_dir);
        let roots: Vec<PathBuf> = request.roots.iter().map(PathBuf::from).collect();
        if !cwd.is_absolute()
            || !workspace.is_absolute()
            || !output_dir.is_absolute()
            || roots.iter().any(|root| !root.is_absolute())
            || request
                .grants
                .iter()
                .any(|grant| !Path::new(&grant.path).is_absolute())
        {
            return Err(HostPlatformError::Invalid(
                "execution paths must be absolute".into(),
            ));
        }
        let path_value = request
            .env
            .iter()
            .find(|(key, _)| env_name_is_path(key))
            .map(|(_, value)| value);
        let path_replaced = matches!(path_value, Some(Some(_)));
        let path_removed = matches!(path_value, Some(None))
            || (path_value.is_none()
                && request
                    .remove_env_prefixes
                    .iter()
                    .any(|prefix| env_name_has_prefix(OsStr::new("PATH"), prefix)));
        let policy_storage;
        let policy = match request.confine {
            SpawnConfine::Settings | SpawnConfine::Unsandboxed => {
                policy_storage = self
                    .execution_settings()
                    .await
                    .map_err(Self::process_error)?;
                EnvPolicy::Allowlist(&policy_storage.env)
            }
            SpawnConfine::None => EnvPolicy::Inherit,
        };
        let mut spec = match (request.program, request.command.is_empty()) {
            (Some(program), true) if !program.is_empty() => self
                .direct_process_spec(&program, &request.args, &cwd, policy)
                .await
                .map_err(Self::process_error)?,
            (None, false) => {
                self.build_process_spec_inner(&request.command, &cwd, !path_removed, policy)
                    .await
                    .map_err(Self::process_error)?
                    .0
            }
            _ => {
                return Err(HostPlatformError::Invalid(
                    "name either a shell command or a program with arguments".into(),
                ));
            }
        };
        spec.env.retain(|(name, _)| {
            !request.env.keys().any(|key| env_name_eq(name, key))
                && !request
                    .remove_env_prefixes
                    .iter()
                    .any(|prefix| env_name_has_prefix(name, prefix))
        });
        spec.env
            .extend(request.env.into_iter().filter_map(|(key, value)| {
                value.map(|value| {
                    let key = if cfg!(windows) && key.eq_ignore_ascii_case("PATH") {
                        "PATH".to_owned()
                    } else {
                        key
                    };
                    (key.into(), value.into())
                })
            }));
        if path_replaced {
            let toolchain: Vec<PathBuf> = self
                .installed_toolchains()
                .into_iter()
                .map(|toolchain| toolchain.bin)
                .collect();
            append_toolchain_path(&mut spec.env, &toolchain, self.os == Os::Windows);
        }
        if path_removed {
            spec.env.retain(|(name, _)| !env_name_eq(name, "PATH"));
        }
        let output_path = matches!(request.stdout, StdoutSink::Capture)
            .then(|| {
                utf8_path(
                    &output_dir.join(format!("{}.log", request.task_id)),
                    "output path",
                )
            })
            .transpose()?;
        self.start_command(command::StartCommand {
            task_id: &request.task_id,
            spec,
            roots: &roots,
            grants: &request.grants,
            output_dir: &output_dir,
            timeout: request.timeout_ms,
            confine: request.confine,
            temp_scope: request.temp_scope.as_deref(),
            stdin: request.stdin,
            stdout: request.stdout,
            stderr: request.stderr,
            cancelled,
        })
        .await
        .map_err(Self::process_error)?;
        Ok(SpawnReply {
            task_id: request.task_id,
            output_path,
        })
    }

    pub async fn wait(
        &self,
        request: WaitRequest,
        cancelled: crate::host::CancelledFn,
    ) -> Result<WaitReply, HostPlatformError> {
        let task = self
            .task(&request.task_id)
            .ok_or(HostPlatformError::TaskUnknown)?;
        tokio::select! {
            biased;
            _ = cancelled() => Err(HostPlatformError::Cancelled),
            value = task.wait(request.timeout_ms) => Ok(value),
        }
    }

    pub async fn close_stdin(&self, request: TaskRequest) -> Result<(), HostPlatformError> {
        let command = self.command_task(&request.task_id)?;
        command.close_stdin().await;
        Ok(())
    }

    pub async fn kill(&self, request: TaskRequest) -> Result<(), HostPlatformError> {
        let task = self
            .task(&request.task_id)
            .ok_or(HostPlatformError::TaskUnknown)?;
        if task.is_terminal() {
            return Ok(());
        }
        if !task.is_running() {
            return Err(HostPlatformError::TaskRunning);
        }
        match &task.kind {
            TaskKind::Command(command) => {
                command.kill.cancel();
                let terminal = task.wait(None).await;
                match terminal.failure {
                    Some(TaskFailure::TerminateFailed { message }) => {
                        Err(HostPlatformError::Failed(message))
                    }
                    _ => Ok(()),
                }
            }
            TaskKind::Shell(shell) => {
                shell.terminate();
                let terminal = task.wait(None).await;
                match terminal.failure {
                    Some(TaskFailure::TerminateFailed { message }) => {
                        Err(HostPlatformError::Failed(message))
                    }
                    _ => Ok(()),
                }
            }
            TaskKind::ShellCommand(command) => {
                if !command.shell.is_active(&task) {
                    return Ok(());
                }
                command
                    .shell
                    .write(b"\x03")
                    .await
                    .map_err(|error| HostPlatformError::Io(error.to_string()))?;
                if task.wait(Some(SHELL_COMMAND_STOP_WAIT_MS)).await.status != WaitStatus::Running {
                    return Ok(());
                }
                command.shell.kill_foreground_group().await;
                command.shell.terminate();
                if task.wait(Some(SHELL_COMMAND_STOP_WAIT_MS)).await.status == WaitStatus::Running {
                    return Err(HostPlatformError::Failed(
                        "the shell did not confirm the command's end".into(),
                    ));
                }
                Ok(())
            }
            TaskKind::Job(job) => {
                if !self.stopping.lock().unwrap().insert(task.id.clone()) {
                    return Err(HostPlatformError::TaskRunning);
                }
                let mut pid = job.pid.subscribe();
                let mut current = *pid.borrow_and_update();
                if current.is_none() {
                    let _ = tokio::time::timeout(Duration::from_secs(2), pid.changed()).await;
                    current = *pid.borrow_and_update();
                }
                if task.is_terminal() {
                    self.stopping.lock().unwrap().remove(&task.id);
                    return Ok(());
                }
                let Some(pid) = current else {
                    let record = task.clone();
                    let job = job.clone();
                    let shutdown = self.command_shutdown.clone();
                    let workers = self.command_workers.clone();
                    let stopping = self.stopping.clone();
                    self.command_workers.spawn(async move {
                        let mut pid = job.pid.subscribe();
                        let mut changed = record.changed.subscribe();
                        loop {
                            if record.is_terminal() {
                                stopping.lock().unwrap().remove(&record.id);
                                return;
                            }
                            let current = *pid.borrow_and_update();
                            if let Some(pid) = current {
                                if record.is_terminal() {
                                    stopping.lock().unwrap().remove(&record.id);
                                    return;
                                }
                                let tree = job_tree(pid);
                                if kill_job(pid, tree.clone()).await.is_err() {
                                    let shutdown = shutdown.clone();
                                    let id = record.id.clone();
                                    let stopping = stopping.clone();
                                    workers.spawn(async move {
                                        observe_job_release(record, job, pid, shutdown, tree).await;
                                        stopping.lock().unwrap().remove(&id);
                                    });
                                    return;
                                }
                                record.finish(Terminal {
                                    status: TaskStatus::Cancelled,
                                    exit_code: None,
                                    signal: None,
                                    duration_ms: record.started.elapsed().as_millis() as u64,
                                    failure: None,
                                    output: job.output_record().0,
                                    note: None,
                                });
                                stopping.lock().unwrap().remove(&record.id);
                                return;
                            }
                            tokio::select! {
                                biased;
                                _ = shutdown.cancelled() => {
                                    stopping.lock().unwrap().remove(&record.id);
                                    return;
                                }
                                changed = changed.changed() => {
                                    if changed.is_err() {
                                        stopping.lock().unwrap().remove(&record.id);
                                        return;
                                    }
                                }
                                changed = pid.changed() => {
                                    if changed.is_err() {
                                        stopping.lock().unwrap().remove(&record.id);
                                        return;
                                    }
                                }
                            }
                        }
                    });
                    return Err(HostPlatformError::TaskRunning);
                };
                let tree = job_tree(pid);
                if let Err(error) = kill_job(pid, tree.clone()).await {
                    let record = task.clone();
                    let job = job.clone();
                    let shutdown = self.command_shutdown.clone();
                    let stopping = self.stopping.clone();
                    let id = task.id.clone();
                    self.command_workers.spawn(async move {
                        observe_job_release(record, job, pid, shutdown, tree).await;
                        stopping.lock().unwrap().remove(&id);
                    });
                    return Err(HostPlatformError::Failed(error.to_string()));
                }
                task.finish(Terminal {
                    status: TaskStatus::Cancelled,
                    exit_code: None,
                    signal: None,
                    duration_ms: task.started.elapsed().as_millis() as u64,
                    failure: None,
                    output: job.output_record().0,
                    note: None,
                });
                self.stopping.lock().unwrap().remove(&task.id);
                Ok(())
            }
        }
    }

    pub async fn settle(&self, request: TaskRequest) -> Result<(), HostPlatformError> {
        let Some(task) = self.task(&request.task_id) else {
            return Ok(());
        };
        if !task.is_terminal() {
            return Err(HostPlatformError::TaskRunning);
        }
        let mut commands = self.commands.lock().unwrap();
        commands.remove(&request.task_id);
        if let TaskKind::Shell(shell) = &task.kind {
            shell.sweep(task.terminal());
        }
        Ok(())
    }

    pub(crate) fn task(&self, id: &str) -> Option<Arc<TaskRecord>> {
        self.commands.lock().unwrap().get(id).cloned()
    }

    pub(crate) fn shell_task(&self, id: &str) -> Option<Arc<shell::ShellTask>> {
        match &self.task(id)?.kind {
            TaskKind::Shell(shell) => Some(shell.clone()),
            _ => None,
        }
    }

    pub(crate) fn shell_command(&self, id: &str) -> Option<Arc<shell::ShellCommand>> {
        match &self.task(id)?.kind {
            TaskKind::ShellCommand(command) => Some(command.clone()),
            _ => None,
        }
    }

    pub(crate) fn job_completion(
        &self,
        id: &str,
    ) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
        match &self.task(id)?.kind {
            TaskKind::Job(job) => job.completion.clone(),
            _ => None,
        }
    }

    pub async fn shell(&self, request: ShellRequest) -> Result<SpawnReply, HostPlatformError> {
        if request.task_id.is_empty()
            || request.task_id.contains(['/', '\\', '\0', ':'])
            || matches!(request.task_id.as_str(), "." | "..")
        {
            return Err(HostPlatformError::Invalid(
                "taskId must be a single filename component".into(),
            ));
        }
        if let Some(scope) = &request.temp_scope
            && !valid_temp_scope(scope)
        {
            return Err(HostPlatformError::Invalid(
                "tempScope must be non-empty and NUL-free".into(),
            ));
        }
        let cwd = PathBuf::from(&request.cwd);
        let workspace = PathBuf::from(&request.workspace);
        let output_dir = PathBuf::from(&request.output_dir);
        let roots: Vec<PathBuf> = request.roots.iter().map(PathBuf::from).collect();
        if !cwd.is_absolute()
            || !workspace.is_absolute()
            || !output_dir.is_absolute()
            || roots.iter().any(|root| !root.is_absolute())
            || request
                .grants
                .iter()
                .any(|grant| !Path::new(&grant.path).is_absolute())
        {
            return Err(HostPlatformError::Invalid(
                "execution paths must be absolute".into(),
            ));
        }
        tokio::fs::create_dir_all(&output_dir)
            .await
            .map_err(|error| HostPlatformError::Io(error.to_string()))?;
        let (shell, _) = self
            .start_shell(
                &request.task_id,
                &cwd,
                &roots,
                &request.grants,
                &output_dir,
                request.confine,
                request.temp_scope.as_deref(),
                PtySize {
                    cols: request.cols,
                    rows: request.rows,
                },
            )
            .await
            .map_err(Self::process_error)?;
        let output_path = utf8_path(shell.output_path(), "output path")?;
        Ok(SpawnReply {
            task_id: request.task_id,
            output_path: Some(output_path),
        })
    }

    pub async fn release_temp_scope(
        &self,
        request: TempScopeRequest,
    ) -> Result<(), HostPlatformError> {
        if !valid_temp_scope(&request.temp_scope) {
            return Err(HostPlatformError::Invalid(
                "tempScope must be non-empty and NUL-free".into(),
            ));
        }
        self.session_temps.release(&request.temp_scope).await;
        Ok(())
    }

    pub async fn write(&self, request: ShellWrite) -> Result<(), HostPlatformError> {
        let task = self
            .task(&request.task_id)
            .ok_or(HostPlatformError::TaskUnknown)?;
        if task.is_terminal() {
            return Err(HostPlatformError::TaskEnded);
        }
        let shell = match &task.kind {
            TaskKind::Shell(shell) => shell.clone(),
            TaskKind::Command(command) => {
                if request.command.is_some() || request.job.is_some() {
                    return Err(HostPlatformError::Invalid(
                        "a command write carries only its stdin".into(),
                    ));
                }
                let bytes = STANDARD
                    .decode(request.data)
                    .map_err(|error| HostPlatformError::Invalid(error.to_string()))?;
                return command.write_stdin(&bytes).await;
            }
            _ => return Err(HostPlatformError::TaskUnknown),
        };
        if request.command.is_some() && request.job.is_some() {
            return Err(HostPlatformError::Invalid(
                "a shell write cannot start a command and a job together".into(),
            ));
        }
        let bytes = STANDARD
            .decode(request.data)
            .map_err(|error| HostPlatformError::Invalid(error.to_string()))?;
        let command = if let Some(start) = request.command {
            if !valid_shell_marker(&start.start_marker) || !valid_shell_marker(&start.end_marker) {
                return Err(HostPlatformError::Invalid(
                    "shell command markers must be __DIM_START_<8 hex>_<8 hex>__ and __DIM_END_<8 hex>_<8 hex>__".into(),
                ));
            }
            if start.task_id.is_empty()
                || start.task_id.contains(['/', '\\', '\0', ':'])
                || matches!(start.task_id.as_str(), "." | "..")
            {
                return Err(HostPlatformError::Invalid(
                    "command taskId must be a single filename component".into(),
                ));
            }
            let directory = shell
                .output_path()
                .parent()
                .unwrap_or_else(|| Path::new("."));
            let command_path = directory.join(format!("{}.log", start.task_id));
            if std::fs::symlink_metadata(&command_path).is_ok() {
                return Err(HostPlatformError::TaskExists);
            }
            let command = Arc::new(shell::ShellCommand::new(
                shell.clone(),
                start.start_marker,
                start.end_marker,
                command_path,
            ));
            let record = TaskRecord::new(
                start.task_id.clone(),
                TaskKind::ShellCommand(command.clone()),
            );
            {
                let mut commands = self.commands.lock().unwrap();
                if commands.contains_key(&start.task_id) {
                    return Err(HostPlatformError::TaskExists);
                }
                commands.insert(start.task_id.clone(), record.clone());
                if !shell.reserve_active_command(&record) {
                    commands.remove(&start.task_id);
                    return Err(HostPlatformError::TaskRunning);
                }
            }
            shell.add_child(&record);
            Some((start.task_id, record))
        } else {
            None
        };
        let job = if let Some(start) = request.job {
            if !valid_shell_marker(&start.end_marker) || !start.end_marker.starts_with("__DIM_END_")
            {
                return Err(HostPlatformError::Invalid(
                    "shell job end marker must be __DIM_END_<8 hex>_<8 hex>__".into(),
                ));
            }
            if start.task_id.is_empty()
                || start.task_id.contains(['/', '\\', '\0', ':'])
                || matches!(start.task_id.as_str(), "." | "..")
            {
                return Err(HostPlatformError::Invalid(
                    "job taskId must be a single filename component".into(),
                ));
            }
            let directory = shell
                .output_path()
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let output_path = PathBuf::from(&start.output_path);
            if output_path.parent().is_none_or(|parent| !parent.is_dir()) {
                return Err(HostPlatformError::Invalid(
                    "job outputPath parent must exist".into(),
                ));
            }
            if output_path.file_stem().and_then(|stem| stem.to_str())
                != Some(start.task_id.as_str())
            {
                return Err(HostPlatformError::Invalid(
                    "job outputPath stem must equal its taskId".into(),
                ));
            }
            if !output_path.is_absolute()
                || output_path
                    .components()
                    .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
                || !output_path.starts_with(&directory)
            {
                return Err(HostPlatformError::Invalid(
                    "job outputPath must be absolute and inside the shell output directory".into(),
                ));
            }
            let completion = shell.pwsh().then(|| {
                (
                    directory.join(format!("{}.result", start.task_id)),
                    directory.join(format!("{}.err", start.task_id)),
                )
            });
            if std::fs::symlink_metadata(&output_path).is_ok()
                || completion.as_ref().is_some_and(|(result, error)| {
                    std::fs::symlink_metadata(result).is_ok()
                        || std::fs::symlink_metadata(error).is_ok()
                })
            {
                return Err(HostPlatformError::TaskExists);
            }
            let job = Arc::new(shell::ShellJob {
                shell: Arc::downgrade(&shell),
                pid: watch::channel(None).0,
                end_marker: start.end_marker,
                output_path,
                completion,
            });
            let record = TaskRecord::new(start.task_id.clone(), TaskKind::Job(job.clone()));
            {
                let mut commands = self.commands.lock().unwrap();
                if commands.contains_key(&start.task_id) {
                    return Err(HostPlatformError::TaskExists);
                }
                commands.insert(start.task_id.clone(), record.clone());
            }
            shell.add_child(&record);
            Some((start.task_id, record))
        } else {
            None
        };
        if let Err(error) = shell.write(&bytes).await {
            if let Some((id, _)) = &command {
                self.commands.lock().unwrap().remove(id);
            }
            if let Some((id, _)) = &job {
                self.commands.lock().unwrap().remove(id);
            }
            if command.is_some() {
                shell.set_active_command(None);
            }
            return Err(HostPlatformError::Io(error.to_string()));
        }
        if let Some((_, record)) = &command {
            record.start();
        }
        if let Some((_, record)) = &job {
            record.start();
            if let Some((result_path, _)) = self.job_completion(&record.id) {
                let record = record.clone();
                self.command_workers.spawn(async move {
                    loop {
                        if record.is_terminal() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        if record.is_terminal() {
                            return;
                        }
                        let Ok(text) = tokio::fs::read_to_string(&result_path).await else {
                            continue;
                        };
                        let TaskKind::Job(job) = &record.kind else {
                            return;
                        };
                        if let Some(code) = shell::completion_code(&text, &job.end_marker) {
                            record.finish(shell::job_completion_terminal(&record, job, &code));
                            return;
                        }
                    }
                });
            }
        }
        Ok(())
    }

    pub async fn resize(&self, request: ShellResize) -> Result<(), HostPlatformError> {
        let task = self
            .task(&request.task_id)
            .ok_or(HostPlatformError::TaskUnknown)?;
        if task.is_terminal() {
            return Err(HostPlatformError::TaskEnded);
        }
        let shell = match &task.kind {
            TaskKind::Shell(shell) => shell.clone(),
            _ => return Err(HostPlatformError::TaskUnknown),
        };
        shell
            .resize(PtySize {
                cols: request.cols,
                rows: request.rows,
            })
            .await
            .map_err(|error| HostPlatformError::Io(error.to_string()))
    }

    pub async fn output(
        &self,
        request: OutputRequest,
    ) -> Result<OutputPageReply, HostPlatformError> {
        let limit = request.limit.unwrap_or(64 * 1024);
        if limit == 0 {
            return Err(HostPlatformError::Invalid(
                "output limit must be positive".into(),
            ));
        }
        let limit = limit.min(4 * 1024 * 1024) as usize;
        if self
            .command_task(&request.task_id)
            .ok()
            .is_some_and(|task| task.pipe().is_some())
        {
            return Err(HostPlatformError::OutputUnavailable(
                "task stdout is a pipe, not a capture".into(),
            ));
        }
        if let Some(shell) = self.shell_task(&request.task_id) {
            return shell
                .page(request.cursor, limit)
                .map_err(HostPlatformError::from);
        }
        if let Some(command) = self.shell_command(&request.task_id) {
            return command
                .page(request.cursor.unwrap_or(0), limit)
                .map_err(HostPlatformError::from);
        }
        if let Some(page) = self
            .task(&request.task_id)
            .and_then(|task| task.terminal_page(request.cursor.unwrap_or(0), limit))
        {
            return Ok(OutputPageReply {
                text: page.text,
                bytes: page.bytes,
                total_bytes: page.total_bytes.max(page.bytes),
                next_cursor: page.next_cursor,
                truncated: page.truncated,
                retained_from: 0,
                reset: None,
            });
        }
        if let Some(task) = self.task(&request.task_id)
            && let TaskKind::Job(job) = &task.kind
        {
            let page = match output::page_file(
                std::path::Path::new(&job.output_path),
                request.cursor.unwrap_or(0),
                limit,
            )
            .await
            {
                Ok(page) => page,
                Err(output::OutputPageError::Unavailable) => {
                    return Ok(OutputPageReply {
                        text: String::new(),
                        bytes: 0,
                        total_bytes: 0,
                        next_cursor: None,
                        truncated: false,
                        retained_from: 0,
                        reset: None,
                    });
                }
                Err(error) => return Err(HostPlatformError::from(error)),
            };
            return Ok(OutputPageReply {
                text: page.text,
                bytes: page.bytes,
                total_bytes: page.total_bytes.max(page.bytes),
                next_cursor: page.next_cursor,
                truncated: false,
                retained_from: 0,
                reset: None,
            });
        }
        let task = self.command_task(&request.task_id)?;
        let page = task
            .page(request.cursor.unwrap_or(0), limit)
            .await
            .map_err(HostPlatformError::from)?;
        Ok(OutputPageReply {
            text: page.text,
            bytes: page.bytes,
            total_bytes: page.total_bytes.max(page.bytes),
            next_cursor: page.next_cursor,
            truncated: page.truncated,
            retained_from: 0,
            reset: None,
        })
    }

    pub async fn output_file(
        &self,
        request: OutputFileRequest,
    ) -> Result<OutputPageReply, HostPlatformError> {
        let limit = request.limit.unwrap_or(output::OUTPUT_PAGE_BYTES);
        if limit == 0 || limit > output::OUTPUT_PAGE_BYTES_MAX {
            return Err(HostPlatformError::Invalid(
                "outputFile limit must be between 1 and 4 MiB".into(),
            ));
        }
        let requested = PathBuf::from(&request.path);
        if !requested.is_absolute()
            || requested
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(HostPlatformError::Invalid(
                "outputFile path must be absolute without parent traversal".into(),
            ));
        }
        let info = self.info().await?;
        let home = PathBuf::from(&info.home);
        let canonical =
            tokio::task::spawn_blocking(move || -> Result<PathBuf, HostPlatformError> {
                let home = std::fs::canonicalize(&home).map_err(|_| {
                    HostPlatformError::OutputUnavailable("host home is unavailable".into())
                })?;
                let allowed_root = home.join(".dim").join("exec");
                let meta = std::fs::symlink_metadata(&requested).map_err(|_| {
                    HostPlatformError::OutputUnavailable("output file is unavailable".into())
                })?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(HostPlatformError::Invalid(
                        "outputFile target must be a regular file".into(),
                    ));
                }
                let canonical = std::fs::canonicalize(&requested).map_err(|_| {
                    HostPlatformError::OutputUnavailable("output file is unavailable".into())
                })?;
                if !canonical.starts_with(&allowed_root) || canonical == allowed_root {
                    return Err(HostPlatformError::Invalid(
                        "outputFile path is outside the endpoint exec output root".into(),
                    ));
                }
                Ok(canonical)
            })
            .await
            .map_err(|error| HostPlatformError::Failed(error.to_string()))??;
        let page = output::page_file(&canonical, request.cursor.unwrap_or(0), limit as usize)
            .await
            .map_err(HostPlatformError::from)?;
        Ok(OutputPageReply {
            text: page.text,
            bytes: page.bytes,
            total_bytes: page.total_bytes.max(page.bytes),
            next_cursor: page.next_cursor,
            truncated: page.truncated,
            retained_from: 0,
            reset: None,
        })
    }

    pub async fn read_output(
        &self,
        request: ReadOutputRequest,
        cancelled: crate::host::CancelledFn,
    ) -> Result<ReadOutputReply, HostPlatformError> {
        let limit = request.limit.unwrap_or(64 * 1024);
        if limit == 0 || limit > 4 * 1024 * 1024 {
            return Err(HostPlatformError::Invalid(
                "readOutput limit must be between 1 and 4 MiB".into(),
            ));
        }
        let command = self.command_task(&request.task_id)?;
        let pipe = command.pipe().ok_or_else(|| {
            HostPlatformError::OutputUnavailable("task stdout is captured, not piped".into())
        })?;
        let (data, eof) = pipe
            .read(limit as usize, request.wait_ms.unwrap_or(0), &cancelled)
            .await?;
        Ok(ReadOutputReply {
            data: STANDARD.encode(data),
            eof,
        })
    }

    pub async fn stderr_tail(
        &self,
        request: StderrTailRequest,
    ) -> Result<StderrTailReply, HostPlatformError> {
        let limit = request.limit.unwrap_or(64 * 1024);
        if limit == 0 || limit > 1024 * 1024 {
            return Err(HostPlatformError::Invalid(
                "stderrTail limit must be between 1 and 1 MiB".into(),
            ));
        }
        let command = self.command_task(&request.task_id)?;
        let tail = command.stderr_tail().ok_or_else(|| {
            HostPlatformError::OutputUnavailable("task stderr is merged into its output".into())
        })?;
        let (data, truncated) = tail.read(limit as usize).await;
        Ok(StderrTailReply {
            data: STANDARD.encode(data),
            truncated,
        })
    }

    pub async fn retain_output(
        &self,
        request: TaskRequest,
    ) -> Result<OutputPathReply, HostPlatformError> {
        if let Some(shell) = self.shell_task(&request.task_id) {
            return Ok(OutputPathReply {
                output_path: utf8_path(shell.output_path(), "output path")?,
            });
        }
        if let Some(command) = self.shell_command(&request.task_id) {
            return Ok(OutputPathReply {
                output_path: utf8_path(command.output_path(), "output path")?,
            });
        }
        let output_path = self.retain_output_by_id(&request.task_id).await?;
        Ok(OutputPathReply { output_path })
    }

    pub async fn tail(
        &self,
        request: TaskRequest,
    ) -> Result<command::OutputTail, HostPlatformError> {
        if self
            .command_task(&request.task_id)
            .ok()
            .is_some_and(|task| task.pipe().is_some())
        {
            return Err(HostPlatformError::OutputUnavailable(
                "task stdout is a pipe, not a capture".into(),
            ));
        }
        if let Some(shell) = self.shell_task(&request.task_id) {
            return Ok(shell.tail());
        }
        if let Some(command) = self.shell_command(&request.task_id) {
            return Ok(command.tail());
        }
        if let Some(task) = self.task(&request.task_id)
            && let TaskKind::Job(job) = &task.kind
        {
            let (record, _) = job.output_record();
            return Ok(command::OutputTail {
                text: record.preview,
                total_bytes: record.bytes,
                truncated: record.truncated,
            });
        }
        if let Some(terminal) = self.task(&request.task_id).and_then(|task| task.terminal()) {
            let text = match &terminal.output.text {
                Some(text) => crate::host_platform::output::truncate_preview(text),
                None => terminal.output.preview.clone(),
            };
            return Ok(command::OutputTail {
                text,
                total_bytes: terminal.output.bytes,
                truncated: terminal.output.truncated,
            });
        }
        self.tail_by_id(&request.task_id).await.map_err(Into::into)
    }
    pub async fn persistent_shell(&self) -> ShellStatus {
        match self.exec_shell().await {
            ShellStatus::Available(runtime) => match runtime.edition {
                ShellEdition::Bash
                | ShellEdition::Zsh
                | ShellEdition::Pwsh
                | ShellEdition::WindowsPowershell => ShellStatus::Available(runtime),
                _ => self.fallback_persistent_shell(),
            },
            ShellStatus::Unavailable { .. } => self.fallback_persistent_shell(),
        }
    }
}

#[cfg(windows)]
impl HostPlatform {
    async fn prepare_isolated_process(
        &self,
        mut spec: ProcessSpec,
        workspaces: &[PathBuf],
        output_dir: Option<&Path>,
        grants: &[SandboxGrant],
        temp_scope: Option<&str>,
    ) -> Result<PreparedProcess, ProcessSpecError> {
        let settings = self.execution_settings().await?;
        if !settings.sandbox {
            return Ok(PreparedProcess::direct(spec));
        }
        match self.launch_boundary(&settings, None).await {
            LaunchBoundary::Open => {
                spec.env
                    .retain(|(name, value)| is_agent_allowed_env(name, value, &settings.env));
                Ok(PreparedProcess::direct(spec))
            }
            LaunchBoundary::Refused { reason, .. } => Err(ProcessSpecError {
                code: "isolation_unavailable",
                reason: reason.into(),
            }),
            LaunchBoundary::Workspace
            | LaunchBoundary::WriteOnlyWorkspace
            | LaunchBoundary::StrictWorkspace => {
                let (spec, temporary, launch) = windows_sandbox::prepare_plan(
                    self,
                    spec,
                    workspaces,
                    output_dir,
                    grants,
                    &settings,
                    self.windows_backend(),
                    temp_scope,
                )
                .await?;
                Ok(PreparedProcess {
                    spec,
                    temporary: Some(temporary),
                    sandbox: Some(launch),
                })
            }
        }
    }
}

fn overlaps_protected_homes<'a>(homes: impl IntoIterator<Item = &'a Path>, path: &Path) -> bool {
    let canonical = canonical_prefix(path.to_path_buf()).ok();
    homes.into_iter().any(|home| {
        path.starts_with(home)
            || home.starts_with(path)
            || canonical
                .as_ref()
                .is_some_and(|resolved| resolved.starts_with(home) || home.starts_with(resolved))
    })
}

pub fn is_protected_product_home_grant_write(protected_homes: &[String], path: &Path) -> bool {
    overlaps_protected_homes(protected_homes.iter().map(Path::new), path)
}

pub fn revoke_sandbox_write_root(platform: &HostPlatform, root: &Path) -> io::Result<bool> {
    #[cfg(any(test, feature = "testing"))]
    if let Ok(mut recorded) = platform.revoked_write_roots.lock() {
        recorded.push(root.to_path_buf());
    }
    #[cfg(windows)]
    {
        let product_home =
            windows_sandbox::strip_verbatim_prefix(&windows_sandbox::product_home_dir(platform));
        windows_sandbox::write_restricted::revoke_write_root_ace(&product_home, root)
    }
    #[cfg(not(windows))]
    {
        let _ = (platform, root);
        Ok(false)
    }
}

pub(crate) fn protected_product_homes(platform: &HostPlatform) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    let mut push = |path: PathBuf| {
        if !path.is_absolute() {
            return;
        }
        if !homes.contains(&path) {
            homes.push(path.clone());
        }
        if let Ok(canonical) = canonical_prefix(path)
            && !homes.contains(&canonical)
        {
            homes.push(canonical);
        }
    };
    if let Some(product_home) = &platform.product_home {
        push(product_home.clone());
    }
    if let Some(dimcode_home) = env_var(&platform.env, "DIMCODE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        push(dimcode_home);
    }
    push(platform.home.join(".dimcode"));
    if let Some(process_home) = &platform.process_home {
        push(process_home.join(".dimcode"));
    }
    homes
}

pub(crate) fn protected_files(platform: &HostPlatform) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut push = |path: PathBuf| {
        if !path.is_absolute() {
            return;
        }
        if !files.contains(&path) {
            files.push(path.clone());
        }
        if let Ok(canonical) = canonical_prefix(path)
            && !files.contains(&canonical)
        {
            files.push(canonical);
        }
    };
    for path in &platform.protected_files {
        push(path.clone());
    }
    files
}

pub(crate) fn is_protected_product_home_path(platform: &HostPlatform, path: &Path) -> bool {
    let canonical = canonical_prefix(path.to_path_buf()).ok();
    protected_product_homes(platform)
        .into_iter()
        .chain(protected_files(platform))
        .any(|protected| {
            path.starts_with(&protected)
                || canonical
                    .as_ref()
                    .is_some_and(|resolved| resolved.starts_with(&protected))
        })
}

pub(crate) fn is_platform_protected_product_home_grant_write(
    platform: &HostPlatform,
    path: &Path,
) -> bool {
    let protected: Vec<PathBuf> = protected_product_homes(platform)
        .into_iter()
        .chain(protected_files(platform))
        .collect();
    overlaps_protected_homes(protected.iter().map(PathBuf::as_path), path)
}

pub(crate) fn is_managed_worktree_path(platform: &HostPlatform, path: &Path) -> bool {
    let canonical = canonical_prefix(path.to_path_buf()).ok();
    protected_product_homes(platform).iter().any(|home| {
        let root = home.join("worktrees");
        let under = |candidate: &Path| {
            candidate
                .strip_prefix(&root)
                .ok()
                .is_some_and(|rel| rel.components().any(|c| matches!(c, Component::Normal(_))))
        };
        under(path) || canonical.as_deref().is_some_and(under)
    })
}

fn available_shell(
    path: PathBuf,
    edition: ShellEdition,
    source: ShellSource,
    output_encoding: OutputEncoding,
) -> ShellStatus {
    match path.to_str() {
        Some(path) => ShellStatus::Available(ExecShellRuntime {
            executable_path: path.to_owned(),
            edition,
            source,
            output_encoding,
        }),
        None => ShellStatus::Unavailable {
            code: EXEC_SHELL_UNAVAILABLE,
            reason: "The shell path is not UTF-8".into(),
        },
    }
}

impl HostPlatform {
    fn fallback_persistent_shell(&self) -> ShellStatus {
        if cfg!(windows) {
            for name in ["pwsh.exe", "powershell.exe"] {
                if let Some(path) = find_executable(name) {
                    let edition = if name == "pwsh.exe" {
                        ShellEdition::Pwsh
                    } else {
                        ShellEdition::WindowsPowershell
                    };
                    return available_shell(
                        path,
                        edition,
                        ShellSource::Fallback,
                        match edition {
                            ShellEdition::Pwsh => OutputEncoding::Utf8,
                            _ => OutputEncoding::Unknown,
                        },
                    );
                }
            }
            ShellStatus::Unavailable {
                code: EXEC_SHELL_UNAVAILABLE,
                reason: "No supported persistent shell found.".into(),
            }
        } else {
            if let Some(path) = find_executable("bash") {
                return available_shell(
                    path,
                    ShellEdition::Bash,
                    ShellSource::Fallback,
                    OutputEncoding::Utf8,
                );
            }
            ShellStatus::Unavailable {
                code: EXEC_SHELL_UNAVAILABLE,
                reason: "No supported persistent shell found.".into(),
            }
        }
    }

    #[cfg(feature = "pty")]
    fn spawn_prepared_pty(
        &self,
        prepared: PreparedProcess,
        size: PtySize,
    ) -> io::Result<PtyProcessTree> {
        let mut pty = {
            #[cfg(windows)]
            if let Some(launch) = prepared.sandbox {
                windows_sandbox::spawn_pty(
                    prepared.spec,
                    launch,
                    size,
                    self.windows_sandbox_helper.as_deref(),
                )?
            } else {
                self.spawn_pty(prepared.spec, size)?
            }
            #[cfg(not(windows))]
            self.spawn_pty(prepared.spec, size)?
        };
        pty.hold(prepared.temporary);
        Ok(pty)
    }

    #[cfg(all(not(feature = "pty"), any(test, feature = "testing"), windows))]
    fn spawn_prepared_pty(&self, _: PreparedProcess, _: PtySize) -> io::Result<PtyProcessTree> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PTY support requires the `pty` feature",
        ))
    }

    #[cfg(all(feature = "pty", unix))]
    fn spawn_pty(&self, spec: ProcessSpec, size: PtySize) -> io::Result<PtyProcessTree> {
        let pty_system = portable_pty::native_pty_system();
        let pty = pty_system
            .openpty(portable_pty::PtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        let mut cmd = portable_pty::CommandBuilder::new(&spec.executable);
        cmd.args(&spec.args);
        cmd.cwd(&spec.cwd);
        cmd.env_clear();
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }
        let child = pty.slave.spawn_command(cmd).map_err(io::Error::other)?;
        let reader = pty.master.try_clone_reader().map_err(io::Error::other)?;
        let writer = pty.master.take_writer().map_err(io::Error::other)?;
        let pid = child.process_id().unwrap_or(0);
        Ok(PtyProcessTree {
            child,
            master: pty.master,
            reader: Some(reader),
            writer,
            pid,
            terminating: false,
            terminated: false,
            reaped: false,
            temporary: None,
        })
    }

    #[cfg(all(feature = "pty", windows))]
    fn spawn_pty(&self, spec: ProcessSpec, size: PtySize) -> io::Result<PtyProcessTree> {
        windows_sandbox::mxc::spawn_plain_pty(spec, size)
    }

    #[cfg(all(not(feature = "pty"), any(test, feature = "testing")))]
    fn spawn_pty(&self, _: ProcessSpec, _: PtySize) -> io::Result<PtyProcessTree> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PTY support requires the `pty` feature",
        ))
    }

    fn remove_exec_directory(&self, path: &Path) -> io::Result<()> {
        if !path.is_absolute()
            || path
                .components()
                .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a persistent shell output directory",
            ));
        }
        let root =
            std::fs::canonicalize(self.exec_root_path()).unwrap_or_else(|_| self.exec_root_path());
        let input_root = self.home.join(".dim").join("exec");
        let target = canonicalize_existing_prefix(path)?;
        if target == root || !target.starts_with(&root) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a persistent shell output directory",
            ));
        }
        let mut current = root.clone();
        for component in path
            .strip_prefix(&input_root)
            .or_else(|_| path.strip_prefix(&root))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "outside the exec root"))?
            .components()
        {
            current.push(component);
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a symlink component is not a persistent shell output directory",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error),
            }
        }
        match std::fs::remove_dir_all(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        #[cfg(unix)]
        if let Some(parent) = target.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    }
}

fn valid_shell_marker(marker: &str) -> bool {
    let Some(rest) = marker
        .strip_prefix("__DIM_START_")
        .or_else(|| marker.strip_prefix("__DIM_END_"))
    else {
        return false;
    };
    let Some((first, rest)) = rest.split_once('_') else {
        return false;
    };
    let Some((second, tail)) = rest.split_once("__") else {
        return false;
    };
    tail.is_empty()
        && first.len() == 8
        && second.len() == 8
        && first.bytes().all(|byte| byte.is_ascii_hexdigit())
        && second.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn canonicalize_existing_prefix(path: &Path) -> io::Result<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        match std::fs::canonicalize(current) {
            Ok(mut base) => {
                for part in missing.iter().rev() {
                    base.push(part);
                }
                return Ok(base);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(name) = current.file_name() else {
                    return Err(error);
                };
                missing.push(name.to_owned());
                current = current.parent().ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    }
}

fn find_executable(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for entry in std::env::split_paths(&path_var) {
        let candidate = entry.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
pub fn signal_name(status: ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    let signal = status.signal()?;
    let name = match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        _ => return Some(format!("SIG{signal}")),
    };
    Some(name.into())
}
#[cfg(windows)]
pub fn signal_name(_: ExitStatus) -> Option<String> {
    None
}

#[cfg(all(test, not(windows)))]
#[path = "windows_sandbox/command_line.rs"]
mod windows_command_line_tests;

#[cfg(all(test, not(windows)))]
#[path = "windows_sandbox/mxc/policy.rs"]
mod windows_mxc_policy_tests;
