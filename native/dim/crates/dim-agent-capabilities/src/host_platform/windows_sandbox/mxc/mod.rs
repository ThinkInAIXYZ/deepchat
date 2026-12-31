pub(crate) mod policy;

use super::command_line::{
    encode_wide_env_block, to_wide_nul, windows_create_process_command_line,
};
use super::{WindowsBackend, WindowsSandboxPlan, pipe_reader_stream, pipe_writer_stream};
use crate::host_platform::{
    ProcessSpec, ProcessStderr, ProcessStdin, ProcessStdout, ProcessTree, SpawnStdin, native,
};
#[cfg(feature = "pty")]
use crate::host_platform::{PtyProcessTree, PtySize};
use mxc_sdk::mxc_common::filesystem_object::{
    ExistingObjectComparison, compare_existing_filesystem_objects,
};
use mxc_sdk::v1::{
    self, ClipboardPolicy, ContainerRequest, Containment, FilesystemPolicy, MxcProcess,
    NetworkAction, NetworkEgressPolicy, NetworkIngressPolicy, NetworkPolicy, SpawnExtendedOptions,
    SpawnOptions, SpawnStdio, StreamCloser, UiPolicy, WaitResult,
    configs::{
        ProcessContainerConfig, ProcessContainerSystemSettings, ProcessContainerUi,
        ProcessContainerUiIsolation,
    },
};
use policy::{
    DirectoryMatch, MxcLaunchPayload, PlanInputs, VolumeEntry, VolumeOps, decode_helper_env,
    encode_helper_env, ensure_required_child_env, normalize_windows_policy_path, translate_policy,
};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BAD_NETPATH, ERROR_CONNECTION_UNAVAIL, ERROR_DEVICE_NOT_CONNECTED,
    ERROR_NO_MEDIA_IN_DRIVE, ERROR_NOT_READY, ERROR_UNRECOGNIZED_VOLUME, FVE_E_LOCKED_VOLUME,
    HANDLE, INVALID_HANDLE_VALUE, RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, GetDriveTypeW, GetFinalPathNameByHandleW, GetLogicalDrives,
    VOLUME_NAME_NT,
};
use windows_sys::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, SetEvent, TerminateProcess, UpdateProcThreadAttribute,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, SHGetKnownFolderPath,
};

// SAFETY: advapi32 exports the Windows ETW functions linked by tracelogging 1.2.3.
#[link(name = "advapi32")]
unsafe extern "system" {}

pub(crate) const WINDOWS_MXC_HELPER_ARG: &str = "--__dim-windows-mxc-helper";

const WINDOWS_MXC_UNAVAILABLE: &str = "Windows ProcessContainer sandbox is unavailable on this host (requires Windows 11 with ProcessContainer support); turn the sandbox off in /settings > Command sandbox";
const WINDOWS_MXC_DENY_PATHS_UNSUPPORTED: &str = "Windows ProcessContainer is present on this host but does not support native deniedPaths enforcement; turn the sandbox off in /settings > Command sandbox";
const WINDOWS_MXC_UI_UNSUPPORTED: &str = "Windows ProcessContainer on this host cannot enforce clipboard and input-injection restrictions; turn the sandbox off in /settings > Command sandbox";
const WINDOWS_MXC_NON_INTERACTIVE_SESSION: &str = "Windows ProcessContainer requires an interactive Windows desktop session (non-interactive Session 0 cannot initialize PowerShell or Win32 binaries inside ProcessContainer); turn the sandbox off in /settings > Command sandbox";
const WSF_VISIBLE_FLAG: u32 = 1;

fn process_container_config() -> ProcessContainerConfig {
    let mut config = ProcessContainerConfig::default();
    config.capabilities = vec!["registryRead".to_owned()];
    let mut ui = ProcessContainerUi::default();
    ui.isolation = ProcessContainerUiIsolation::Desktop;
    ui.desktop_system_control = false;
    ui.system_settings = ProcessContainerSystemSettings::None;
    ui.ime = false;
    config.ui = Some(ui);
    config
}

fn network_policy(allow: bool) -> NetworkPolicy {
    let action = if allow {
        NetworkAction::Allow
    } else {
        NetworkAction::Deny
    };
    NetworkPolicy {
        egress: Some(NetworkEgressPolicy {
            default: Some(action),
            allow: None,
            deny: None,
        }),
        ingress: Some(NetworkIngressPolicy {
            default: Some(action),
            host_loopback: Some(action),
        }),
        runtime_config: None,
    }
}

fn ui_policy() -> UiPolicy {
    UiPolicy {
        disable: false,
        clipboard: ClipboardPolicy::None,
        allow_input_injection: false,
    }
}

pub(crate) fn has_interactive_window_station() -> bool {
    // SAFETY: `GetProcessWindowStation` takes no pointers and returns the current process's station handle.
    let station = unsafe { GetProcessWindowStation() };
    if station.is_null() {
        return false;
    }
    let mut flags = USEROBJECTFLAGS {
        fInherit: 0,
        fReserved: 0,
        dwFlags: 0,
    };
    let mut needed = 0u32;
    // SAFETY: `flags` is writable for `size_of::<USEROBJECTFLAGS>()` bytes and `station` is non-null.
    let ok = unsafe {
        GetUserObjectInformationW(
            station,
            UOI_FLAGS,
            std::ptr::addr_of_mut!(flags).cast(),
            std::mem::size_of::<USEROBJECTFLAGS>() as u32,
            &mut needed,
        )
    };
    ok != 0 && (flags.dwFlags & WSF_VISIBLE_FLAG) != 0
}

pub(crate) fn probe_psec_api() -> Result<(), &'static str> {
    let system_root = std::env::var("SystemRoot")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| r"C:\Windows".to_owned());
    let temp_dir = std::env::temp_dir();
    let probe_rw =
        normalize_windows_policy_path(&temp_dir).unwrap_or_else(|_| r"C:\Windows\Temp".to_owned());
    let probe_deny = format!(r"{probe_rw}\dim-mxc-probe-deny");
    let request = ContainerRequest {
        working_directory: Some(probe_rw.clone()),
        filesystem: Some(FilesystemPolicy {
            readwrite_paths: vec![probe_rw],
            readonly_paths: vec![system_root],
            denied_paths: vec![probe_deny],
            clear_policy_on_exit: None,
        }),
        network: Some(network_policy(false)),
        ui: Some(ui_policy()),
        containment: Containment::ProcessContainer(process_container_config()),
        ..ContainerRequest::new("cmd.exe /c exit 0")
    };
    let Ok(output) = v1::probe(Some(&request)) else {
        return Err(WINDOWS_MXC_UNAVAILABLE);
    };
    if !output.probes.base_container_api_present {
        return Err(WINDOWS_MXC_UNAVAILABLE);
    }
    if !output.probes.base_container_supports_deny_paths {
        return Err(WINDOWS_MXC_DENY_PATHS_UNSUPPORTED);
    }
    let ui = &output.probes.ui_capabilities;
    if !(ui.can_block_clipboard_read
        && ui.can_block_clipboard_write
        && ui.can_block_input_injection)
    {
        return Err(WINDOWS_MXC_UI_UNSUPPORTED);
    }
    if output.error.is_some() || output.tier != Some("base-container") {
        return Err(WINDOWS_MXC_UNAVAILABLE);
    }
    Ok(())
}

pub(crate) fn probe_host() -> WindowsBackend {
    if let Err(reason) = probe_psec_api() {
        return WindowsBackend::Unavailable(reason);
    }
    if !has_interactive_window_station() {
        return WindowsBackend::Unavailable(WINDOWS_MXC_NON_INTERACTIVE_SESSION);
    }
    WindowsBackend::Mxc
}

struct ComUninitializeGuard;

impl Drop for ComUninitializeGuard {
    fn drop(&mut self) {
        // SAFETY: paired with a successful `CoInitializeEx` on the same thread.
        unsafe { CoUninitialize() };
    }
}

fn volume_roots(
    command_cwd: &Path,
    writable_dirs: &[(PathBuf, PathBuf)],
) -> io::Result<Vec<PathBuf>> {
    // SAFETY: `GetLogicalDrives` takes no pointers and has no preconditions.
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut volumes: Vec<PathBuf> = (0..26)
        .filter(|index| mask & (1 << index) != 0)
        .map(|index| PathBuf::from(format!("{}:\\", (b'A' + index as u8) as char)))
        .collect();
    for path in std::iter::once(command_cwd).chain(
        writable_dirs
            .iter()
            .flat_map(|(dest, src)| [dest.as_path(), src.as_path()]),
    ) {
        if let Some(root) = path.ancestors().last()
            && !volumes.iter().any(|existing| existing == root)
        {
            volumes.push(root.to_path_buf());
        }
    }
    Ok(volumes)
}

fn implicit_read_roots(
    volumes: &[PathBuf],
    command_cwd: &Path,
    writable_dirs: &[(PathBuf, PathBuf)],
) -> Vec<PathBuf> {
    volumes
        .iter()
        .filter(|root| {
            let wide: Vec<u16> = root
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: `wide` is NUL-terminated UTF-16 valid for the call duration.
            let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
            drive_type != DRIVE_REMOTE
                || command_cwd.starts_with(root)
                || writable_dirs
                    .iter()
                    .any(|(dest, src)| dest.starts_with(root) || src.starts_with(root))
        })
        .cloned()
        .collect()
}

fn platform_read_roots() -> io::Result<Vec<PathBuf>> {
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: `buffer` is writable for `buffer.len()` UTF-16 code units.
    let length = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 || (length as usize) >= buffer.len() {
        return Err(io::Error::other("cannot locate the Windows directory"));
    }
    let mut roots = vec![PathBuf::from(OsString::from_wide(
        &buffer[..length as usize],
    ))];
    // SAFETY: standard COM initialization for `SHGetKnownFolderPath` on this thread.
    let com_status = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
    if com_status < 0 && com_status != RPC_E_CHANGED_MODE {
        return Err(io::Error::other(format!(
            "cannot initialize COM for known folder lookup: HRESULT {com_status:#010x}"
        )));
    }
    let _com = (com_status >= 0).then_some(ComUninitializeGuard);
    for folder in [
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_ProgramData,
    ] {
        let mut path = std::ptr::null_mut();
        // SAFETY: `path` receives a CoTaskMem-allocated NUL-terminated UTF-16 pointer freed below.
        let status = unsafe { SHGetKnownFolderPath(&folder, 0, std::ptr::null_mut(), &mut path) };
        if status >= 0 && !path.is_null() {
            // SAFETY: `path` is a valid NUL-terminated UTF-16 string allocated by Shell32.
            let value = unsafe {
                let len = (0..).take_while(|&index| *path.add(index) != 0).count();
                let owned = OsString::from_wide(std::slice::from_raw_parts(path, len));
                CoTaskMemFree(path.cast());
                owned
            };
            roots.push(PathBuf::from(value));
        } else {
            if !path.is_null() {
                // SAFETY: `path` was allocated by Shell32 and must be freed once.
                unsafe { CoTaskMemFree(path.cast()) };
            }
            return Err(io::Error::other(format!(
                "cannot locate required Windows platform directory: HRESULT {status:#010x}"
            )));
        }
    }
    Ok(roots)
}

fn final_nt_path(path: &Path) -> io::Result<Vec<u16>> {
    let directory = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut name = vec![0u16; 260];
    loop {
        // SAFETY: `directory` is an open file handle and `name` is writable for `name.len()` elements.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                directory.as_raw_handle() as HANDLE,
                name.as_mut_ptr(),
                name.len() as u32,
                VOLUME_NAME_NT,
            )
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < name.len() {
            name.truncate(length);
            return Ok(name);
        }
        name.resize(length + 1, 0);
    }
}

fn same_final_directory(left: &Path, right: &Path) -> io::Result<bool> {
    let left = final_nt_path(left)?;
    let right = final_nt_path(right)?;
    // SAFETY: both slices point to valid UTF-16 buffers of their reported lengths.
    let comparison = unsafe {
        CompareStringOrdinal(
            left.as_ptr(),
            left.len() as i32,
            right.as_ptr(),
            right.len() as i32,
            1,
        )
    };
    if comparison == 0 {
        return Err(io::Error::last_os_error());
    }
    if comparison == CSTR_EQUAL {
        return Ok(true);
    }
    let local_disk = |name: &[u16]| {
        String::from_utf16_lossy(name)
            .strip_prefix(r"\Device\HarddiskVolume")
            .and_then(|suffix| suffix.split('\\').next())
            .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    };
    if local_disk(&left) && local_disk(&right) {
        return Ok(false);
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "directory identities are unavailable across NT namespaces",
    ))
}

struct Win32VolumeOps;

impl VolumeOps for Win32VolumeOps {
    fn try_exists(&self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }

    fn is_regular_file_symlink_meta(&self, path: &Path) -> io::Result<Option<bool>> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some(metadata.is_file())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn compare_directories(&self, left: &Path, right: &Path) -> DirectoryMatch {
        match compare_existing_filesystem_objects(left, right) {
            ExistingObjectComparison::Same => DirectoryMatch::Same,
            ExistingObjectComparison::Different => DirectoryMatch::Different,
            ExistingObjectComparison::Unknown => match same_final_directory(left, right) {
                Ok(true) => DirectoryMatch::Same,
                Ok(false) => DirectoryMatch::Different,
                Err(_) => DirectoryMatch::Unknown,
            },
        }
    }

    fn read_dir_entries(&self, path: &Path) -> io::Result<Vec<VolumeEntry>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            entries.push(VolumeEntry {
                path: entry.path(),
                is_symlink: kind.is_symlink(),
            });
        }
        Ok(entries)
    }

    fn canonicalize_link_target(&self, path: &Path) -> io::Result<(PathBuf, bool)> {
        let metadata = std::fs::metadata(path)?;
        let target = std::fs::canonicalize(path)?;
        Ok((target, metadata.is_file()))
    }

    fn is_inaccessible_volume(&self, error: &io::Error) -> bool {
        if matches!(
            error.kind(),
            io::ErrorKind::PermissionDenied
                | io::ErrorKind::NotFound
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable
        ) {
            return true;
        }
        const LOCKED_VOLUME: u32 = FVE_E_LOCKED_VOLUME as u32;
        matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(
                ERROR_BAD_NETPATH
                    | ERROR_CONNECTION_UNAVAIL
                    | ERROR_DEVICE_NOT_CONNECTED
                    | ERROR_NOT_READY
                    | ERROR_NO_MEDIA_IN_DRIVE
                    | ERROR_UNRECOGNIZED_VOLUME
                    | LOCKED_VOLUME
            )
        )
    }
}

fn build_command_line(spec: &ProcessSpec) -> io::Result<String> {
    let program = spec.executable.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "MXC requires UTF-8 program path",
        )
    })?;
    let mut args = Vec::with_capacity(spec.args.len());
    for arg in &spec.args {
        let text = arg.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "MXC requires UTF-8 arguments")
        })?;
        args.push(text);
    }
    windows_create_process_command_line(program, &args)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn build_environment(spec: &ProcessSpec) -> io::Result<Vec<(String, String)>> {
    let mut env = Vec::with_capacity(spec.env.len() + 3);
    for (key, value) in &spec.env {
        let key = key.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "MXC requires UTF-8 environment variable names",
            )
        })?;
        let value = value.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "MXC requires UTF-8 environment variable values",
            )
        })?;
        env.push((key.to_owned(), value.to_owned()));
    }
    ensure_required_child_env(&mut env, |name| std::env::var(name).ok())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    Ok(env)
}

pub(crate) fn build_launch_payload(
    spec: &ProcessSpec,
    plan: &WindowsSandboxPlan,
) -> io::Result<MxcLaunchPayload> {
    let command = build_command_line(spec)?;
    let cwd = std::fs::canonicalize(&spec.cwd).unwrap_or_else(|_| spec.cwd.clone());
    let working_directory = normalize_windows_policy_path(&cwd)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let environment = build_environment(spec)?;
    let all_writable_dirs: Vec<(PathBuf, PathBuf)> = plan
        .writable_dirs
        .iter()
        .chain(&plan.inner_writable_dirs)
        .cloned()
        .collect();
    let volumes = volume_roots(&spec.cwd, &all_writable_dirs)?;
    let implicit_reads = implicit_read_roots(&volumes, &spec.cwd, &all_writable_dirs);
    let platform_reads = platform_read_roots()?;
    let inputs = PlanInputs {
        strict: plan.strict,
        network: plan.network,
        writable_dirs: plan.writable_dirs.clone(),
        writable_files: plan.writable_files.clone(),
        read_only_dirs: plan.read_only_dirs.clone(),
        read_only_files: plan.read_only_files.clone(),
        denied_dirs: plan.denied_dirs.clone(),
        denied_files: plan.denied_files.clone(),
        inner_read_only_dirs: plan.inner_read_only_dirs.clone(),
        inner_read_only_files: plan.inner_read_only_files.clone(),
        inner_writable_dirs: plan.inner_writable_dirs.clone(),
        inner_writable_files: plan.inner_writable_files.clone(),
        product_homes: plan.product_homes.clone(),
    };
    let translated = translate_policy(
        &inputs,
        &volumes,
        &implicit_reads,
        &platform_reads,
        &Win32VolumeOps,
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    Ok(MxcLaunchPayload {
        command,
        working_directory,
        environment,
        readwrite_paths: translated.readwrite_paths,
        readonly_paths: translated.readonly_paths,
        denied_paths: translated.denied_paths,
        network_allow: translated.network_allow,
    })
}

fn container_request_from_payload(payload: MxcLaunchPayload) -> ContainerRequest {
    ContainerRequest {
        working_directory: Some(payload.working_directory),
        environment: Some(payload.environment),
        inherit_default_environment: Some(false),
        filesystem: Some(FilesystemPolicy {
            readwrite_paths: payload.readwrite_paths,
            readonly_paths: payload.readonly_paths,
            denied_paths: payload.denied_paths,
            clear_policy_on_exit: None,
        }),
        network: Some(network_policy(payload.network_allow)),
        ui: Some(ui_policy()),
        containment: Containment::ProcessContainer(process_container_config()),
        ..ContainerRequest::new(payload.command)
    }
}

struct OwnedWinHandle(HANDLE);

// SAFETY: Win32 kernel event and process handles can be sent and closed across threads.
unsafe impl Send for OwnedWinHandle {}
// SAFETY: Win32 kernel event and process handles can be waited/signaled across threads.
unsafe impl Sync for OwnedWinHandle {}

impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle is owned exclusively by this wrapper and closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn log_mxc_warnings(mxc: &MxcProcess) {
    for warning in mxc.warnings() {
        if !warning.is_empty() {
            tracing::warn!(
                target: "dim::sandbox::mxc",
                warning = %warning,
                "MXC ProcessContainer warning"
            );
        }
    }
}

fn finish_mxc_process(mxc: &mut MxcProcess) -> Result<ExitStatus, String> {
    let outcome = match mxc.wait() {
        Ok(WaitResult::Exited(code)) => Ok(ExitStatus::from_raw(code as u32)),
        Ok(WaitResult::TimedOut) => Err("MXC process timed out".to_owned()),
        Err(error) => Err(error.to_string()),
    };
    log_mxc_warnings(mxc);
    outcome
}

pub(crate) struct MxcPipeChild {
    process: Arc<Mutex<Option<MxcProcess>>>,
    stdout: Option<ProcessStdout>,
    stderr: Option<ProcessStderr>,
    stdin: Option<ProcessStdin>,
    stdout_closer: Option<StreamCloser>,
    stderr_closer: Option<StreamCloser>,
    cancel_event: Arc<OwnedWinHandle>,
    wait_rx: watch::Receiver<Option<Result<ExitStatus, String>>>,
    terminated: bool,
}

impl MxcPipeChild {
    pub(crate) fn stdout(&mut self) -> ProcessStdout {
        self.stdout.take().expect("stdout is taken once")
    }

    pub(crate) fn stderr(&mut self) -> ProcessStderr {
        self.stderr.take().expect("stderr is taken once")
    }

    pub(crate) fn stdin(&mut self) -> Option<ProcessStdin> {
        self.stdin.take()
    }

    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            if let Some(result) = self.wait_rx.borrow().clone() {
                return result.map_err(io::Error::other);
            }
            if self.wait_rx.changed().await.is_err() {
                return Err(io::Error::other("MXC process waiter ended unexpectedly"));
            }
        }
    }

    pub(crate) async fn terminate(&mut self) -> io::Result<()> {
        if self.terminated {
            return Ok(());
        }
        self.terminated = true;
        // SAFETY: `cancel_event.0` is a valid manual-reset Win32 event handle kept alive by Arc.
        unsafe { SetEvent(self.cancel_event.0) };
        let process = self.process.clone();
        let stdout_closer = self.stdout_closer.take();
        let stderr_closer = self.stderr_closer.take();
        let (taken, outcome) = tokio::task::spawn_blocking(move || {
            let mxc = process.lock().unwrap().take();
            let result = match mxc {
                Some(mut mxc) => {
                    let kill = mxc.kill();
                    let wait = mxc.wait();
                    log_mxc_warnings(&mxc);
                    drop(mxc);
                    (true, kill.and_then(|()| wait.map(|_| ())))
                }
                None => (false, Ok(())),
            };
            if let Some(closer) = stdout_closer {
                closer.close();
            }
            if let Some(closer) = stderr_closer {
                closer.close();
            }
            result
        })
        .await
        .map_err(io::Error::other)?;
        if !taken {
            while self.wait_rx.borrow().is_none() {
                if self.wait_rx.changed().await.is_err() {
                    break;
                }
            }
        }
        outcome
    }
}

impl Drop for MxcPipeChild {
    fn drop(&mut self) {
        // SAFETY: `cancel_event.0` is a valid Win32 event handle kept alive by Arc.
        unsafe { SetEvent(self.cancel_event.0) };
        if let Some(closer) = self.stdout_closer.take() {
            closer.close();
        }
        if let Some(closer) = self.stderr_closer.take() {
            closer.close();
        }
        if let Ok(mut guard) = self.process.lock() {
            drop(guard.take());
        }
    }
}

pub(crate) fn spawn_tree(
    spec: ProcessSpec,
    plan: &WindowsSandboxPlan,
    stdin: SpawnStdin,
) -> io::Result<ProcessTree> {
    let payload = build_launch_payload(&spec, plan)?;
    let request = container_request_from_payload(payload);
    let mut process = v1::spawn(request, SpawnOptions::default())
        .map_err(|error| io::Error::other(format!("MXC sandbox launch failed: {error}")))?;
    let pid = process.id();
    let stdout_closer = process.stdout_closer();
    let stderr_closer = process.stderr_closer();
    let stdin_pipe = match stdin {
        SpawnStdin::Pipe => process
            .take_stdin()
            .map(|writer| ProcessStdin::Duplex(pipe_writer_stream(writer))),
        SpawnStdin::Null => {
            drop(process.take_stdin());
            None
        }
    };
    let stdout_pipe = process
        .take_stdout()
        .map(|reader| ProcessStdout::from_duplex(pipe_reader_stream(reader)))
        .ok_or_else(|| io::Error::other("MXC sandbox process did not expose stdout"))?;
    let stderr_pipe = process
        .take_stderr()
        .map(|reader| ProcessStderr::from_duplex(pipe_reader_stream(reader)))
        .ok_or_else(|| io::Error::other("MXC sandbox process did not expose stderr"))?;

    // SAFETY: `CreateEventW` with null attributes creates an unnamed manual-reset event.
    let cancel_raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if cancel_raw.is_null() {
        let error = io::Error::last_os_error();
        let _ = process.kill();
        log_mxc_warnings(&process);
        return Err(error);
    }
    let cancel_event = Arc::new(OwnedWinHandle(cancel_raw));

    // SAFETY: `OpenProcess` with `PROCESS_SYNCHRONIZE` opens a waitable handle for the live PID.
    let sync_raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    let sync_handle = (!sync_raw.is_null()).then_some(OwnedWinHandle(sync_raw));

    let shared = Arc::new(Mutex::new(Some(process)));
    let (wait_tx, wait_rx) = watch::channel(None);
    let waiter_process = shared.clone();
    let waiter_cancel = cancel_event.clone();
    std::thread::Builder::new()
        .name("dim-mxc-wait".into())
        .spawn(move || {
            let outcome = if let Some(sync_handle) = sync_handle {
                let handles = [sync_handle.0, waiter_cancel.0];
                // SAFETY: both handles stay valid for the duration of `WaitForMultipleObjects`.
                let signaled = unsafe {
                    WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE)
                };
                if signaled == WAIT_OBJECT_0 + 1 {
                    return;
                }
                let Some(mut mxc) = waiter_process.lock().unwrap().take() else {
                    return;
                };
                finish_mxc_process(&mut mxc)
            } else {
                const FALLBACK_POLL_MS: u32 = 25;
                loop {
                    let polled = {
                        let mut guard = waiter_process.lock().unwrap();
                        let Some(mxc) = guard.as_mut() else {
                            return;
                        };
                        match mxc.try_wait() {
                            Ok(Some(code)) => Some(Ok(code)),
                            Ok(None) => None,
                            Err(error) => Some(Err(error)),
                        }
                    };
                    if let Some(status) = polled {
                        let Some(mut mxc) = waiter_process.lock().unwrap().take() else {
                            return;
                        };
                        break match status {
                            Ok(_) => finish_mxc_process(&mut mxc),
                            Err(error) => {
                                log_mxc_warnings(&mxc);
                                Err(error.to_string())
                            }
                        };
                    }
                    // SAFETY: `waiter_cancel.0` is a valid manual-reset Win32 event handle kept alive by Arc.
                    if unsafe { WaitForSingleObject(waiter_cancel.0, FALLBACK_POLL_MS) }
                        == WAIT_OBJECT_0
                    {
                        return;
                    }
                }
            };
            let _ = wait_tx.send(Some(outcome));
        })?;

    Ok(ProcessTree::from_windows_mxc(MxcPipeChild {
        process: shared,
        stdout: Some(stdout_pipe),
        stderr: Some(stderr_pipe),
        stdin: stdin_pipe,
        stdout_closer,
        stderr_closer,
        cancel_event,
        wait_rx,
        terminated: false,
    }))
}

struct OwnedPseudoConsole(Mutex<HPCON>);

impl OwnedPseudoConsole {
    fn new(hpc: HPCON) -> Self {
        Self(Mutex::new(hpc))
    }

    fn resize(&self, coord: COORD) -> io::Result<()> {
        let guard = self.0.lock().unwrap();
        if *guard == 0 {
            return Ok(());
        }
        // SAFETY: `*guard` is a live `HPCON` handle created by `CreatePseudoConsole`.
        let hr = unsafe { ResizePseudoConsole(*guard, coord) };
        if hr < 0 {
            Err(io::Error::from_raw_os_error(hr))
        } else {
            Ok(())
        }
    }

    fn close(&self) {
        let mut guard = self.0.lock().unwrap();
        let hpc = *guard;
        if hpc != 0 {
            *guard = 0;
            // SAFETY: `hpc` is owned exclusively by this wrapper and closed once.
            unsafe { ClosePseudoConsole(hpc) };
        }
    }
}

impl Drop for OwnedPseudoConsole {
    fn drop(&mut self) {
        self.close();
    }
}

struct ProcThreadAttrList {
    buffer: Vec<u8>,
    initialized: bool,
}

impl ProcThreadAttrList {
    fn new_pseudoconsole(hpc: HPCON) -> io::Result<Self> {
        let mut size = 0usize;
        // SAFETY: querying required buffer size with null attribute list pointer is defined by Win32.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut list = Self {
            buffer: vec![0u8; size],
            initialized: false,
        };
        // SAFETY: `buffer` has at least `size` writable bytes for 1 attribute.
        let ok = unsafe { InitializeProcThreadAttributeList(list.as_mut_ptr(), 1, 0, &mut size) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        list.initialized = true;
        // SAFETY: `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` takes the `HPCON` handle value directly as `lpValue`.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                list.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const core::ffi::c_void,
                std::mem::size_of::<HPCON>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if updated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(list)
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_mut_ptr().cast()
    }
}

impl Drop for ProcThreadAttrList {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: paired with successful `InitializeProcThreadAttributeList`.
            unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
        }
    }
}

fn create_anonymous_pipe() -> io::Result<(OwnedWinHandle, OwnedWinHandle)> {
    let mut read = std::ptr::null_mut();
    let mut write = std::ptr::null_mut();
    // SAFETY: `read` and `write` receive valid newly created Win32 pipe handles on success.
    let ok = unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((OwnedWinHandle(read), OwnedWinHandle(write)))
}

#[cfg(feature = "pty")]
pub(crate) struct NativeConPty {
    process: OwnedWinHandle,
    hpc: OwnedPseudoConsole,
}

#[cfg(feature = "pty")]
impl NativeConPty {
    pub(crate) fn resize(&self, size: PtySize) -> io::Result<()> {
        self.hpc.resize(COORD {
            X: size.cols.clamp(1, i16::MAX as u16) as i16,
            Y: size.rows.clamp(1, i16::MAX as u16) as i16,
        })
    }

    pub(crate) fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
        // SAFETY: `self.process.0` is an owned process handle valid for the lifetime of `self`.
        let status = unsafe { WaitForSingleObject(self.process.0, INFINITE) };
        if status != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0u32;
        // SAFETY: `self.process.0` has exited and `code` receives its exit code.
        if unsafe { GetExitCodeProcess(self.process.0, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(portable_pty::ExitStatus::with_exit_code(code))
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        // SAFETY: `self.process.0` is an owned process handle valid for the lifetime of `self`.
        let status = unsafe { WaitForSingleObject(self.process.0, 0) };
        if status == WAIT_TIMEOUT {
            return Ok(None);
        }
        if status != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0u32;
        // SAFETY: `self.process.0` has exited and `code` receives its exit code.
        if unsafe { GetExitCodeProcess(self.process.0, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(portable_pty::ExitStatus::with_exit_code(code)))
    }

    pub(crate) fn close(&self) {
        self.hpc.close();
    }
}

#[cfg(feature = "pty")]
fn spawn_conpty_process(
    app_path: &str,
    command_line: &str,
    working_directory: &str,
    env_entries: &[(OsString, OsString)],
    size: PtySize,
) -> io::Result<PtyProcessTree> {
    let (con_in_read, master_in_write) = create_anonymous_pipe()?;
    let (master_out_read, con_out_write) = create_anonymous_pipe()?;
    let coord = COORD {
        X: size.cols.clamp(1, i16::MAX as u16) as i16,
        Y: size.rows.clamp(1, i16::MAX as u16) as i16,
    };
    let mut raw_hpc: HPCON = 0;
    // SAFETY: `con_in_read.0` and `con_out_write.0` are valid open pipe handles; `raw_hpc` receives the new HPCON.
    let hr = unsafe { CreatePseudoConsole(coord, con_in_read.0, con_out_write.0, 0, &mut raw_hpc) };
    drop(con_in_read);
    drop(con_out_write);
    if hr < 0 {
        return Err(io::Error::from_raw_os_error(hr));
    }
    let hpc = OwnedPseudoConsole::new(raw_hpc);
    let mut attrs = ProcThreadAttrList::new_pseudoconsole(raw_hpc)?;

    let env_block = encode_wide_env_block(env_entries);
    let app_wide = to_wide_nul(OsStr::new(app_path));
    let mut cmdline_wide = to_wide_nul(OsStr::new(command_line));
    let cwd_wide = to_wide_nul(OsStr::new(working_directory));

    let mut si: STARTUPINFOEXW = {
        // SAFETY: `STARTUPINFOEXW` is a C POD struct where all-zero is a valid initial state.
        unsafe { std::mem::zeroed() }
    };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
    si.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
    si.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    si.lpAttributeList = attrs.as_mut_ptr();

    let mut pi: PROCESS_INFORMATION = {
        // SAFETY: `PROCESS_INFORMATION` is a C POD struct filled by `CreateProcessW`.
        unsafe { std::mem::zeroed() }
    };
    let flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    // SAFETY: all wide buffers, environment block, attribute list, and `hpc` stay alive across `CreateProcessW`.
    let created = unsafe {
        CreateProcessW(
            app_wide.as_ptr(),
            cmdline_wide.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            env_block.as_ptr().cast(),
            cwd_wide.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    let process = OwnedWinHandle(pi.hProcess);
    let thread = OwnedWinHandle(pi.hThread);
    let job = native::Job::new()?;
    if let Err(error) = job.assign(pi.dwProcessId) {
        // SAFETY: `process.0` is our suspended child handle that could not be assigned to the job.
        unsafe { TerminateProcess(process.0, 1) };
        return Err(error);
    }
    // SAFETY: `thread.0` is our suspended child's primary thread handle.
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        let error = io::Error::last_os_error();
        let _ = job.terminate(1);
        return Err(error);
    }
    drop(thread);

    let out_raw = master_out_read.0;
    std::mem::forget(master_out_read);
    let in_raw = master_in_write.0;
    std::mem::forget(master_in_write);
    // SAFETY: ownership of both pipe handles transfers exclusively to `File`.
    let reader = unsafe { std::fs::File::from_raw_handle(out_raw) };
    // SAFETY: ownership of both pipe handles transfers exclusively to `File`.
    let writer = unsafe { std::fs::File::from_raw_handle(in_raw) };

    Ok(PtyProcessTree::from_windows_native(
        NativeConPty { process, hpc },
        Box::new(reader),
        Box::new(writer),
        job,
    ))
}

#[cfg(feature = "pty")]
pub(crate) fn spawn_plain_pty(spec: ProcessSpec, size: PtySize) -> io::Result<PtyProcessTree> {
    let app_path = normalize_windows_policy_path(&spec.executable)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let command_line = build_command_line(&spec)?;
    let cwd = std::fs::canonicalize(&spec.cwd).unwrap_or_else(|_| spec.cwd.clone());
    let working_directory = normalize_windows_policy_path(&cwd)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    spawn_conpty_process(
        &app_path,
        &command_line,
        &working_directory,
        &spec.env,
        size,
    )
}

#[cfg(feature = "pty")]
pub(crate) fn spawn_pty(
    spec: ProcessSpec,
    plan: &WindowsSandboxPlan,
    size: PtySize,
    helper_exe: Option<&Path>,
) -> io::Result<PtyProcessTree> {
    let payload = build_launch_payload(&spec, plan)?;
    let helper_vars = encode_helper_env(&payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let helper = match helper_exe {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe()?,
    };
    let helper_path = normalize_windows_policy_path(&helper)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let command_line = windows_create_process_command_line(&helper_path, &[WINDOWS_MXC_HELPER_ARG])
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;

    let mut env_entries: Vec<(OsString, OsString)> = Vec::new();
    for key in [
        "SystemRoot",
        "WINDIR",
        "SystemDrive",
        "USERPROFILE",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "PATH",
    ] {
        if let Some(value) = std::env::var_os(key) {
            env_entries.push((OsString::from(key), value));
        }
    }
    for (key, value) in helper_vars {
        env_entries.push((OsString::from(key), OsString::from(value)));
    }
    spawn_conpty_process(
        &helper_path,
        &command_line,
        &payload.working_directory,
        &env_entries,
        size,
    )
}

pub(crate) fn maybe_run_helper() {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new(WINDOWS_MXC_HELPER_ARG)) {
        return;
    }
    let code = match run_helper() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("MXC sandbox helper failed: {error}");
            1
        }
    };
    std::process::exit(code);
}

fn run_helper() -> Result<i32, String> {
    let payload = decode_helper_env(std::env::vars())?;
    let request = container_request_from_payload(payload);
    let mut options = SpawnExtendedOptions::default();
    options.stdio = SpawnStdio::Inherit;
    let mut child = v1::spawn_with_extended_options(request, options)
        .map_err(|error| format!("{} ({})", error.message, error.code))?;
    let outcome = match child.wait() {
        Ok(WaitResult::Exited(code)) => Ok(code),
        Ok(WaitResult::TimedOut) => Err("MXC sandbox child timed out".to_owned()),
        Err(error) => Err(error.to_string()),
    };
    for warning in child.warnings() {
        if !warning.is_empty() {
            eprintln!("MXC sandbox warning: {warning}");
        }
    }
    outcome
}
