use super::*;
use std::path::{Path, PathBuf};

impl Default for HostFacts {
    fn default() -> Self {
        Self {
            home: PathBuf::from("/tmp/dim-home"),
            os: Os::CURRENT,
            arch: "x64".into(),
            timezone: None,
            env: Vec::new(),
            platform_roots: Vec::new(),
            shell: ShellStatus::Unavailable {
                code: "no_shell",
                reason: "no shell in this fixture".into(),
            },
            execution: None,
            toolchain: None,
        }
    }
}

pub fn platform(home: impl Into<PathBuf>) -> HostPlatform {
    platform_with(HostFacts::default().with_home(home))
}

pub fn platform_with(facts: HostFacts) -> HostPlatform {
    HostPlatform::from_facts(facts).expect("the fixture facts name a home")
}

pub fn with_strict_boundary(mut platform: HostPlatform) -> HostPlatform {
    platform.strict_boundary = true;
    platform
}

pub fn with_product_home(mut platform: HostPlatform, home: impl Into<PathBuf>) -> HostPlatform {
    platform.product_home = Some(home.into());
    platform
}

pub fn with_sandbox_backend(mut platform: HostPlatform, backend: SandboxBackend) -> HostPlatform {
    platform.backend_override = Some(backend);
    platform
}

pub fn take_revoked_write_roots(platform: &HostPlatform) -> Vec<PathBuf> {
    std::mem::take(&mut *platform.revoked_write_roots.lock().unwrap())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn with_bwrap_probe_timing(
    platform: HostPlatform,
    success_ttl: Duration,
    retry_cooldown: Duration,
    watch_interval: Duration,
) -> HostPlatform {
    platform.bwrap_probe.lock().unwrap().set_probe_timing(
        success_ttl,
        retry_cooldown,
        watch_interval,
    );
    platform
}

#[cfg(windows)]
pub fn with_windows_mxc(platform: HostPlatform) -> HostPlatform {
    let cell = Arc::new(std::sync::OnceLock::new());
    let _ = cell.set(super::windows_sandbox::WindowsBackend::Mxc);
    HostPlatform {
        windows_backend: cell,
        ..platform
    }
}

#[cfg(windows)]
pub fn with_windows_sandbox_helper(mut platform: HostPlatform, helper: PathBuf) -> HostPlatform {
    platform.windows_sandbox_helper = Some(helper);
    platform
}

#[cfg(windows)]
pub fn with_protected_files(mut platform: HostPlatform, files: Vec<PathBuf>) -> HostPlatform {
    platform.protected_files = files;
    platform
}

#[cfg(windows)]
pub fn probe_mxc_kernel_api() -> bool {
    super::windows_sandbox::mxc::probe_psec_api().is_ok()
}

#[cfg(windows)]
pub fn probe_mxc_host_unavailable_reason() -> Option<&'static str> {
    match super::windows_sandbox::mxc::probe_host() {
        super::windows_sandbox::WindowsBackend::Unavailable(reason) => Some(reason),
        _ => None,
    }
}

#[cfg(windows)]
pub fn has_interactive_window_station() -> bool {
    super::windows_sandbox::mxc::has_interactive_window_station()
}

#[cfg(windows)]
pub async fn spawn_isolated_pty(
    platform: &HostPlatform,
    spec: ProcessSpec,
    workspaces: &[PathBuf],
    output_dir: Option<&Path>,
    grants: &[SandboxGrant],
    size: PtySize,
) -> Result<PtyProcessTree, ProcessSpecError> {
    let prepared = platform
        .prepare_isolated_process(spec, workspaces, output_dir, grants, None)
        .await?;
    platform
        .spawn_prepared_pty(prepared, size)
        .map_err(|error| ProcessSpecError {
            code: "spawn_failed",
            reason: error.to_string(),
        })
}

#[cfg(windows)]
pub fn with_windows_write_restricted(platform: HostPlatform) -> HostPlatform {
    let cell = Arc::new(std::sync::OnceLock::new());
    let _ = cell.set(super::windows_sandbox::WindowsBackend::WriteRestricted);
    HostPlatform {
        windows_backend: cell,
        ..platform
    }
}

#[cfg(windows)]
pub fn with_windows_unavailable(platform: HostPlatform, reason: &'static str) -> HostPlatform {
    let cell = Arc::new(std::sync::OnceLock::new());
    let _ = cell.set(super::windows_sandbox::WindowsBackend::Unavailable(reason));
    HostPlatform {
        windows_backend: cell,
        ..platform
    }
}

#[cfg(windows)]
pub fn revoke_write_root_ace(product_home: &Path, root: &Path) -> io::Result<bool> {
    super::windows_sandbox::write_restricted::revoke_write_root_ace(product_home, root)
}

#[cfg(windows)]
pub fn ensure_write_root_ace_raw(path: &Path, sid: &str, is_dir: bool) -> io::Result<bool> {
    let local_sid = super::windows_sandbox::write_restricted::token::LocalSid::from_string(sid)?;
    super::windows_sandbox::write_restricted::acl::ensure_allow_write_ace(
        path,
        local_sid.as_ptr(),
        is_dir,
    )
}

#[cfg(windows)]
pub fn restricted_token_default_dacl_preserves_existing_aces() -> io::Result<()> {
    use super::windows_sandbox::write_restricted::token;
    token::restricted_token_default_dacl_preserves_existing_aces()
}
pub fn current(shell: ShellStatus) -> HostPlatform {
    platform_with(HostFacts::from_process(shell).expect("the process names a home"))
}

pub fn spawn_tree(platform: &HostPlatform, spec: ProcessSpec) -> io::Result<ProcessTree> {
    platform.spawn_tree(spec)
}

pub fn spawn_with_stdin_process(
    platform: &HostPlatform,
    spec: ProcessSpec,
    stdin: Vec<u8>,
) -> io::Result<ProcessTree> {
    platform.spawn_with_stdin_process(spec, stdin)
}

pub async fn build_process_spec(
    platform: &HostPlatform,
    command: &str,
    cwd: &Path,
) -> Result<(ProcessSpec, ExecShellRuntime), ProcessSpecError> {
    platform.build_process_spec(command, cwd).await
}

pub fn spawn_pty(
    platform: &HostPlatform,
    spec: ProcessSpec,
    size: PtySize,
) -> io::Result<PtyProcessTree> {
    platform.spawn_pty(spec, size)
}
