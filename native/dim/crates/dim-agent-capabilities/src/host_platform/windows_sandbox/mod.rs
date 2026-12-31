pub(crate) mod command_line;
pub(crate) mod mxc;
pub(crate) mod write_restricted;

use super::sandbox_policy::{
    ModelAPartitionInputs, compact_sensitive_denylist, partition_model_a_mounts, push_unique,
    resolve_sandbox_grants, toolchain_roots,
};
pub(crate) use super::sandbox_policy::{normalize_path_key, strip_verbatim_prefix};
use super::{
    HostPlatform, ProcessSpec, ProcessSpecError, ProcessTree, SandboxBackend, SandboxGrant,
    SandboxTemporary, SpawnStdin, TemporaryDirectory, env_var,
};
#[cfg(feature = "pty")]
use super::{PtyProcessTree, PtySize};
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

#[cfg(feature = "pty")]
pub(crate) use write_restricted::process::SandboxedConPty;
pub(crate) use write_restricted::process::SandboxedProcess;

pub(crate) const WINDOWS_WRITE_RESTRICTED_REASON: &str = "Legacy Windows write-only sandbox is active; sensitive-read masking and kernel network-off require Windows 11 container isolation";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsBackend {
    Mxc,
    WriteRestricted,
    Unavailable(&'static str),
}

pub(crate) struct WindowsSandboxPlan {
    pub(crate) strict: bool,
    pub(crate) network: bool,
    pub(crate) writable_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) writable_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) read_only_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) read_only_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) denied_dirs: Vec<PathBuf>,
    pub(crate) denied_files: Vec<PathBuf>,
    pub(crate) inner_read_only_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) inner_read_only_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) inner_writable_dirs: Vec<(PathBuf, PathBuf)>,
    pub(crate) inner_writable_files: Vec<(PathBuf, PathBuf)>,
    pub(crate) temp_dir: PathBuf,
    pub(crate) temp_capability_sid: Option<String>,
    pub(crate) product_home: PathBuf,
    pub(crate) product_homes: Vec<PathBuf>,
}

pub(crate) struct WindowsSandboxLaunch {
    pub(crate) backend: WindowsBackend,
    pub(crate) plan: WindowsSandboxPlan,
}

pub(crate) fn probe_backend() -> WindowsBackend {
    match mxc::probe_host() {
        WindowsBackend::Mxc => WindowsBackend::Mxc,
        WindowsBackend::WriteRestricted => WindowsBackend::WriteRestricted,
        WindowsBackend::Unavailable(_) => write_restricted::probe_host(),
    }
}

pub(crate) fn maybe_run_helper() {
    mxc::maybe_run_helper();
}

pub(crate) fn pipe_reader_stream(mut reader: Box<dyn Read + Send>) -> DuplexStream {
    let (mut writer, stream) = tokio::io::duplex(64 * 1024);
    let handle = tokio::runtime::Handle::current();
    let _ = std::thread::Builder::new()
        .name("dim-win-pipe-r".into())
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        if handle.block_on(writer.write_all(&buffer[..count])).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = handle.block_on(writer.shutdown());
        });
    stream
}

pub(crate) fn pipe_writer_stream(mut writer: Box<dyn Write + Send>) -> DuplexStream {
    let (stream, mut reader) = tokio::io::duplex(64 * 1024);
    let handle = tokio::runtime::Handle::current();
    let _ = std::thread::Builder::new()
        .name("dim-win-pipe-w".into())
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match handle.block_on(reader.read(&mut buffer)) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        if writer.write_all(&buffer[..count]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = writer.flush();
        });
    stream
}

pub(crate) fn sandbox_backend(backend: WindowsBackend) -> SandboxBackend {
    match backend {
        WindowsBackend::Mxc => SandboxBackend::Available,
        WindowsBackend::WriteRestricted => SandboxBackend::WriteOnly {
            reason: WINDOWS_WRITE_RESTRICTED_REASON,
        },
        WindowsBackend::Unavailable(reason) => SandboxBackend::Unavailable { reason },
    }
}

pub(crate) fn product_home_dir(platform: &HostPlatform) -> PathBuf {
    if let Some(home) = &platform.product_home {
        return home.clone();
    }
    if let Some(dimcode_home) = env_var(&platform.env, "DIMCODE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return dimcode_home;
    }
    platform.home.join(".dimcode")
}

async fn resolve_directory_roots(paths: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let mut directories = Vec::with_capacity(paths.len());
    for path in paths {
        if !path.is_absolute() {
            return Err(format!(
                "Isolation root must be absolute: {}",
                path.display()
            ));
        }
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|error| format!("Isolation root {}: {error}", path.display()))?;
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .map_err(|error| error.to_string())?;
        if !metadata.is_dir() {
            return Err(format!(
                "Writable isolation root must be a directory: {}",
                path.display()
            ));
        }
        let clean = strip_verbatim_prefix(&canonical);
        push_unique(&mut directories, (strip_verbatim_prefix(path), clean));
    }
    directories.sort_by_key(|(path, _)| path.components().count());
    Ok(directories)
}

async fn existing_roots(paths: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    let mut directories = Vec::new();
    for path in paths {
        if !path.is_absolute() {
            continue;
        }
        let Ok(canonical) = tokio::fs::canonicalize(path).await else {
            continue;
        };
        if tokio::fs::metadata(&canonical)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            push_unique(
                &mut directories,
                (
                    strip_verbatim_prefix(path),
                    strip_verbatim_prefix(&canonical),
                ),
            );
        }
    }
    directories.sort_by_key(|(path, _)| path.components().count());
    directories
}

async fn temporary_directory(name: &str) -> io::Result<TemporaryDirectory> {
    let parent = strip_verbatim_prefix(&tokio::fs::canonicalize(std::env::temp_dir()).await?);
    let path = parent.join(name);
    tokio::fs::create_dir(&path).await?;
    Ok(TemporaryDirectory { path, stubs: None })
}

#[allow(
    clippy::too_many_arguments,
    reason = "explicit sandbox plan inputs avoid a single-use parameter struct"
)]
pub(crate) async fn prepare_plan(
    platform: &HostPlatform,
    mut spec: ProcessSpec,
    workspaces: &[PathBuf],
    output_dir: Option<&Path>,
    grants: &[SandboxGrant],
    settings: &crate::host_platform::execution_settings::Switches,
    backend: WindowsBackend,
    temp_scope: Option<&str>,
) -> Result<(ProcessSpec, SandboxTemporary, WindowsSandboxLaunch), ProcessSpecError> {
    let invalid = |reason| ProcessSpecError {
        code: "isolation_config_invalid",
        reason,
    };
    let workspace_dirs = resolve_directory_roots(workspaces).await.map_err(invalid)?;
    let output_dirs = match output_dir {
        Some(dir) => resolve_directory_roots(&[dir.to_path_buf()])
            .await
            .map_err(invalid)?,
        None => Vec::new(),
    };
    let product_homes: Vec<PathBuf> = super::protected_product_homes(platform)
        .into_iter()
        .map(|home| strip_verbatim_prefix(&home))
        .collect();
    let toolchain_dirs = existing_roots(&toolchain_roots(platform)).await;
    let strict = platform.has_strict_boundary();

    let (temp_dir, temp_capability_sid, temporary) = match temp_scope {
        Some(scope) => {
            let session = platform
                .session_temps
                .acquire(scope)
                .await
                .map_err(|error| ProcessSpecError {
                    code: "isolation_unavailable",
                    reason: format!(
                        "Isolated temporary directory: {error}; turn the sandbox off in /settings > Command sandbox"
                    ),
                })?;
            let path = session.path().to_path_buf();
            let sid = session.capability_sid().to_owned();
            (path, Some(sid), SandboxTemporary::Session(session))
        }
        None => {
            let name = format!("dim-isolated-{}", uuid::Uuid::new_v4().simple());
            let temporary = temporary_directory(&name).await.map_err(|error| ProcessSpecError {
                code: "isolation_unavailable",
                reason: format!(
                    "Isolated temporary directory: {error}; turn the sandbox off in /settings > Command sandbox"
                ),
            })?;
            let path = temporary.path.clone();
            (path, None, SandboxTemporary::PerCommand(temporary))
        }
    };

    let mut writable_dirs = Vec::new();
    let mut writable_files = Vec::new();
    let mut read_only_dirs = Vec::new();
    let mut denied_dirs = Vec::new();
    let mut denied_files = Vec::new();
    let mut inner_read_only_dirs = Vec::new();
    let mut inner_read_only_files = Vec::new();
    let mut inner_writable_dirs = Vec::new();
    let mut inner_writable_files = Vec::new();

    if strict {
        for entry in workspace_dirs {
            push_unique(&mut writable_dirs, entry);
        }
        for entry in output_dirs {
            push_unique(&mut writable_dirs, entry);
        }
        push_unique(&mut writable_dirs, (temp_dir.clone(), temp_dir.clone()));
        for entry in toolchain_dirs {
            push_unique(&mut read_only_dirs, entry);
        }
        writable_dirs.sort_by_key(|(path, _)| path.components().count());
        read_only_dirs.sort_by_key(|(path, _)| path.components().count());
    } else {
        let sensitive =
            compact_sensitive_denylist(platform, &spec.env, &workspace_dirs, &product_homes).await;
        let resolved_grants =
            resolve_sandbox_grants(platform, grants, backend == WindowsBackend::Mxc).await;
        let mounts = partition_model_a_mounts(
            platform,
            &product_homes,
            &sensitive,
            ModelAPartitionInputs {
                workspace_dirs,
                output_dirs,
                temp_entry: (temp_dir.clone(), temp_dir.clone()),
                toolchain_dirs,
                resolved_grants,
            },
        );
        writable_dirs = mounts.outer_writable_dirs;
        writable_files = mounts.outer_writable_files;
        inner_read_only_dirs = mounts.inner_read_only_dirs;
        inner_read_only_files = mounts.inner_read_only_files;
        inner_writable_dirs = mounts.inner_writable_dirs;
        inner_writable_files = mounts.inner_writable_files;
        denied_dirs = sensitive.dirs;
        denied_files = sensitive.files;
    }

    spec.env.retain(|(name, value)| {
        !super::env_name_eq(name, "TEMP")
            && !super::env_name_eq(name, "TMP")
            && !super::env_name_eq(name, "TMPDIR")
            && super::is_agent_allowed_env(name, value, &settings.env)
    });
    for key in ["TEMP", "TMP", "TMPDIR"] {
        spec.env
            .push((key.into(), temp_dir.clone().into_os_string()));
    }

    let product_home = strip_verbatim_prefix(&product_home_dir(platform));
    let plan = WindowsSandboxPlan {
        strict,
        network: settings.network,
        writable_dirs,
        writable_files,
        read_only_dirs,
        read_only_files: Vec::new(),
        denied_dirs,
        denied_files,
        inner_read_only_dirs,
        inner_read_only_files,
        inner_writable_dirs,
        inner_writable_files,
        temp_dir,
        temp_capability_sid,
        product_home,
        product_homes,
    };
    Ok((spec, temporary, WindowsSandboxLaunch { backend, plan }))
}

pub(crate) fn spawn_tree(
    spec: ProcessSpec,
    launch: WindowsSandboxLaunch,
    stdin: SpawnStdin,
) -> io::Result<ProcessTree> {
    match launch.backend {
        WindowsBackend::Mxc => mxc::spawn_tree(spec, &launch.plan, stdin),
        WindowsBackend::WriteRestricted => write_restricted::spawn_tree(spec, launch.plan, stdin),
        WindowsBackend::Unavailable(reason) => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, reason))
        }
    }
}

#[cfg(feature = "pty")]
pub(crate) fn spawn_pty(
    spec: ProcessSpec,
    launch: WindowsSandboxLaunch,
    size: PtySize,
    helper_exe: Option<&Path>,
) -> io::Result<PtyProcessTree> {
    match launch.backend {
        WindowsBackend::Mxc => mxc::spawn_pty(spec, &launch.plan, size, helper_exe),
        WindowsBackend::WriteRestricted => write_restricted::spawn_pty(spec, launch.plan, size),
        WindowsBackend::Unavailable(reason) => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, reason))
        }
    }
}
