#[cfg(not(target_os = "macos"))]
use super::SandboxBackend;
use super::sandbox_policy::{
    ModelAMounts, ModelAPartitionInputs, SensitiveDenylist, compact_sensitive_denylist,
    partition_model_a_mounts, resolve_sandbox_grants, toolchain_roots,
};
use super::{
    HostPlatform, LaunchBoundary, PreparedProcess, ProcessSpec, ProcessSpecError, SandboxGrant,
    SandboxTemporary, SystemServices, TemporaryDirectory,
};
use std::path::Path;
#[cfg(not(target_os = "macos"))]
use std::time::{Duration, Instant};
use std::{ffi::OsString, path::PathBuf};
#[cfg(not(target_os = "macos"))]
use tokio_util::sync::CancellationToken;

#[cfg(not(target_os = "macos"))]
pub(super) const BWRAP_UNAVAILABLE: &str = "bubblewrap (bwrap) is not installed on the captured host PATH. Install bubblewrap, or turn the sandbox off in /settings > Command sandbox";

#[cfg(not(target_os = "macos"))]
pub(super) const BWRAP_PROBE_FAILED: &str = "bubblewrap (bwrap) is installed, but its sandbox readiness probe failed (user, mount, or /proc namespace setup was rejected by the host). Fix host bubblewrap permissions, or turn the sandbox off in /settings > Command sandbox";

#[cfg(not(target_os = "macos"))]
pub(super) const BWRAP_NETWORK_PROBE_FAILED: &str = "bubblewrap (bwrap) is installed, but network isolation (--unshare-net) failed its readiness probe on this host. Fix host network namespace permissions, enable network access, or turn the sandbox off in /settings > Command sandbox";

#[cfg(not(target_os = "macos"))]
pub(super) const BWRAP_PROBE_TIMED_OUT: &str = "bubblewrap (bwrap) is installed, but its sandbox readiness probe timed out. Fix host bubblewrap configuration, or turn the sandbox off in /settings > Command sandbox";

#[cfg(not(target_os = "macos"))]
pub(super) const BWRAP_PROBE_CANCELLED: &str =
    "bubblewrap (bwrap) readiness probe was cancelled before completion";

#[cfg(not(target_os = "macos"))]
const BWRAP_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

#[cfg(not(target_os = "macos"))]
const BWRAP_PROBE_POLL_INTERVAL: Duration = Duration::from_millis(5);

#[cfg(not(target_os = "macos"))]
const BWRAP_PROBE_SUCCESS_TTL: Duration = Duration::from_secs(30);

#[cfg(not(target_os = "macos"))]
const BWRAP_PROBE_RETRY_COOLDOWN: Duration = Duration::from_secs(5);

#[cfg(not(target_os = "macos"))]
const BWRAP_WATCH_INTERVAL: Duration = Duration::from_secs(2);

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct BwrapFingerprint {
    path: PathBuf,
    dev: u64,
    ino: u64,
    mtime_secs: i64,
    mtime_nsec: i64,
    ctime_secs: i64,
    ctime_nsec: i64,
    len: u64,
    mode: u32,
}

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeOutcome {
    Available,
    Failed,
    TimedOut,
    Cancelled,
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone)]
struct CachedProbe {
    fingerprint: BwrapFingerprint,
    outcome: ProbeOutcome,
    probed_at: Instant,
}

#[cfg(not(target_os = "macos"))]
pub(super) struct BwrapProbeCache {
    base: Option<CachedProbe>,
    no_network: Option<CachedProbe>,
    last_base_backend: Option<SandboxBackend>,
    last_no_network_backend: Option<SandboxBackend>,
    success_ttl: Duration,
    retry_cooldown: Duration,
    watch_interval: Duration,
}

#[cfg(not(target_os = "macos"))]
impl Default for BwrapProbeCache {
    fn default() -> Self {
        Self {
            base: None,
            no_network: None,
            last_base_backend: None,
            last_no_network_backend: None,
            success_ttl: BWRAP_PROBE_SUCCESS_TTL,
            retry_cooldown: BWRAP_PROBE_RETRY_COOLDOWN,
            watch_interval: BWRAP_WATCH_INTERVAL,
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl BwrapProbeCache {
    pub(super) fn invalidate(&mut self) {
        self.base = None;
        self.no_network = None;
    }

    pub(super) fn watch_interval(&self) -> Duration {
        self.watch_interval
    }

    #[cfg(any(test, feature = "testing"))]
    pub(super) fn set_probe_timing(
        &mut self,
        success_ttl: Duration,
        retry_cooldown: Duration,
        watch_interval: Duration,
    ) {
        self.success_ttl = success_ttl;
        self.retry_cooldown = retry_cooldown;
        self.watch_interval = watch_interval;
    }
}

#[cfg(not(target_os = "macos"))]
struct WslPaths<'a> {
    root: &'a Path,
    wsl_interop: &'a Path,
    wslg_distro: &'a Path,
}

#[cfg(not(target_os = "macos"))]
fn system_wsl_paths() -> WslPaths<'static> {
    WslPaths {
        root: Path::new("/"),
        wsl_interop: Path::new("/run/WSL"),
        wslg_distro: Path::new("/mnt/wslg/distro"),
    }
}

#[cfg(not(target_os = "macos"))]
fn find_bwrap(env: &[(OsString, OsString)]) -> Option<(PathBuf, BwrapFingerprint)> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    super::path_entries(env)
        .into_iter()
        .map(|path| path.join("bwrap"))
        .find_map(|path| {
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                return None;
            }
            let fingerprint = BwrapFingerprint {
                path: path.clone(),
                dev: meta.dev(),
                ino: meta.ino(),
                mtime_secs: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ctime_secs: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
                len: meta.len(),
                mode: meta.mode(),
            };
            Some((path, fingerprint))
        })
}

#[cfg(not(target_os = "macos"))]
pub(super) fn bubblewrap(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    find_bwrap(env).map(|(path, _)| path)
}

#[cfg(not(target_os = "macos"))]
fn model_a_base_args(network: bool) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--die-with-parent",
        "--cap-drop",
        "ALL",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if !network {
        args.push("--unshare-net".into());
    }
    args.extend(
        [
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
        ]
        .into_iter()
        .map(Into::into),
    );
    args
}

#[cfg(not(target_os = "macos"))]
fn probe_bwrap_args(network: bool) -> Vec<OsString> {
    let mut args = model_a_base_args(network);
    args.extend(["--", "/bin/sh", "-c", ""].into_iter().map(Into::into));
    args
}

#[cfg(not(target_os = "macos"))]
fn reap_probe_child(child: &mut std::process::Child, pid: u32) {
    if let Ok(pgid) = libc::pid_t::try_from(pid)
        && pgid > 0
    {
        // SAFETY: `pid` is the live unwaited probe child started in its own process group via `process_group(0)`.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(target_os = "macos"))]
fn run_bwrap_probe(
    executable: &Path,
    network: bool,
    cancel: Option<&CancellationToken>,
) -> ProbeOutcome {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return ProbeOutcome::Cancelled;
    }
    let mut command = Command::new(executable);
    command
        .args(probe_bwrap_args(network))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return ProbeOutcome::Failed,
    };
    let pid = child.id();
    let deadline = Instant::now() + BWRAP_PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    ProbeOutcome::Available
                } else {
                    ProbeOutcome::Failed
                };
            }
            Ok(None) => {}
            Err(_) => {
                reap_probe_child(&mut child, pid);
                return ProbeOutcome::Failed;
            }
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            reap_probe_child(&mut child, pid);
            return ProbeOutcome::Cancelled;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            reap_probe_child(&mut child, pid);
            return ProbeOutcome::TimedOut;
        }
        std::thread::sleep(remaining.min(BWRAP_PROBE_POLL_INTERVAL));
    }
}

#[cfg(not(target_os = "macos"))]
fn check_probe_slot(
    slot: &Option<CachedProbe>,
    fingerprint: &BwrapFingerprint,
    now: Instant,
    success_ttl: Duration,
    retry_cooldown: Duration,
) -> Option<ProbeOutcome> {
    let cached = slot.as_ref()?;
    if cached.fingerprint != *fingerprint {
        return None;
    }
    match cached.outcome {
        ProbeOutcome::Available => (now.saturating_duration_since(cached.probed_at) < success_ttl)
            .then_some(ProbeOutcome::Available),
        ProbeOutcome::Failed | ProbeOutcome::TimedOut => {
            (now.saturating_duration_since(cached.probed_at) < retry_cooldown)
                .then_some(cached.outcome)
        }
        ProbeOutcome::Cancelled => None,
    }
}

#[cfg(not(target_os = "macos"))]
fn backend_from_outcomes(base: ProbeOutcome, no_network: Option<ProbeOutcome>) -> SandboxBackend {
    match base {
        ProbeOutcome::Failed => SandboxBackend::Failed {
            reason: BWRAP_PROBE_FAILED,
        },
        ProbeOutcome::TimedOut => SandboxBackend::Failed {
            reason: BWRAP_PROBE_TIMED_OUT,
        },
        ProbeOutcome::Cancelled => SandboxBackend::Failed {
            reason: BWRAP_PROBE_CANCELLED,
        },
        ProbeOutcome::Available => match no_network {
            None | Some(ProbeOutcome::Available) => SandboxBackend::Available,
            Some(ProbeOutcome::Failed) => SandboxBackend::Failed {
                reason: BWRAP_NETWORK_PROBE_FAILED,
            },
            Some(ProbeOutcome::TimedOut) => SandboxBackend::Failed {
                reason: BWRAP_PROBE_TIMED_OUT,
            },
            Some(ProbeOutcome::Cancelled) => SandboxBackend::Failed {
                reason: BWRAP_PROBE_CANCELLED,
            },
        },
    }
}

#[cfg(not(target_os = "macos"))]
fn record_observed_backend(
    cache: &mut BwrapProbeCache,
    network: bool,
    backend: SandboxBackend,
) -> bool {
    let slot = if network {
        &mut cache.last_base_backend
    } else {
        &mut cache.last_no_network_backend
    };
    let changed = slot.is_some_and(|previous| previous != backend);
    *slot = Some(backend);
    changed
}

#[cfg(not(target_os = "macos"))]
pub(super) fn cached_sandbox_backend(
    env: &[(OsString, OsString)],
    cache: &std::sync::Mutex<BwrapProbeCache>,
    network: bool,
) -> Option<(SandboxBackend, bool)> {
    let Some((_, fingerprint)) = find_bwrap(env) else {
        let mut guard = cache.lock().unwrap();
        guard.base = None;
        guard.no_network = None;
        let unavailable = SandboxBackend::Unavailable {
            reason: BWRAP_UNAVAILABLE,
        };
        let base_changed = record_observed_backend(&mut guard, true, unavailable);
        let no_net_changed = guard
            .last_no_network_backend
            .is_some_and(|previous| previous != unavailable);
        if guard.last_no_network_backend.is_some() {
            guard.last_no_network_backend = Some(unavailable);
        }
        return Some((unavailable, base_changed || no_net_changed));
    };
    let now = Instant::now();
    let mut guard = cache.lock().unwrap();
    let success_ttl = guard.success_ttl;
    let retry_cooldown = guard.retry_cooldown;
    let base = check_probe_slot(&guard.base, &fingerprint, now, success_ttl, retry_cooldown)?;
    if network || base != ProbeOutcome::Available {
        let backend = backend_from_outcomes(base, None);
        let base_changed = record_observed_backend(&mut guard, true, backend);
        let net_changed = if network {
            false
        } else {
            record_observed_backend(&mut guard, false, backend)
        };
        return Some((backend, base_changed || net_changed));
    }
    let no_network = check_probe_slot(
        &guard.no_network,
        &fingerprint,
        now,
        success_ttl,
        retry_cooldown,
    )?;
    let base_changed = record_observed_backend(&mut guard, true, SandboxBackend::Available);
    let backend = backend_from_outcomes(base, Some(no_network));
    let net_changed = record_observed_backend(&mut guard, false, backend);
    Some((backend, base_changed || net_changed))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn probe_sandbox_backend(
    env: &[(OsString, OsString)],
    cache: &std::sync::Mutex<BwrapProbeCache>,
    network: bool,
    cancel: Option<&CancellationToken>,
) -> (SandboxBackend, bool) {
    let Some((executable, fingerprint)) = find_bwrap(env) else {
        let mut guard = cache.lock().unwrap();
        guard.base = None;
        guard.no_network = None;
        let unavailable = SandboxBackend::Unavailable {
            reason: BWRAP_UNAVAILABLE,
        };
        let base_changed = record_observed_backend(&mut guard, true, unavailable);
        let no_net_changed = guard
            .last_no_network_backend
            .is_some_and(|previous| previous != unavailable);
        if guard.last_no_network_backend.is_some() {
            guard.last_no_network_backend = Some(unavailable);
        }
        return (unavailable, base_changed || no_net_changed);
    };

    let cached_base = {
        let guard = cache.lock().unwrap();
        check_probe_slot(
            &guard.base,
            &fingerprint,
            Instant::now(),
            guard.success_ttl,
            guard.retry_cooldown,
        )
    };
    let base = match cached_base {
        Some(outcome) => outcome,
        None => {
            let outcome = run_bwrap_probe(&executable, true, cancel);
            if outcome == ProbeOutcome::Cancelled {
                return (backend_from_outcomes(outcome, None), false);
            }
            let mut guard = cache.lock().unwrap();
            if outcome != ProbeOutcome::Available
                || guard
                    .no_network
                    .as_ref()
                    .is_some_and(|entry| entry.fingerprint != fingerprint)
            {
                guard.no_network = None;
            }
            guard.base = Some(CachedProbe {
                fingerprint: fingerprint.clone(),
                outcome,
                probed_at: Instant::now(),
            });
            outcome
        }
    };

    let base_backend = backend_from_outcomes(base, None);
    if network || base != ProbeOutcome::Available {
        let mut guard = cache.lock().unwrap();
        let base_changed = record_observed_backend(&mut guard, true, base_backend);
        let net_changed = if network {
            false
        } else {
            record_observed_backend(&mut guard, false, base_backend)
        };
        return (base_backend, base_changed || net_changed);
    }

    let cached_no_network = {
        let guard = cache.lock().unwrap();
        check_probe_slot(
            &guard.no_network,
            &fingerprint,
            Instant::now(),
            guard.success_ttl,
            guard.retry_cooldown,
        )
    };
    let no_network = match cached_no_network {
        Some(outcome) => outcome,
        None => {
            let outcome = run_bwrap_probe(&executable, false, cancel);
            if outcome == ProbeOutcome::Cancelled {
                return (backend_from_outcomes(base, Some(outcome)), false);
            }
            let mut guard = cache.lock().unwrap();
            guard.no_network = Some(CachedProbe {
                fingerprint,
                outcome,
                probed_at: Instant::now(),
            });
            outcome
        }
    };

    let backend = backend_from_outcomes(base, Some(no_network));
    let mut guard = cache.lock().unwrap();
    let base_changed = record_observed_backend(&mut guard, true, base_backend);
    let net_changed = record_observed_backend(&mut guard, false, backend);
    (backend, base_changed || net_changed)
}

#[cfg(not(target_os = "macos"))]
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

#[cfg(not(target_os = "macos"))]
fn same_inode(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(left_meta), Ok(right_meta)) = (std::fs::metadata(left), std::fs::metadata(right))
    else {
        return false;
    };
    left_meta.dev() == right_meta.dev() && left_meta.ino() == right_meta.ino()
}

#[cfg(not(target_os = "macos"))]
fn is_duplicate_root(path: &Path, root: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(root_meta), Ok(path_meta)) = (std::fs::metadata(root), std::fs::symlink_metadata(path))
    else {
        return false;
    };
    path_meta.file_type().is_dir()
        && root_meta.is_dir()
        && path_meta.dev() == root_meta.dev()
        && path_meta.ino() == root_meta.ino()
}

#[cfg(not(target_os = "macos"))]
fn remap_wslg_path(path: &Path, wsl: &WslPaths<'_>) -> Result<PathBuf, String> {
    if wsl.wslg_distro == wsl.root {
        return Err(format!(
            "Isolation path under {} cannot be mapped outside the duplicate root mount",
            wsl.wslg_distro.display()
        ));
    }
    let mut remapped = path.to_path_buf();
    while let Ok(rel) = remapped.strip_prefix(wsl.wslg_distro) {
        let next = wsl.root.join(rel);
        remapped = next;
    }
    if remapped.starts_with(wsl.wslg_distro) || !same_inode(path, &remapped) {
        return Err(format!(
            "Isolation path under {} could not be canonicalized to host root: {}",
            wsl.wslg_distro.display(),
            path.display()
        ));
    }
    Ok(remapped)
}

#[cfg(not(target_os = "macos"))]
fn normalize_wsl_path(path: &Path, wsl: &WslPaths<'_>) -> Result<PathBuf, String> {
    let mask_interop = is_real_dir(wsl.wsl_interop);
    let mask_wslg = is_duplicate_root(wsl.wslg_distro, wsl.root);
    if !mask_interop && !mask_wslg {
        return Ok(path.to_path_buf());
    }
    let canonical = std::fs::canonicalize(path).ok();
    let normalized = if mask_wslg && path.starts_with(wsl.wslg_distro) {
        remap_wslg_path(path, wsl)?
    } else if mask_wslg
        && let Some(resolved) = canonical.as_deref()
        && resolved.starts_with(wsl.wslg_distro)
    {
        remap_wslg_path(resolved, wsl)?
    } else {
        path.to_path_buf()
    };
    if mask_interop
        && (normalized.starts_with(wsl.wsl_interop)
            || path.starts_with(wsl.wsl_interop)
            || canonical
                .as_deref()
                .is_some_and(|resolved| resolved.starts_with(wsl.wsl_interop)))
    {
        return Err(format!(
            "Isolation path cannot be under WSL interop directory {}: {}",
            wsl.wsl_interop.display(),
            path.display()
        ));
    }
    Ok(normalized)
}

#[cfg(not(target_os = "macos"))]
fn normalize_wsl_grants(grants: &[SandboxGrant], wsl: &WslPaths<'_>) -> Vec<SandboxGrant> {
    let mut normalized = Vec::with_capacity(grants.len());
    for grant in grants {
        let Ok(path) = normalize_wsl_path(Path::new(&grant.path), wsl) else {
            continue;
        };
        let Some(path) = path.to_str() else {
            continue;
        };
        normalized.push(SandboxGrant {
            path: path.to_owned(),
            kind: grant.kind,
            mode: grant.mode,
        });
    }
    normalized
}

pub(super) async fn roots(
    paths: Vec<PathBuf>,
    files: bool,
) -> Result<(Vec<(PathBuf, PathBuf)>, Vec<(PathBuf, PathBuf)>), String> {
    let mut directories = Vec::with_capacity(paths.len());
    let mut regular = Vec::new();
    for path in paths {
        if !path.is_absolute() {
            return Err(format!(
                "Isolation root must be absolute: {}",
                path.display()
            ));
        }
        let canonical = tokio::fs::canonicalize(&path)
            .await
            .map_err(|error| format!("Isolation root {}: {error}", path.display()))?;
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .map_err(|error| error.to_string())?;
        if metadata.is_dir() {
            directories.push((path, canonical));
        } else if files && metadata.is_file() {
            regular.push((path, canonical));
        } else if files {
            return Err(format!(
                "Read-only isolation root must be a directory or a regular file: {}",
                path.display()
            ));
        } else {
            return Err(format!(
                "Writable isolation root must be a directory: {}",
                path.display()
            ));
        }
    }
    directories.sort_by_key(|(path, _)| path.components().count());
    Ok((directories, regular))
}

async fn existing_roots(paths: &[PathBuf]) -> (Vec<(PathBuf, PathBuf)>, Vec<(PathBuf, PathBuf)>) {
    let mut directories = Vec::new();
    let mut regular = Vec::new();
    for path in paths {
        if !path.is_absolute() {
            continue;
        }
        let Ok(canonical) = tokio::fs::canonicalize(path).await else {
            continue;
        };
        let Ok(metadata) = tokio::fs::metadata(&canonical).await else {
            continue;
        };
        let entry = (path.clone(), canonical);
        if metadata.is_dir() {
            if !directories.contains(&entry) {
                directories.push(entry);
            }
        } else if metadata.is_file() && !regular.contains(&entry) {
            regular.push(entry);
        }
    }
    directories.sort_by_key(|(path, _)| path.components().count());
    (directories, regular)
}

impl HostPlatform {
    pub(super) async fn prepare_isolated_process(
        &self,
        mut spec: ProcessSpec,
        workspaces: &[PathBuf],
        output_dir: Option<&Path>,
        grants: &[SandboxGrant],
        temp_scope: Option<&str>,
    ) -> Result<PreparedProcess, ProcessSpecError> {
        let invalid = |reason| ProcessSpecError {
            code: "isolation_config_invalid",
            reason,
        };
        let settings = self.execution_settings().await?;
        if !settings.sandbox {
            return Ok(PreparedProcess::direct(spec));
        }
        match self
            .launch_boundary(&settings, Some(self.command_shutdown.child_token()))
            .await
        {
            LaunchBoundary::Workspace | LaunchBoundary::WriteOnlyWorkspace => {}
            LaunchBoundary::StrictWorkspace => {
                return self
                    .prepare_strict_isolated_process(
                        spec, workspaces, output_dir, &settings, temp_scope,
                    )
                    .await;
            }
            LaunchBoundary::Refused { reason, .. } => {
                if self.command_shutdown.is_cancelled() {
                    return Err(ProcessSpecError {
                        code: "cancelled",
                        reason: "Execution host closed".into(),
                    });
                }
                return Err(ProcessSpecError {
                    code: "isolation_unavailable",
                    reason: reason.into(),
                });
            }
            LaunchBoundary::Open => {
                spec.env.retain(|(name, value)| {
                    super::is_agent_allowed_env(name, value, &settings.env)
                });
                return Ok(PreparedProcess::direct(spec));
            }
        }

        #[cfg(not(target_os = "macos"))]
        let (workspaces_buf, output_dir_buf, grants_buf);
        #[cfg(not(target_os = "macos"))]
        let (workspaces, output_dir, grants) = {
            let wsl = system_wsl_paths();
            spec.cwd = normalize_wsl_path(&spec.cwd, &wsl).map_err(invalid)?;
            workspaces_buf = workspaces
                .iter()
                .map(|path| normalize_wsl_path(path, &wsl))
                .collect::<Result<Vec<_>, _>>()
                .map_err(invalid)?;
            output_dir_buf = output_dir
                .map(|dir| normalize_wsl_path(dir, &wsl))
                .transpose()
                .map_err(invalid)?;
            grants_buf = normalize_wsl_grants(grants, &wsl);
            (
                workspaces_buf.as_slice(),
                output_dir_buf.as_deref(),
                grants_buf.as_slice(),
            )
        };

        let (workspace_dirs, _) = roots(workspaces.to_vec(), false).await.map_err(invalid)?;
        let output_dirs = match output_dir {
            Some(dir) => {
                roots(vec![dir.to_path_buf()], false)
                    .await
                    .map_err(invalid)?
                    .0
            }
            None => Vec::new(),
        };
        let product_homes = super::protected_product_homes(self);
        let sensitive =
            compact_sensitive_denylist(self, &spec.env, &workspace_dirs, &product_homes).await;
        let resolved_grants = resolve_sandbox_grants(self, grants, cfg!(target_os = "macos")).await;
        let (toolchain_dirs, _) = existing_roots(&toolchain_roots(self)).await;

        let (destination, source, temporary, stubs) = match temp_scope {
            Some(scope) => {
                let session = self.session_temps.acquire(scope).await.map_err(|error| {
                    ProcessSpecError {
                        code: "isolation_unavailable",
                        reason: format!(
                            "Isolated temporary directory: {error}; turn the sandbox off in /settings > Command sandbox"
                        ),
                    }
                })?;
                #[cfg(target_os = "macos")]
                let source = session.path().to_path_buf();
                #[cfg(not(target_os = "macos"))]
                let source =
                    normalize_wsl_path(session.path(), &system_wsl_paths()).map_err(invalid)?;
                #[cfg(target_os = "macos")]
                let destination = source.clone();
                #[cfg(not(target_os = "macos"))]
                let destination = Path::new("/tmp").join(session.sandbox_name());
                #[cfg(target_os = "macos")]
                let stubs: Option<PathBuf> = None;
                #[cfg(not(target_os = "macos"))]
                let stubs = Some(
                    normalize_wsl_path(session.stubs(), &system_wsl_paths()).map_err(invalid)?,
                );
                (
                    destination,
                    source,
                    SandboxTemporary::Session(session),
                    stubs,
                )
            }
            None => {
                let name = format!("dim-isolated-{}", uuid::Uuid::new_v4().simple());
                let temporary = temporary_directory(&name, cfg!(not(target_os = "macos")))
                    .await
                    .map_err(|error| ProcessSpecError {
                        code: "isolation_unavailable",
                        reason: format!(
                            "Isolated temporary directory: {error}; turn the sandbox off in /settings > Command sandbox"
                        ),
                    })?;
                let source = temporary.path.clone();
                #[cfg(target_os = "macos")]
                let destination = source.clone();
                #[cfg(not(target_os = "macos"))]
                let destination = Path::new("/tmp").join(name);
                let stubs = temporary.stubs.clone();
                (
                    destination,
                    source,
                    SandboxTemporary::PerCommand(temporary),
                    stubs,
                )
            }
        };

        let mounts = partition_model_a_mounts(
            self,
            &product_homes,
            &sensitive,
            ModelAPartitionInputs {
                workspace_dirs,
                output_dirs,
                temp_entry: (destination.clone(), source),
                toolchain_dirs,
                resolved_grants,
            },
        );

        spec.env.retain(|(name, value)| {
            name != "TMPDIR" && super::is_agent_allowed_env(name, value, &settings.env)
        });
        spec.env
            .push(("TMPDIR".into(), destination.into_os_string()));
        let spec = prepare_model_a(
            self,
            spec,
            &sensitive,
            &mounts,
            settings.network,
            stubs.as_deref(),
        )?;
        Ok(PreparedProcess::with_temporary(spec, Some(temporary)))
    }

    async fn prepare_strict_isolated_process(
        &self,
        mut spec: ProcessSpec,
        workspaces: &[PathBuf],
        output_dir: Option<&Path>,
        settings: &crate::host_platform::execution_settings::Switches,
        temp_scope: Option<&str>,
    ) -> Result<PreparedProcess, ProcessSpecError> {
        let invalid = |reason| ProcessSpecError {
            code: "isolation_config_invalid",
            reason,
        };
        let mut read_only_paths = baseline_read_paths(self, &spec.env)
            .await
            .map_err(invalid)?;
        read_only_paths.extend(toolchain_roots(self));
        read_only_paths.sort();
        read_only_paths.dedup();
        #[cfg(target_os = "macos")]
        let default_files = git_configuration(super::ENVIRONMENT, &spec.env).await;
        #[cfg(not(target_os = "macos"))]
        let default_files = Vec::new();
        let (read_only, mut read_only_files) =
            roots(read_only_paths, true).await.map_err(invalid)?;
        let writable_paths: Vec<PathBuf> = workspaces
            .iter()
            .map(PathBuf::as_path)
            .chain(output_dir)
            .map(Path::to_path_buf)
            .collect();
        let (mut writable, _) = roots(writable_paths, false).await.map_err(invalid)?;
        validate_overlap(&read_only, &read_only_files, &writable).map_err(invalid)?;
        read_only_files.extend(default_files);
        let (destination, source, temporary) = match temp_scope {
            Some(scope) => {
                let session = self.session_temps.acquire(scope).await.map_err(|error| {
                    ProcessSpecError {
                        code: "isolation_unavailable",
                        reason: format!(
                            "Isolated temporary directory: {error}; turn the sandbox off in /settings > Command sandbox"
                        ),
                    }
                })?;
                let source = session.path().to_path_buf();
                #[cfg(target_os = "macos")]
                let destination = source.clone();
                #[cfg(not(target_os = "macos"))]
                let destination = Path::new("/").join(session.sandbox_name());
                (destination, source, SandboxTemporary::Session(session))
            }
            None => {
                let name = format!("dim-isolated-{}", uuid::Uuid::new_v4().simple());
                let temporary = temporary_directory(&name, false).await.map_err(|error| {
                    ProcessSpecError {
                        code: "isolation_unavailable",
                        reason: format!(
                            "Isolated temporary directory: {error}; turn the sandbox off in /settings > Command sandbox"
                        ),
                    }
                })?;
                let source = temporary.path.clone();
                #[cfg(target_os = "macos")]
                let destination = source.clone();
                #[cfg(not(target_os = "macos"))]
                let destination = Path::new("/").join(name);
                (destination, source, SandboxTemporary::PerCommand(temporary))
            }
        };
        writable.push((destination.clone(), source));
        spec.env.retain(|(name, value)| {
            name != "TMPDIR" && super::is_agent_allowed_env(name, value, &settings.env)
        });
        spec.env
            .push(("TMPDIR".into(), destination.into_os_string()));
        let spec = prepare(
            self,
            spec,
            &read_only,
            &read_only_files,
            &writable,
            settings.network,
            SystemServices::None,
        )?;
        Ok(PreparedProcess::with_temporary(spec, Some(temporary)))
    }
}

fn validate_overlap(
    read_only: &[(PathBuf, PathBuf)],
    read_only_files: &[(PathBuf, PathBuf)],
    writable: &[(PathBuf, PathBuf)],
) -> Result<(), String> {
    if read_only
        .iter()
        .chain(read_only_files)
        .any(|(read_path, read)| {
            writable.iter().any(|(write_path, write)| {
                read.starts_with(write) || read_path.starts_with(write_path)
            })
        })
    {
        return Err("A read-only isolation root cannot equal or be inside a writable root".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
async fn git_configuration(
    environment: &[&str],
    env: &[(OsString, OsString)],
) -> Vec<(PathBuf, PathBuf)> {
    let home = received(environment, env, "HOME");
    let config = received(environment, env, "XDG_CONFIG_HOME")
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    let mut files = Vec::new();
    for path in home
        .map(|home| home.join(".gitconfig"))
        .into_iter()
        .chain(config.into_iter().flat_map(|config| {
            ["config", "ignore", "attributes"].map(|name| config.join("git").join(name))
        }))
        .filter(|path| path.is_absolute())
    {
        if let Ok(canonical) = tokio::fs::canonicalize(&path).await
            && tokio::fs::metadata(&canonical)
                .await
                .is_ok_and(|metadata| metadata.is_file())
        {
            files.push((path, canonical));
        }
    }
    files
}

pub(super) async fn baseline_read_paths(
    platform: &HostPlatform,
    #[cfg_attr(
        not(target_os = "macos"),
        expect(
            unused_variables,
            reason = "only the macOS branch reads the environment"
        )
    )]
    env: &[(OsString, OsString)],
) -> Result<Vec<PathBuf>, String> {
    let mut installed = Vec::new();
    for path in &platform.platform_roots {
        match tokio::fs::metadata(path).await {
            Ok(_) => installed.push(path.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("System isolation root {}: {error}", path.display()));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let developer = received(super::ENVIRONMENT, env, "DEVELOPER_DIR")
            .unwrap_or_else(|| "/var/select/developer_dir".into());
        if developer.is_absolute()
            && tokio::fs::metadata(&developer)
                .await
                .is_ok_and(|metadata| metadata.is_dir())
        {
            installed.push(developer);
        }
    }
    Ok(installed)
}

#[cfg(target_os = "macos")]
fn received(environment: &[&str], env: &[(OsString, OsString)], name: &str) -> Option<PathBuf> {
    if !environment.contains(&name) {
        return None;
    }
    env.iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| PathBuf::from(value))
        .filter(|value| !value.as_os_str().is_empty())
}

async fn temporary_directory(name: &str, with_stubs: bool) -> std::io::Result<TemporaryDirectory> {
    use std::os::unix::fs::PermissionsExt;
    let parent = tokio::fs::canonicalize(std::env::temp_dir()).await?;
    let path = parent.join(name);
    tokio::fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .await?;
    let stubs = if with_stubs {
        let dir = parent.join(format!("dim-stubs-{}", uuid::Uuid::new_v4().simple()));
        tokio::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .await?;
        let stub_dir = dir.join("d");
        tokio::fs::DirBuilder::new()
            .mode(0o000)
            .create(&stub_dir)
            .await?;
        let stub_file = dir.join("f");
        tokio::fs::write(&stub_file, b"").await?;
        tokio::fs::set_permissions(&stub_file, std::fs::Permissions::from_mode(0o000)).await?;
        Some(dir)
    } else {
        None
    };
    Ok(TemporaryDirectory { path, stubs })
}

#[cfg(target_os = "macos")]
struct SeatbeltProfile {
    profile: String,
    args: Vec<OsString>,
    network: bool,
}

#[cfg(target_os = "macos")]
impl SeatbeltProfile {
    fn allow(
        &mut self,
        prefix: &str,
        index: usize,
        entry: &(PathBuf, PathBuf),
        write: bool,
        filter: &str,
    ) {
        let (destination, source) = entry;
        for (alias, path) in std::iter::once(source)
            .chain((destination != source).then_some(destination))
            .enumerate()
        {
            let name = format!("{prefix}_{index}_{alias}");
            let mut parameter = OsString::from(format!("{name}="));
            parameter.push(path);
            self.args.extend(["-D".into(), parameter]);
            self.profile.push_str(&format!(
                "(allow file-read-metadata (path-ancestors (param \"{name}\")))\
                 (allow file-read* {}({filter} (param \"{name}\")))",
                if write { "file-write* file-link " } else { "" }
            ));
            if self.network && filter == "subpath" {
                self.profile.push_str(&format!(
                    "(allow network-outbound (remote unix-socket (subpath (param \"{name}\"))))"
                ));
                if write {
                    self.profile.push_str(&format!(
                        "(allow network-bind network-inbound (local unix-socket (subpath (param \"{name}\"))))"
                    ));
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn prepare_model_a(
    _host: &HostPlatform,
    mut spec: ProcessSpec,
    sensitive: &SensitiveDenylist,
    mounts: &ModelAMounts,
    network: bool,
    _stubs: Option<&Path>,
) -> Result<ProcessSpec, ProcessSpecError> {
    let mut builder = SeatbeltProfile {
        profile: String::from(
            "(version 1)(deny default)(allow process*)(allow sysctl-read)\
             (allow signal (target same-sandbox))\
             (allow ipc-posix-sem)(allow ipc-posix-shm)\
             (allow pseudo-tty)\
             (allow sysctl-write \
             (sysctl-name \"kern.grade_cputype\") \
             (sysctl-name \"kern.tcsm_enable\") \
             (sysctl-name \"kern.wq_limit_cooperative_threads\"))\
             (allow mach-lookup \
             (global-name \"com.apple.system.opendirectoryd.libinfo\"))\
             (allow file-read*)\
             (allow file-write* (literal \"/dev/null\"))\
             (allow file-write-data \
             (literal \"/dev/zero\") \
             (literal \"/dev/tty\") \
             (literal \"/dev/stdout\") \
             (literal \"/dev/stderr\") \
             (literal \"/dev/dtracehelper\") \
             (subpath \"/dev/fd\"))\
             (allow file-ioctl (literal \"/dev/dtracehelper\"))\
             (allow file-read* file-write* file-ioctl (literal \"/dev/ptmx\"))\
             (allow file-read* file-write* file-ioctl \
             (require-all (regex #\"^/dev/ttys[0-9]+$\") \
             (extension \"com.apple.sandbox.pty\")))\
             (allow file-write* file-link (subpath \"/private/tmp\"))",
        ),
        args: Vec::new(),
        network,
    };
    for command in [
        libc::TIOCGETD,
        libc::TIOCGETA,
        libc::TIOCSETA,
        libc::TIOCSETAW,
        libc::TIOCSETAF,
        libc::TIOCGWINSZ,
        libc::TIOCSWINSZ,
        libc::TIOCGPGRP,
        libc::TIOCSPGRP,
    ] {
        builder.profile.push_str(&format!(
            "(allow file-ioctl (require-all (regex #\"^/dev/(ttys[0-9]+|tty)$\") (ioctl-command {command})))"
        ));
    }
    for (index, (entry, filter)) in mounts
        .outer_writable_dirs
        .iter()
        .map(|root| (root, "subpath"))
        .chain(
            mounts
                .outer_writable_files
                .iter()
                .map(|file| (file, "literal")),
        )
        .enumerate()
    {
        builder.allow("ROOT_OUTER", index, entry, true, filter);
    }
    for (index, (path, filter)) in sensitive
        .dirs
        .iter()
        .map(|path| (path, "subpath"))
        .chain(sensitive.files.iter().map(|path| (path, "literal")))
        .enumerate()
    {
        let name = format!("DENY_{index}");
        let mut parameter = OsString::from(format!("{name}="));
        parameter.push(path);
        builder.args.extend(["-D".into(), parameter]);
        builder.profile.push_str(&format!(
            "(deny file-read* file-write* file-link ({filter} (param \"{name}\")))"
        ));
    }
    for (index, (entry, write, filter)) in mounts
        .inner_read_only_dirs
        .iter()
        .map(|root| (root, false, "subpath"))
        .chain(
            mounts
                .inner_read_only_files
                .iter()
                .map(|file| (file, false, "literal")),
        )
        .chain(
            mounts
                .inner_writable_dirs
                .iter()
                .map(|root| (root, true, "subpath")),
        )
        .chain(
            mounts
                .inner_writable_files
                .iter()
                .map(|file| (file, true, "literal")),
        )
        .enumerate()
    {
        builder.allow("ROOT_INNER", index, entry, write, filter);
    }
    let mut deny_ancestors = std::collections::BTreeSet::new();
    for path in sensitive.dirs.iter().chain(&sensitive.files) {
        let mut current = path.parent();
        while let Some(ancestor) = current {
            if ancestor == Path::new("/") {
                break;
            }
            deny_ancestors.insert(ancestor);
            current = ancestor.parent();
        }
    }
    for (index, ancestor) in deny_ancestors.into_iter().enumerate() {
        let name = format!("DENY_ANCESTOR_{index}");
        let mut parameter = OsString::from(format!("{name}="));
        parameter.push(ancestor);
        builder.args.extend(["-D".into(), parameter]);
        builder.profile.push_str(&format!(
            "(deny file-write-unlink (literal (param \"{name}\")))"
        ));
    }
    builder
        .profile
        .push_str("(deny system-fcntl (fcntl-command 80 110))");
    if network {
        builder.profile.push_str(
            "(allow network* (local ip) (remote ip))\
             (allow file-read-metadata (literal \"/var\"))\
             (allow network-outbound (literal \"/private/var/run/mDNSResponder\"))\
             (allow user-preference-read)\
             (allow mach-lookup)\
             (deny mach-lookup \
             (global-name \"com.apple.SecurityServer\") \
             (global-name-regex #\"^com\\.apple\\.securityd\") \
             (global-name-regex #\"^com\\.apple\\.(pasteboard|pboard)\") \
             (global-name-regex #\"^com\\.apple\\.(siri|shortcuts)\") \
             (global-name \"com.apple.bsd.dirhelper\") \
             (global-name \"com.apple.system.opendirectoryd.membership\"))",
        );
    }
    builder.args.extend([
        "-p".into(),
        builder.profile.into(),
        spec.executable.into_os_string(),
    ]);
    builder.args.append(&mut spec.args);
    spec.executable = "/usr/bin/sandbox-exec".into();
    spec.args = builder.args;
    Ok(spec)
}

#[cfg(not(target_os = "macos"))]
fn prepare_model_a(
    host: &HostPlatform,
    spec: ProcessSpec,
    sensitive: &SensitiveDenylist,
    mounts: &ModelAMounts,
    network: bool,
    stubs: Option<&Path>,
) -> Result<ProcessSpec, ProcessSpecError> {
    prepare_model_a_with_wsl_paths(
        host,
        spec,
        sensitive,
        mounts,
        network,
        stubs,
        &system_wsl_paths(),
    )
}

#[cfg(not(target_os = "macos"))]
fn prepare_model_a_with_wsl_paths(
    host: &HostPlatform,
    mut spec: ProcessSpec,
    sensitive: &SensitiveDenylist,
    mounts: &ModelAMounts,
    network: bool,
    stubs: Option<&Path>,
    wsl: &WslPaths<'_>,
) -> Result<ProcessSpec, ProcessSpecError> {
    let executable = bubblewrap(&host.env).ok_or_else(|| ProcessSpecError {
        code: "isolation_unavailable",
        reason: BWRAP_UNAVAILABLE.into(),
    })?;
    let stubs = stubs.ok_or_else(|| ProcessSpecError {
        code: "isolation_unavailable",
        reason: "Isolated mask stubs unavailable".into(),
    })?;
    spec.cwd = normalize_wsl_path(&spec.cwd, wsl).map_err(|reason| ProcessSpecError {
        code: "isolation_config_invalid",
        reason,
    })?;
    let stub_dir = stubs.join("d");
    let stub_file = stubs.join("f");
    let mut args = model_a_base_args(network);

    args.extend(binds(&[], &[], &mounts.outer_writable_dirs));
    for (destination, source) in &mounts.outer_writable_files {
        args.extend([
            "--bind".into(),
            source.as_os_str().into(),
            destination.as_os_str().into(),
        ]);
    }

    let exempted: Vec<&Path> = mounts
        .inner_read_only_dirs
        .iter()
        .chain(&mounts.inner_read_only_files)
        .chain(&mounts.inner_writable_dirs)
        .chain(&mounts.inner_writable_files)
        .flat_map(|(dest, src)| [dest.as_path(), src.as_path()])
        .collect();

    let mut remount_ro_ancestors = Vec::new();
    for dir in &sensitive.dirs {
        let Ok(meta) = std::fs::metadata(dir) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        if exempted.contains(&dir.as_path()) {
            continue;
        }
        let has_descendant = exempted
            .iter()
            .any(|path| *path != dir.as_path() && path.starts_with(dir));
        if has_descendant {
            args.extend(["--tmpfs".into(), dir.as_os_str().into()]);
            remount_ro_ancestors.push(dir.clone());
        } else {
            args.extend([
                "--ro-bind".into(),
                stub_dir.as_os_str().into(),
                dir.as_os_str().into(),
            ]);
        }
    }
    for file in &sensitive.files {
        let Ok(meta) = std::fs::metadata(file) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if exempted.contains(&file.as_path()) {
            continue;
        }
        args.extend([
            "--ro-bind".into(),
            stub_file.as_os_str().into(),
            file.as_os_str().into(),
        ]);
    }

    args.extend(binds(
        &mounts.inner_read_only_dirs,
        &mounts.inner_read_only_files,
        &mounts.inner_writable_dirs,
    ));
    for (destination, source) in &mounts.inner_writable_files {
        args.extend([
            "--bind".into(),
            source.as_os_str().into(),
            destination.as_os_str().into(),
        ]);
    }
    if is_real_dir(wsl.wsl_interop) {
        args.extend([
            "--ro-bind".into(),
            stub_dir.as_os_str().into(),
            wsl.wsl_interop.as_os_str().into(),
        ]);
    }
    if is_duplicate_root(wsl.wslg_distro, wsl.root) {
        args.extend([
            "--ro-bind".into(),
            stub_dir.as_os_str().into(),
            wsl.wslg_distro.as_os_str().into(),
        ]);
    }
    for ancestor in remount_ro_ancestors {
        args.extend(["--remount-ro".into(), ancestor.into_os_string()]);
    }
    args.extend([
        "--chdir".into(),
        spec.cwd.as_os_str().into(),
        "--".into(),
        spec.executable.into_os_string(),
    ]);
    args.append(&mut spec.args);
    spec.executable = executable;
    spec.args = args;
    Ok(spec)
}

#[cfg(target_os = "macos")]
pub(super) fn prepare(
    _host: &HostPlatform,
    mut spec: ProcessSpec,
    read_only: &[(PathBuf, PathBuf)],
    read_only_files: &[(PathBuf, PathBuf)],
    writable: &[(PathBuf, PathBuf)],
    network: bool,
    services: SystemServices,
) -> Result<ProcessSpec, ProcessSpecError> {
    let mut profile = String::from(
        "(version 1)(deny default)(allow process*)(allow sysctl-read)\
         (allow file-read* (literal \"/\") (literal \"/dev/random\") (literal \"/dev/urandom\"))\
         (allow file-read* file-write* (literal \"/dev/null\"))",
    );
    for command in [
        libc::TIOCGETD,
        libc::TIOCGETA,
        libc::TIOCSETA,
        libc::TIOCSETAW,
        libc::TIOCSETAF,
        libc::TIOCGWINSZ,
        libc::TIOCSWINSZ,
        libc::TIOCGPGRP,
        libc::TIOCSPGRP,
    ] {
        profile.push_str(&format!(
            "(allow file-ioctl (require-all (regex #\"^/dev/(ttys[0-9]+|tty)$\") (ioctl-command {command})))"
        ));
    }
    let mut args: Vec<OsString> = Vec::new();
    for (index, ((destination, source), write, filter)) in read_only
        .iter()
        .map(|root| (root, false, "subpath"))
        .chain(read_only_files.iter().map(|file| (file, false, "literal")))
        .chain(writable.iter().map(|root| (root, true, "subpath")))
        .enumerate()
    {
        for (alias, path) in std::iter::once(source)
            .chain((destination != source).then_some(destination))
            .enumerate()
        {
            let name = format!("ROOT_{index}_{alias}");
            let mut parameter = OsString::from(format!("{name}="));
            parameter.push(path);
            args.extend(["-D".into(), parameter]);
            profile.push_str(&format!(
                "(allow file-read* {}({filter} (param \"{name}\")))\
                 (allow file-read-metadata (path-ancestors (param \"{name}\")))",
                if write { "file-write* " } else { "" }
            ));
            if write && services == SystemServices::OnDeviceRecognition {
                profile.push_str(&format!(
                    "(allow file-issue-extension (require-all (extension-class \
                     \"com.apple.app-sandbox.read\") (subpath (param \"{name}\"))))"
                ));
            }
            if network && filter == "subpath" {
                profile.push_str(&format!(
                    "(allow network-outbound (remote unix-socket (subpath (param \"{name}\"))))"
                ));
                if write {
                    profile.push_str(&format!(
                        "(allow network-bind network-inbound (local unix-socket (subpath (param \"{name}\"))))"
                    ));
                }
            }
        }
    }
    if services == SystemServices::OnDeviceRecognition {
        if let Some(directory) = spec.executable.parent() {
            let mut parameter = OsString::from("EXECUTABLE_DIR=");
            parameter.push(directory);
            args.extend(["-D".into(), parameter]);
            profile.push_str("(allow file-read-data (literal (param \"EXECUTABLE_DIR\")))");
        }
        profile.push_str(
            "(allow mach-lookup (global-name \"com.apple.appleneuralengine\"))\
             (allow iokit-open-user-client (iokit-user-client-class \"IOSurfaceRootUserClient\"))\
             (allow iokit-open-user-client (iokit-user-client-class \"H1xANELoadBalancerDirectPathClient\"))\
             (allow iokit-open-user-client (iokit-user-client-class \"AGXDeviceUserClient\"))",
        );
    }
    if network {
        profile.push_str(
            "(allow network* (local ip) (remote ip))\
             (allow file-read-metadata (literal \"/var\"))\
             (allow network-outbound (literal \"/private/var/run/mDNSResponder\"))",
        );
    }
    args.extend([
        "-p".into(),
        profile.into(),
        spec.executable.into_os_string(),
    ]);
    args.append(&mut spec.args);
    spec.executable = "/usr/bin/sandbox-exec".into();
    spec.args = args;
    Ok(spec)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn prepare(
    host: &HostPlatform,
    mut spec: ProcessSpec,
    read_only: &[(PathBuf, PathBuf)],
    read_only_files: &[(PathBuf, PathBuf)],
    writable: &[(PathBuf, PathBuf)],
    network: bool,
    _services: SystemServices,
) -> Result<ProcessSpec, ProcessSpecError> {
    let executable = bubblewrap(&host.env).ok_or_else(|| ProcessSpecError {
        code: "isolation_unavailable",
        reason: BWRAP_UNAVAILABLE.into(),
    })?;
    let mut args: Vec<OsString> = [
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--die-with-parent",
        "--cap-drop",
        "ALL",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if !network {
        args.push("--unshare-net".into());
    }
    args.extend(binds(read_only, read_only_files, writable));
    args.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--remount-ro".into(),
        "/".into(),
        "--chdir".into(),
        spec.cwd.as_os_str().into(),
        "--".into(),
        spec.executable.into_os_string(),
    ]);
    args.append(&mut spec.args);
    spec.executable = executable;
    spec.args = args;
    Ok(spec)
}

#[cfg(any(test, not(target_os = "macos")))]
fn binds(
    read_only: &[(PathBuf, PathBuf)],
    read_only_files: &[(PathBuf, PathBuf)],
    writable: &[(PathBuf, PathBuf)],
) -> Vec<OsString> {
    let mut args = Vec::new();
    for (flag, paths) in [
        ("--ro-bind", read_only),
        ("--ro-bind", read_only_files),
        ("--bind", writable),
    ] {
        for (destination, source) in paths {
            args.extend([
                flag.into(),
                source.as_os_str().into(),
                destination.as_os_str().into(),
            ]);
        }
    }
    args
}

#[cfg(test)]
#[tokio::test]
async fn bubblewrap_binds_file_roots_after_the_directories_that_contain_them() {
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(format!(
            "dim-isolation-binds-{}",
            uuid::Uuid::new_v4().simple()
        ));
    for directory in ["home/tools", "home/work", "dotfiles"] {
        std::fs::create_dir_all(base.join(directory)).unwrap();
    }
    for file in ["home/tools/config", "dotfiles/gitconfig"] {
        std::fs::write(base.join(file), "").unwrap();
    }
    std::os::unix::fs::symlink(
        base.join("dotfiles/gitconfig"),
        base.join("home/.gitconfig"),
    )
    .unwrap();
    let (read_only, read_only_files) = roots(
        ["home/tools/config", "home/tools", "home/.gitconfig", "home"]
            .map(|path| base.join(path))
            .into(),
        true,
    )
    .await
    .unwrap();
    let (writable, _) = roots(vec![base.join("home/work")], false).await.unwrap();
    let expected: Vec<OsString> = [
        ["--ro-bind", "home", "home"],
        ["--ro-bind", "home/tools", "home/tools"],
        ["--ro-bind", "home/tools/config", "home/tools/config"],
        ["--ro-bind", "dotfiles/gitconfig", "home/.gitconfig"],
        ["--bind", "home/work", "home/work"],
    ]
    .into_iter()
    .flat_map(|[flag, source, destination]| {
        [
            flag.into(),
            base.join(source).into_os_string(),
            base.join(destination).into_os_string(),
        ]
    })
    .collect();
    assert_eq!(binds(&read_only, &read_only_files, &writable), expected);
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn bubblewrap_unshares_the_network_only_when_the_switch_is_off() {
    use std::os::unix::fs::PermissionsExt;
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(format!(
            "dim-isolation-net-{}",
            uuid::Uuid::new_v4().simple()
        ));
    std::fs::create_dir_all(&base).unwrap();
    let bwrap = base.join("bwrap");
    std::fs::write(&bwrap, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut host = HostPlatform::current(super::ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    host.env = vec![(OsString::from("PATH"), base.clone().into_os_string())];
    let spec = || ProcessSpec {
        executable: "/bin/true".into(),
        args: Vec::new(),
        cwd: "/".into(),
        env: Vec::new(),
    };
    let isolated = prepare(&host, spec(), &[], &[], &[], false, SystemServices::None).unwrap();
    assert!(
        isolated
            .args
            .iter()
            .any(|arg| arg.to_str() == Some("--unshare-net"))
    );
    let networked = prepare(&host, spec(), &[], &[], &[], true, SystemServices::None).unwrap();
    assert!(
        !networked
            .args
            .iter()
            .any(|arg| arg.to_str() == Some("--unshare-net"))
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn wsl_masks_follow_writable_binds_and_precede_remount_ro_and_chdir() {
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(format!(
            "dim-isolation-wsl-order-{}",
            uuid::Uuid::new_v4().simple()
        ));
    let bin = base.join("bin");
    let fake_run = base.join("run");
    let fake_wsl = fake_run.join("WSL");
    let fake_mnt = base.join("mnt");
    let fake_wslg_distro = fake_mnt.join("wslg").join("distro");
    let sensitive_parent = base.join("home").join(".dimcode");
    let exempted_worktree = sensitive_parent.join("worktrees").join("t1");
    let work = base.join("work");
    for dir in [
        &bin,
        &fake_wsl,
        &fake_wslg_distro,
        &exempted_worktree,
        &work,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let bwrap = bin.join("bwrap");
    std::fs::write(&bwrap, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let temporary = temporary_directory(
        &format!("dim-wsl-order-tmp-{}", uuid::Uuid::new_v4().simple()),
        true,
    )
    .await
    .unwrap();
    let stubs = temporary.stubs.as_deref().unwrap();
    let stub_dir = stubs.join("d");
    let mut host = HostPlatform::current(super::ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    host.env = vec![(OsString::from("PATH"), bin.clone().into_os_string())];
    let sensitive = SensitiveDenylist {
        dirs: vec![sensitive_parent.clone()],
        files: Vec::new(),
    };
    let mounts = ModelAMounts {
        outer_writable_dirs: vec![
            (work.clone(), work.clone()),
            (fake_run.clone(), fake_run.clone()),
            (fake_mnt.clone(), fake_mnt.clone()),
        ],
        inner_writable_dirs: vec![(exempted_worktree.clone(), exempted_worktree.clone())],
        ..Default::default()
    };
    let wsl = WslPaths {
        root: &fake_wslg_distro,
        wsl_interop: &fake_wsl,
        wslg_distro: &fake_wslg_distro,
    };
    let spec = ProcessSpec {
        executable: "/bin/true".into(),
        args: Vec::new(),
        cwd: work.clone(),
        env: Vec::new(),
    };
    let prepared =
        prepare_model_a_with_wsl_paths(&host, spec, &sensitive, &mounts, true, Some(stubs), &wsl)
            .unwrap();

    let find_triple = |flag: &str, first: &Path, second: &Path| {
        prepared.args.windows(3).position(|window| {
            window[0] == OsStr::new(flag)
                && window[1] == first.as_os_str()
                && window[2] == second.as_os_str()
        })
    };
    let last_bind = prepared
        .args
        .iter()
        .rposition(|arg| arg == OsStr::new("--bind"))
        .expect("writable binds exist");
    let wsl_mask_pos =
        find_triple("--ro-bind", &stub_dir, &fake_wsl).expect("WSL interop mask missing");
    let wslg_mask_pos =
        find_triple("--ro-bind", &stub_dir, &fake_wslg_distro).expect("WSLg distro mask missing");
    let remount_ro_pos = prepared
        .args
        .iter()
        .position(|arg| arg == OsStr::new("--remount-ro"))
        .expect("--remount-ro missing");
    let chdir_pos = prepared
        .args
        .iter()
        .position(|arg| arg == OsStr::new("--chdir"))
        .expect("--chdir missing");

    assert!(wsl_mask_pos > last_bind, "args={:?}", prepared.args);
    assert!(wslg_mask_pos > last_bind, "args={:?}", prepared.args);
    assert!(wsl_mask_pos < remount_ro_pos, "args={:?}", prepared.args);
    assert!(wslg_mask_pos < remount_ro_pos, "args={:?}", prepared.args);
    assert!(remount_ro_pos < chdir_pos, "args={:?}", prepared.args);

    let unrelated_wsl = WslPaths {
        root: Path::new("/"),
        wsl_interop: &fake_wsl,
        wslg_distro: &fake_wslg_distro,
    };
    let unrelated = prepare_model_a_with_wsl_paths(
        &host,
        ProcessSpec {
            executable: "/bin/true".into(),
            args: Vec::new(),
            cwd: work.clone(),
            env: Vec::new(),
        },
        &sensitive,
        &mounts,
        true,
        Some(stubs),
        &unrelated_wsl,
    )
    .unwrap();
    assert!(
        unrelated.args.windows(3).any(|window| {
            window[0] == OsStr::new("--ro-bind")
                && window[1] == stub_dir.as_os_str()
                && window[2] == fake_wsl.as_os_str()
        }),
        "WSL interop should still be masked"
    );
    assert!(
        !unrelated.args.windows(3).any(|window| {
            window[0] == OsStr::new("--ro-bind")
                && window[1] == stub_dir.as_os_str()
                && window[2] == fake_wslg_distro.as_os_str()
        }),
        "unrelated directory with different (dev, ino) must not be masked"
    );

    let symlink_distro = base.join("symlink-distro");
    std::os::unix::fs::symlink(Path::new("/"), &symlink_distro).unwrap();
    assert!(!is_duplicate_root(&symlink_distro, Path::new("/")));
    assert!(is_duplicate_root(&fake_wslg_distro, &fake_wslg_distro));

    let interop_cwd_err = prepare_model_a_with_wsl_paths(
        &host,
        ProcessSpec {
            executable: "/bin/true".into(),
            args: Vec::new(),
            cwd: fake_wsl.clone(),
            env: Vec::new(),
        },
        &sensitive,
        &mounts,
        true,
        Some(stubs),
        &wsl,
    )
    .err()
    .expect("cwd under WSL interop must be rejected");
    assert_eq!(interop_cwd_err.code, "isolation_config_invalid");

    let unmappable_cwd_err = prepare_model_a_with_wsl_paths(
        &host,
        ProcessSpec {
            executable: "/bin/true".into(),
            args: Vec::new(),
            cwd: fake_wslg_distro.clone(),
            env: Vec::new(),
        },
        &sensitive,
        &mounts,
        true,
        Some(stubs),
        &wsl,
    )
    .err()
    .expect("unmappable cwd under masked WSLg distro must be rejected");
    assert_eq!(unmappable_cwd_err.code, "isolation_config_invalid");

    let hardlink_root = base.join("remap-root");
    let hardlink_distro = hardlink_root.join("mnt").join("wslg").join("distro");
    std::fs::create_dir_all(&hardlink_distro).unwrap();
    std::fs::write(hardlink_root.join("note.txt"), "same-inode").unwrap();
    std::fs::hard_link(
        hardlink_root.join("note.txt"),
        hardlink_distro.join("note.txt"),
    )
    .unwrap();
    let remap_paths = WslPaths {
        root: &hardlink_root,
        wsl_interop: &fake_wsl,
        wslg_distro: &hardlink_distro,
    };
    assert_eq!(
        remap_wslg_path(&hardlink_distro.join("note.txt"), &remap_paths).unwrap(),
        hardlink_root.join("note.txt")
    );
    std::fs::write(hardlink_distro.join("different.txt"), "different-inode").unwrap();
    std::fs::write(hardlink_root.join("different.txt"), "different-inode").unwrap();
    assert!(remap_wslg_path(&hardlink_distro.join("different.txt"), &remap_paths).is_err());

    drop(temporary);
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn wsl_real_bwrap_view_masks_interop_and_wslg_even_under_writable_parent_grants() {
    let host = HostPlatform::current(super::ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    if !matches!(host.sandbox_backend(), SandboxBackend::Available) {
        return;
    }
    let visible_temp = {
        let var_tmp = Path::new("/var/tmp");
        let sys_tmp = std::env::temp_dir();
        if var_tmp.is_dir()
            && std::fs::canonicalize(var_tmp).ok() != std::fs::canonicalize(&sys_tmp).ok()
        {
            var_tmp.to_path_buf()
        } else {
            sys_tmp
        }
    };
    let base = tokio::fs::canonicalize(visible_temp)
        .await
        .unwrap()
        .join(format!(
            "dim-isolation-wsl-live-{}",
            uuid::Uuid::new_v4().simple()
        ));
    let work = base.join("work");
    let fake_run = base.join("run");
    let fake_wsl = fake_run.join("WSL");
    let fake_mnt = base.join("mnt");
    let fake_wslg_distro = fake_mnt.join("wslg").join("distro");
    for dir in [&work, &fake_wsl, &fake_wslg_distro] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(fake_wsl.join("interop.sock"), "wsl-interop-sentinel").unwrap();
    std::fs::write(fake_wslg_distro.join("secret.txt"), "wslg-distro-sentinel").unwrap();

    let temporary = temporary_directory(
        &format!("dim-wsl-live-tmp-{}", uuid::Uuid::new_v4().simple()),
        true,
    )
    .await
    .unwrap();
    let stubs = temporary.stubs.as_deref().unwrap();
    let sensitive = SensitiveDenylist {
        dirs: Vec::new(),
        files: Vec::new(),
    };
    let mounts = ModelAMounts {
        outer_writable_dirs: vec![
            (work.clone(), work.clone()),
            (fake_run.clone(), fake_run.clone()),
            (fake_mnt.clone(), fake_mnt.clone()),
        ],
        ..Default::default()
    };

    let run_script = |wsl: &WslPaths<'_>, script: &str| {
        let prepared = prepare_model_a_with_wsl_paths(
            &host,
            ProcessSpec {
                executable: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                cwd: work.clone(),
                env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            },
            &sensitive,
            &mounts,
            true,
            Some(stubs),
            wsl,
        )
        .unwrap();
        let output = std::process::Command::new(&prepared.executable)
            .args(&prepared.args)
            .env_clear()
            .envs(prepared.env.iter().map(|(k, v)| (k, v)))
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let matching_wsl = WslPaths {
        root: &fake_wslg_distro,
        wsl_interop: &fake_wsl,
        wslg_distro: &fake_wslg_distro,
    };
    let script = format!(
        "printf ok > '{}/sibling.txt' && echo run-sibling=ok; \
         printf ok > '{}/sibling.txt' && echo mnt-sibling=ok; \
         cat '{}/interop.sock' >/dev/null 2>&1 && echo interop=open || echo interop=masked; \
         cat '{}/secret.txt' >/dev/null 2>&1 && echo distro=open || echo distro=masked",
        fake_run.display(),
        fake_mnt.display(),
        fake_wsl.display(),
        fake_wslg_distro.display(),
    );
    let (ok, stdout, stderr) = run_script(&matching_wsl, &script);
    assert!(ok, "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("run-sibling=ok"), "{stdout}");
    assert!(stdout.contains("mnt-sibling=ok"), "{stdout}");
    assert!(stdout.contains("interop=masked"), "{stdout}");
    assert!(stdout.contains("distro=masked"), "{stdout}");

    let unrelated_wsl = WslPaths {
        root: Path::new("/"),
        wsl_interop: &fake_wsl,
        wslg_distro: &fake_wslg_distro,
    };
    let (ok, stdout, stderr) = run_script(&unrelated_wsl, &script);
    assert!(ok, "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("interop=masked"), "{stdout}");
    assert!(stdout.contains("distro=open"), "{stdout}");

    drop(temporary);
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn bwrap_probe_success_expires_after_ttl_for_unchanged_binary() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let base = std::env::temp_dir().join(format!(
        "dim-isolation-ttl-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let allow_base = base.join("allow-base");
    let allow_net = base.join("allow-net");
    std::fs::write(&allow_base, "1").unwrap();
    std::fs::write(&allow_net, "1").unwrap();

    let bwrap = base.join("bwrap");
    std::fs::write(
        &bwrap,
        format!(
            "#!/bin/sh\nif [ ! -f '{}' ]; then\n  exit 1\nfi\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--unshare-net\" ] && [ ! -f '{}' ]; then\n    exit 1\n  fi\ndone\nexit 0\n",
            allow_base.display(),
            allow_net.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let before = std::fs::metadata(&bwrap).unwrap();
    let before_identity = (
        before.dev(),
        before.ino(),
        before.mtime(),
        before.mtime_nsec(),
        before.len(),
    );

    let env = vec![(OsString::from("PATH"), base.clone().into_os_string())];
    let cache = std::sync::Mutex::new(BwrapProbeCache::default());
    cache.lock().unwrap().set_probe_timing(
        Duration::from_millis(60),
        Duration::from_millis(60),
        Duration::from_millis(20),
    );

    assert_eq!(
        probe_sandbox_backend(&env, &cache, false, None),
        (SandboxBackend::Available, false)
    );

    std::fs::remove_file(&allow_net).unwrap();
    assert_eq!(
        cached_sandbox_backend(&env, &cache, false),
        Some((SandboxBackend::Available, false))
    );

    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(cached_sandbox_backend(&env, &cache, false), None);
    assert_eq!(
        probe_sandbox_backend(&env, &cache, false, None),
        (
            SandboxBackend::Failed {
                reason: BWRAP_NETWORK_PROBE_FAILED,
            },
            true
        )
    );

    std::fs::remove_file(&allow_base).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        probe_sandbox_backend(&env, &cache, true, None),
        (
            SandboxBackend::Failed {
                reason: BWRAP_PROBE_FAILED,
            },
            true
        )
    );

    let after = std::fs::metadata(&bwrap).unwrap();
    assert_eq!(
        (
            after.dev(),
            after.ino(),
            after.mtime(),
            after.mtime_nsec(),
            after.len(),
        ),
        before_identity
    );

    std::fs::write(&allow_base, "1").unwrap();
    std::fs::write(&allow_net, "1").unwrap();
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        probe_sandbox_backend(&env, &cache, false, None),
        (SandboxBackend::Available, true)
    );

    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn bwrap_probe_cancellation_reports_cancelled_and_preserves_cache() {
    use std::os::unix::fs::PermissionsExt;

    let base = std::env::temp_dir().join(format!(
        "dim-isolation-cancel-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let bwrap = base.join("bwrap");
    let write_bwrap = |script: &str| {
        let tmp = base.join(format!("bwrap-tmp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, script).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, &bwrap).unwrap();
    };
    write_bwrap("#!/bin/sh\nexit 0\n");

    let env = vec![(OsString::from("PATH"), base.clone().into_os_string())];
    let cache = std::sync::Mutex::new(BwrapProbeCache::default());
    assert_eq!(
        probe_sandbox_backend(&env, &cache, true, None),
        (SandboxBackend::Available, false)
    );

    write_bwrap("#!/bin/sh\nsleep 5\nexit 0\n");
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        trigger.cancel();
    });
    let (backend, changed) = probe_sandbox_backend(&env, &cache, true, Some(&cancel));
    canceller.join().unwrap();

    assert_eq!(
        backend,
        SandboxBackend::Failed {
            reason: BWRAP_PROBE_CANCELLED,
        }
    );
    assert_ne!(
        backend,
        SandboxBackend::Failed {
            reason: BWRAP_PROBE_TIMED_OUT,
        }
    );
    assert!(!changed);
    assert_eq!(cached_sandbox_backend(&env, &cache, true), None);

    write_bwrap("#!/bin/sh\nexit 0\n");
    assert_eq!(
        probe_sandbox_backend(&env, &cache, true, None),
        (SandboxBackend::Available, false)
    );

    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_allows_network_only_when_the_switch_is_on() {
    let host = HostPlatform::current(super::ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    let spec = || ProcessSpec {
        executable: "/bin/true".into(),
        args: Vec::new(),
        cwd: "/".into(),
        env: Vec::new(),
    };
    let isolated = prepare(&host, spec(), &[], &[], &[], false, SystemServices::None).unwrap();
    assert!(!isolated.args.iter().any(|arg| {
        arg.to_str()
            .is_some_and(|arg| arg.contains("(allow network*"))
    }));
    let networked = prepare(&host, spec(), &[], &[], &[], true, SystemServices::None).unwrap();
    assert!(networked.args.iter().any(|arg| {
        arg.to_str()
            .is_some_and(|arg| arg.contains("(allow network*"))
    }));
}

#[cfg(all(test, target_os = "macos"))]
fn profile_text(spec: &ProcessSpec) -> String {
    spec.args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_grants_on_device_recognition_services_only_when_asked() {
    let host = HostPlatform::current(super::ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    let spec = || ProcessSpec {
        executable: "/bin/true".into(),
        args: Vec::new(),
        cwd: "/".into(),
        env: Vec::new(),
    };
    let writable = vec![(PathBuf::from("/work"), PathBuf::from("/work"))];
    let open = prepare(
        &host,
        spec(),
        &[],
        &[],
        &writable,
        false,
        SystemServices::OnDeviceRecognition,
    )
    .unwrap();
    let text = profile_text(&open);
    for rule in [
        "(allow mach-lookup (global-name \"com.apple.appleneuralengine\"))",
        "(allow iokit-open-user-client (iokit-user-client-class \"IOSurfaceRootUserClient\"))",
        "(allow iokit-open-user-client (iokit-user-client-class \"H1xANELoadBalancerDirectPathClient\"))",
        "(allow iokit-open-user-client (iokit-user-client-class \"AGXDeviceUserClient\"))",
        "(allow file-read-data (literal (param \"EXECUTABLE_DIR\")))",
        "(allow file-issue-extension (require-all (extension-class \"com.apple.app-sandbox.read\") (subpath (param \"ROOT_0_0\"))))",
    ] {
        assert!(text.contains(rule), "missing rule: {rule}");
    }
    let closed = prepare(
        &host,
        spec(),
        &[],
        &[],
        &writable,
        false,
        SystemServices::None,
    )
    .unwrap();
    let text = profile_text(&closed);
    for rule in [
        "appleneuralengine",
        "iokit-open-user-client",
        "file-issue-extension",
        "EXECUTABLE_DIR",
    ] {
        assert!(
            !text.contains(rule),
            "rule present without the variant: {rule}"
        );
    }
}
