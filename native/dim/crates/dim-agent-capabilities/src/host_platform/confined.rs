use super::{HostPlatform, ProcessSpec, ProcessStderr, ProcessStdout, ProcessTree, env_var};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SystemServices {
    #[default]
    None,
    OnDeviceRecognition,
}

#[derive(Debug)]
pub struct Confinement {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub timeout: Duration,
    pub stdout_limit: usize,
    pub stderr_limit: usize,
    pub services: SystemServices,
}

#[derive(Debug)]
pub struct ConfinedSpec {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

#[derive(Debug)]
pub struct ConfinedOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub confined: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfinedStream {
    Stdout,
    Stderr,
}

#[derive(Debug)]
pub enum ConfinedError {
    InvalidPath { path: PathBuf, reason: String },
    Spawn(io::Error),
    Cleanup(io::Error),
    TimedOut,
    OutputLimit { stream: ConfinedStream },
    Cancelled,
}

impl std::fmt::Display for ConfinedStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        })
    }
}

impl std::fmt::Display for ConfinedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPath { path, reason } if path.as_os_str().is_empty() => {
                write!(f, "invalid confinement path: {reason}")
            }
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid confinement path {}: {reason}", path.display())
            }
            Self::Spawn(error) => write!(f, "the confined helper could not start: {error}"),
            Self::Cleanup(error) => {
                write!(
                    f,
                    "the confined helper's cleanup could not be confirmed: {error}"
                )
            }
            Self::TimedOut => f.write_str("the confined helper exceeded its timeout"),
            Self::OutputLimit { stream } => {
                write!(f, "the confined helper exceeded its {stream} limit")
            }
            Self::Cancelled => f.write_str("the confined helper was cancelled"),
        }
    }
}

impl std::error::Error for ConfinedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) | Self::Cleanup(error) => Some(error),
            _ => None,
        }
    }
}

impl HostPlatform {
    pub(super) async fn spawn_confined_process(
        &self,
        spec: ConfinedSpec,
        confinement: Confinement,
        cancel: CancellationToken,
    ) -> Result<ConfinedOutput, ConfinedError> {
        let (process, confined) = self.confined_spec(spec, &confinement, &cancel).await?;
        if cancel.is_cancelled() {
            return Err(ConfinedError::Cancelled);
        }
        let mut tree = self.spawn_tree(process).map_err(ConfinedError::Spawn)?;
        let stdout = tree.stdout();
        let stderr = tree.stderr();
        let outcome = {
            let collect = collect(&mut tree, stdout, stderr, &confinement);
            tokio::pin!(collect);
            tokio::select! {
                biased;
                outcome = &mut collect => outcome,
                _ = cancel.cancelled() => Outcome::Cancelled,
                _ = tokio::time::sleep(confinement.timeout) => Outcome::TimedOut,
            }
        };
        match outcome {
            Outcome::Exited {
                status,
                stdout,
                stderr,
            } => Ok(ConfinedOutput {
                status,
                stdout,
                stderr,
                confined,
            }),
            Outcome::CleanupFailed(error) => Err(ConfinedError::Cleanup(error)),
            Outcome::OutputLimit { stream } => {
                Err(killed(&mut tree, ConfinedError::OutputLimit { stream }).await)
            }
            Outcome::Failed(error) => Err(killed(&mut tree, ConfinedError::Spawn(error)).await),
            Outcome::TimedOut => Err(killed(&mut tree, ConfinedError::TimedOut).await),
            Outcome::Cancelled => Err(killed(&mut tree, ConfinedError::Cancelled).await),
        }
    }

    async fn confined_spec(
        &self,
        spec: ConfinedSpec,
        confinement: &Confinement,
        #[cfg_attr(
            not(all(unix, not(target_os = "macos"))),
            expect(
                unused_variables,
                reason = "only the Linux bubblewrap readiness probe observes cancellation"
            )
        )]
        cancel: &CancellationToken,
    ) -> Result<(ProcessSpec, bool), ConfinedError> {
        let Some(cwd) = confinement.write.first() else {
            return Err(ConfinedError::InvalidPath {
                path: PathBuf::new(),
                reason: "write needs at least one directory".into(),
            });
        };
        let cwd = cwd.clone();
        for path in &confinement.write {
            resolve(path, Kind::Directory).await?;
        }
        for path in &confinement.read {
            resolve(path, Kind::Any).await?;
        }
        resolve(&spec.executable, Kind::File).await?;
        let process = ProcessSpec {
            executable: spec.executable,
            args: spec.args,
            cwd,
            env: self.confined_environment(&spec.env),
        };

        #[cfg(unix)]
        {
            let mut read_paths = super::isolation::baseline_read_paths(self, &process.env)
                .await
                .map_err(|reason| ConfinedError::Spawn(io::Error::other(reason)))?;
            read_paths.extend(confinement.read.iter().cloned());
            read_paths.push(process.executable.clone());
            let (read_only, read_only_files) = super::isolation::roots(read_paths, true)
                .await
                .map_err(|reason| ConfinedError::Spawn(io::Error::other(reason)))?;
            let (writable, _) = super::isolation::roots(confinement.write.clone(), false)
                .await
                .map_err(|reason| ConfinedError::Spawn(io::Error::other(reason)))?;
            #[cfg(all(unix, not(target_os = "macos")))]
            let backend = {
                let backend = self
                    .sandbox_backend_for_network_async(false, Some(cancel.child_token()))
                    .await;
                if cancel.is_cancelled() {
                    return Err(ConfinedError::Cancelled);
                }
                matches!(backend, super::SandboxBackend::Available)
            };
            #[cfg(target_os = "macos")]
            let backend = true;
            if !backend {
                return Ok((process, false));
            }
            let prepared = super::isolation::prepare(
                self,
                process,
                &read_only,
                &read_only_files,
                &writable,
                false,
                confinement.services,
            )
            .map_err(|error| ConfinedError::Spawn(io::Error::other(error.reason)))?;
            Ok((prepared, true))
        }
        #[cfg(windows)]
        Ok((process, false))
    }

    fn confined_environment(&self, extra: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = Vec::new();
        for name in super::ENVIRONMENT {
            if let Some(value) = env_var(&self.env, name)
                && super::is_default_allowed_env(OsStr::new(name), value)
            {
                env.push((OsString::from(*name), value.to_os_string()));
            }
        }
        for (name, value) in extra {
            match env
                .iter_mut()
                .find(|(existing, _)| same_name(existing, name))
            {
                Some((_, current)) => *current = value.clone(),
                None => env.push((name.clone(), value.clone())),
            }
        }
        env
    }
}

fn same_name(left: &OsStr, right: &OsStr) -> bool {
    if cfg!(windows) {
        left.to_str()
            .zip(right.to_str())
            .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
    } else {
        left == right
    }
}

#[derive(Clone, Copy)]
enum Kind {
    File,
    Directory,
    Any,
}

async fn resolve(path: &Path, kind: Kind) -> Result<(), ConfinedError> {
    let invalid = |reason: String| ConfinedError::InvalidPath {
        path: path.to_owned(),
        reason,
    };
    if !path.is_absolute() {
        return Err(invalid("must be absolute".into()));
    }
    let canonical = tokio::fs::canonicalize(path)
        .await
        .map_err(|error| invalid(error.to_string()))?;
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|error| invalid(error.to_string()))?;
    let matches = match kind {
        Kind::File => metadata.is_file(),
        Kind::Directory => metadata.is_dir(),
        Kind::Any => metadata.is_file() || metadata.is_dir(),
    };
    if !matches {
        return Err(invalid(
            match kind {
                Kind::File => "must be a file",
                Kind::Directory => "must be a directory",
                Kind::Any => "must be a file or a directory",
            }
            .into(),
        ));
    }
    Ok(())
}

enum Outcome {
    Exited {
        status: ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    CleanupFailed(io::Error),
    OutputLimit {
        stream: ConfinedStream,
    },
    Failed(io::Error),
    TimedOut,
    Cancelled,
}

async fn killed(tree: &mut ProcessTree, error: ConfinedError) -> ConfinedError {
    if let Err(failure) = tree.terminate().await {
        tracing::warn!(%failure, "confined helper termination failed");
    }
    error
}

const DRAIN_GRACE: Duration = Duration::from_secs(1);

const READ_CHUNK_BYTES: usize = 16 * 1024;

enum Event {
    Exited(io::Result<ExitStatus>),
    Stdout(io::Result<usize>),
    Stderr(io::Result<usize>),
    Drained,
}

async fn collect(
    tree: &mut ProcessTree,
    mut stdout_pipe: ProcessStdout,
    mut stderr_pipe: ProcessStderr,
    confinement: &Confinement,
) -> Outcome {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut stdout_chunk = [0u8; READ_CHUNK_BYTES];
    let mut stderr_chunk = [0u8; READ_CHUNK_BYTES];
    let mut status = None;
    let mut drain = None;
    loop {
        let event = tokio::select! {
            exited = tree.wait(), if status.is_none() => Event::Exited(exited),
            read = stdout_pipe.read(&mut stdout_chunk), if stdout_open => Event::Stdout(read),
            read = stderr_pipe.read(&mut stderr_chunk), if stderr_open => Event::Stderr(read),
            _ = tokio::time::sleep_until(
                drain.unwrap_or_else(|| tokio::time::Instant::now() + DRAIN_GRACE),
            ), if drain.is_some() => Event::Drained,
        };
        match event {
            Event::Exited(Ok(exited)) => status = Some(exited),
            Event::Exited(Err(error)) => return Outcome::Failed(error),
            Event::Stdout(Ok(0)) => stdout_open = false,
            Event::Stdout(Ok(count)) => {
                stdout.extend_from_slice(&stdout_chunk[..count]);
                if stdout.len() > confinement.stdout_limit {
                    return Outcome::OutputLimit {
                        stream: ConfinedStream::Stdout,
                    };
                }
            }
            Event::Stderr(Ok(0)) => stderr_open = false,
            Event::Stderr(Ok(count)) => {
                stderr.extend_from_slice(&stderr_chunk[..count]);
                if stderr.len() > confinement.stderr_limit {
                    return Outcome::OutputLimit {
                        stream: ConfinedStream::Stderr,
                    };
                }
            }
            Event::Stdout(Err(error)) | Event::Stderr(Err(error)) => return Outcome::Failed(error),
            Event::Drained => {
                return Outcome::Exited {
                    status: status.expect("the root exited before the drain bound"),
                    stdout,
                    stderr,
                };
            }
        }
        if status.is_some() && drain.is_none() {
            if let Err(error) = tree.terminate().await {
                tracing::warn!(%error, "confined helper termination failed");
                return Outcome::CleanupFailed(error);
            }
            if stdout_open || stderr_open {
                drain = Some(tokio::time::Instant::now() + DRAIN_GRACE);
            }
        }
        if let Some(exited) = status
            && !stdout_open
            && !stderr_open
        {
            return Outcome::Exited {
                status: exited,
                stdout,
                stderr,
            };
        }
    }
}

#[cfg(feature = "testing")]
pub async fn confined_for_test(
    platform: &HostPlatform,
    spec: ConfinedSpec,
    confinement: Confinement,
    cancel: CancellationToken,
) -> Result<ConfinedOutput, ConfinedError> {
    platform
        .spawn_confined_process(spec, confinement, cancel)
        .await
}
