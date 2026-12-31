use super::super::command_line::{
    encode_wide_env_block, to_wide_nul, windows_create_process_command_line,
};
use super::super::strip_verbatim_prefix;
use super::desktop::LaunchDesktop;
#[cfg(feature = "pty")]
use crate::host_platform::PtySize;
use crate::host_platform::{ProcessSpec, SpawnStdin, native};
use std::{
    ffi::{OsStr, OsString, c_void},
    io,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    pin::Pin,
    process::ExitStatus,
    ptr,
    task::{Context, Poll},
};
use tokio::sync::oneshot;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation, WAIT_FAILED, WAIT_OBJECT_0,
    },
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
        Pipes::CreatePipe,
        Threading::{
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            PROCESS_INFORMATION, RegisterWaitForSingleObject, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            UnregisterWaitEx, UpdateProcThreadAttribute, WT_EXECUTEINWAITTHREAD,
            WT_EXECUTEONLYONCE, WaitForSingleObject,
        },
    },
};

const MITIGATION_DEP_ENABLE: u64 = 0x01;
const MITIGATION_DEP_ATL_THUNK_ENABLE: u64 = 0x02;
const MITIGATION_HEAP_TERMINATE_ALWAYS_ON: u64 = 1 << 12;
const MITIGATION_BOTTOM_UP_ASLR_ALWAYS_ON: u64 = 1 << 16;
const MITIGATION_HIGH_ENTROPY_ASLR_ALWAYS_ON: u64 = 1 << 20;
const MITIGATION_EXTENSION_POINT_DISABLE_ALWAYS_ON: u64 = 1 << 32;
const MITIGATION_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON: u64 = 1 << 52;
const MITIGATION_IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON: u64 = 1 << 56;

const SAFE_MITIGATION_POLICY: u64 = MITIGATION_DEP_ENABLE
    | MITIGATION_DEP_ATL_THUNK_ENABLE
    | MITIGATION_HEAP_TERMINATE_ALWAYS_ON
    | MITIGATION_BOTTOM_UP_ASLR_ALWAYS_ON
    | MITIGATION_HIGH_ENTROPY_ASLR_ALWAYS_ON
    | MITIGATION_EXTENSION_POINT_DISABLE_ALWAYS_ON
    | MITIGATION_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON
    | MITIGATION_IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON;

struct ProcThreadAttributeList {
    buffer: Vec<u8>,
    handle_list: Vec<HANDLE>,
    job_list: Vec<HANDLE>,
    mitigation_policy: Option<Box<u64>>,
}

impl ProcThreadAttributeList {
    fn new(count: u32) -> io::Result<Self> {
        let mut size: usize = 0;
        // SAFETY: querying required buffer size with null list pointer is valid.
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), count, 0, &mut size);
        }
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u8; size];
        let list = buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        // SAFETY: `buffer` has length `size` returned by the size query above.
        if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            buffer,
            handle_list: Vec::new(),
            job_list: Vec::new(),
            mitigation_policy: None,
        })
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST
    }

    fn set_job(&mut self, job: HANDLE) -> io::Result<()> {
        self.job_list = vec![job];
        let value = self.job_list.as_ptr().cast();
        let size = std::mem::size_of_val(self.job_list.as_slice());
        // SAFETY: `self.job_list` stays alive and unmodified until `Drop` deletes the list.
        unsafe { self.update(PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, value, size) }
    }

    fn set_handle_list(&mut self, handles: Vec<HANDLE>) -> io::Result<()> {
        self.handle_list = handles;
        let value = self.handle_list.as_ptr().cast();
        let size = std::mem::size_of_val(self.handle_list.as_slice());
        // SAFETY: `self.handle_list` stays alive and unmodified until `Drop` deletes the list.
        unsafe { self.update(PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, value, size) }
    }

    fn set_mitigation_policy(&mut self, policy: u64) -> io::Result<()> {
        let boxed = self.mitigation_policy.insert(Box::new(policy));
        let value = std::ptr::from_ref(boxed.as_ref()).cast();
        // SAFETY: boxed `u64` keeps a stable address until `Drop` deletes the list.
        unsafe {
            self.update(
                PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
                value,
                std::mem::size_of::<u64>(),
            )
        }
    }

    fn set_pseudoconsole(&mut self, hpc: HPCON) -> io::Result<()> {
        // SAFETY: Win32 defines `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` to take `HPCON` directly as `lpValue`.
        unsafe {
            self.update(
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const c_void,
                std::mem::size_of::<HPCON>(),
            )
        }
    }

    unsafe fn update(
        &mut self,
        attribute: usize,
        value: *const c_void,
        size: usize,
    ) -> io::Result<()> {
        // SAFETY: caller guarantees `value` stays valid for `size` bytes until the attribute list is deleted.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                attribute,
                value,
                size,
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for ProcThreadAttributeList {
    fn drop(&mut self) {
        // SAFETY: `self.buffer` was initialized by `InitializeProcThreadAttributeList`.
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

fn resolve_executable(executable: &Path, env: &[(OsString, OsString)]) -> Option<PathBuf> {
    if executable.is_absolute() || executable.components().count() > 1 {
        return Some(strip_verbatim_prefix(executable));
    }
    let path_var = env
        .iter()
        .rev()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.as_os_str())?;
    let pathext = env
        .iter()
        .rev()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATHEXT"))
        .and_then(|(_, value)| value.to_str())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    let has_extension = executable.extension().is_some();
    for entry in std::env::split_paths(path_var) {
        if has_extension {
            let candidate = entry.join(executable);
            if candidate.is_file() {
                return Some(strip_verbatim_prefix(&candidate));
            }
        } else {
            for ext in pathext.split(';').filter(|ext| !ext.is_empty()) {
                let mut name = executable.as_os_str().to_os_string();
                name.push(ext);
                let candidate = entry.join(name);
                if candidate.is_file() {
                    return Some(strip_verbatim_prefix(&candidate));
                }
            }
        }
    }
    None
}

fn build_command_line(
    executable: &Path,
    args: &[OsString],
    env: &[(OsString, OsString)],
) -> io::Result<(Option<Vec<u16>>, Vec<u16>)> {
    let resolved = resolve_executable(executable, env);
    let display_exe = resolved
        .as_deref()
        .unwrap_or(executable)
        .to_str()
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "executable path is not UTF-8")
        })?;
    let mut str_args = Vec::with_capacity(args.len());
    for arg in args {
        let text = arg.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "command argument is not UTF-8")
        })?;
        str_args.push(text);
    }
    let cmdline = windows_create_process_command_line(display_exe, &str_args)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let app_name = resolved
        .filter(|path| {
            path.extension()
                .and_then(OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        })
        .map(|path| to_wide_nul(path.as_os_str()));
    let cmdline_wide = to_wide_nul(OsStr::new(&cmdline));
    Ok((app_name, cmdline_wide))
}

fn create_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read: HANDLE = ptr::null_mut();
    let mut write: HANDLE = ptr::null_mut();
    // SAFETY: `read` and `write` receive valid anonymous pipe handles on success.
    if unsafe { CreatePipe(&mut read, &mut write, ptr::null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both pipe handles are newly created and owned exclusively here.
    unsafe {
        Ok((
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        ))
    }
}

fn open_null_stdin() -> io::Result<OwnedHandle> {
    let nul: Vec<u16> = r"\\.\NUL"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: `nul` is NUL-terminated UTF-16 and `sa` is initialized.
    let raw = unsafe {
        CreateFileW(
            nul.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a valid newly opened handle owned exclusively here.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn mark_inheritable(handle: HANDLE) -> io::Result<()> {
    // SAFETY: `handle` is live and owned by the caller.
    if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct ProcessWaiter {
    rx: oneshot::Receiver<()>,
    wait_object: HANDLE,
    tx_ptr: *mut Option<oneshot::Sender<()>>,
}

// SAFETY: `wait_object` and `tx_ptr` are synchronized via `UnregisterWaitEx(..., INVALID_HANDLE_VALUE)` in `Drop`.
unsafe impl Send for ProcessWaiter {}
// SAFETY: `ProcessWaiter` is only mutated through `&mut self`.
unsafe impl Sync for ProcessWaiter {}

impl Drop for ProcessWaiter {
    fn drop(&mut self) {
        // SAFETY: `INVALID_HANDLE_VALUE` blocks until any in-flight callback finishes before freeing `tx_ptr`.
        unsafe {
            let _ = UnregisterWaitEx(self.wait_object, INVALID_HANDLE_VALUE);
            drop(Box::from_raw(self.tx_ptr));
        }
    }
}

unsafe extern "system" fn process_exit_callback(ptr: *mut c_void, _timer_fired: bool) {
    // SAFETY: `ptr` was allocated via `Box::into_raw` and lives until `UnregisterWaitEx` completes.
    let sender = unsafe { &mut *ptr.cast::<Option<oneshot::Sender<()>>>() };
    if let Some(tx) = sender.take() {
        let _ = tx.send(());
    }
}

pub(crate) struct SandboxedProcess {
    waiting: Option<ProcessWaiter>,
    process: OwnedHandle,
    stdout: Option<tokio::fs::File>,
    stderr: Option<tokio::fs::File>,
    stdin: Option<tokio::fs::File>,
    _desktop: LaunchDesktop,
}

impl SandboxedProcess {
    pub(crate) fn take_stdout(&mut self) -> tokio::fs::File {
        self.stdout.take().expect("stdout is taken once")
    }

    pub(crate) fn take_stderr(&mut self) -> tokio::fs::File {
        self.stderr.take().expect("stderr is taken once")
    }

    pub(crate) fn take_stdin(&mut self) -> Option<tokio::fs::File> {
        self.stdin.take()
    }

    fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        let handle = self.process.as_raw_handle() as HANDLE;
        // SAFETY: `handle` is a live process handle owned by `self`.
        let wait = unsafe { WaitForSingleObject(handle, 0) };
        if wait == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        if wait != WAIT_OBJECT_0 {
            return Ok(None);
        }
        let mut code: u32 = 0;
        // SAFETY: `handle` is live and signaled (`WAIT_OBJECT_0`), and `code` is writable.
        if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(ExitStatus::from_raw(code)))
    }

    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        std::future::poll_fn(|cx| self.poll_wait(cx)).await
    }

    fn poll_wait(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<ExitStatus>> {
        loop {
            if let Some(waiter) = &mut self.waiting {
                match Pin::new(&mut waiter.rx).poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(_) => {
                        self.waiting = None;
                    }
                }
            }
            if let Some(status) = self.try_wait()? {
                return Poll::Ready(Ok(status));
            }
            let (tx, rx) = oneshot::channel();
            let tx_ptr = Box::into_raw(Box::new(Some(tx)));
            let mut wait_object: HANDLE = ptr::null_mut();
            let handle = self.process.as_raw_handle() as HANDLE;
            // SAFETY: `handle` outlives `self.waiting` (dropped after `waiting` by field order), and `tx_ptr` is freed in `ProcessWaiter::drop`.
            let ok = unsafe {
                RegisterWaitForSingleObject(
                    &mut wait_object,
                    handle,
                    Some(process_exit_callback),
                    tx_ptr.cast(),
                    INFINITE,
                    WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                // SAFETY: registration failed so no callback can run; reclaim `tx_ptr`.
                unsafe { drop(Box::from_raw(tx_ptr)) };
                return Poll::Ready(Err(error));
            }
            self.waiting = Some(ProcessWaiter {
                rx,
                wait_object,
                tx_ptr,
            });
        }
    }
}

#[cfg(feature = "pty")]
pub(crate) struct SandboxedConPty {
    process: OwnedHandle,
    hpc: HPCON,
    status: Option<portable_pty::ExitStatus>,
    _desktop: LaunchDesktop,
}

#[cfg(feature = "pty")]
// SAFETY: `HPCON` and `OwnedHandle` are opaque Win32 handles synchronized via `&mut self` / `ClosePseudoConsole` on drop.
unsafe impl Send for SandboxedConPty {}

#[cfg(feature = "pty")]
impl SandboxedConPty {
    pub(crate) fn resize(&self, size: PtySize) -> io::Result<()> {
        let coord = COORD {
            X: size.cols.max(1).min(i16::MAX as u16) as i16,
            Y: size.rows.max(1).min(i16::MAX as u16) as i16,
        };
        // SAFETY: `self.hpc` is a live pseudo-console handle until `Drop`.
        let hr = unsafe { ResizePseudoConsole(self.hpc, coord) };
        if hr < 0 {
            return Err(io::Error::from_raw_os_error(hr));
        }
        Ok(())
    }

    pub(crate) fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
        if let Some(status) = &self.status {
            return Ok(status.clone());
        }
        let handle = self.process.as_raw_handle() as HANDLE;
        // SAFETY: `handle` is a live process handle owned by `self`.
        let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
        if wait != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        let mut code: u32 = 0;
        // SAFETY: `handle` is live and `code` is writable.
        if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let status = portable_pty::ExitStatus::with_exit_code(code);
        self.status = Some(status.clone());
        Ok(status)
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        if let Some(status) = &self.status {
            return Ok(Some(status.clone()));
        }
        let handle = self.process.as_raw_handle() as HANDLE;
        // SAFETY: `handle` is a live process handle owned by `self`.
        let wait = unsafe { WaitForSingleObject(handle, 0) };
        if wait != WAIT_OBJECT_0 {
            return Ok(None);
        }
        let mut code: u32 = 0;
        // SAFETY: `handle` is live and `code` is writable.
        if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let status = portable_pty::ExitStatus::with_exit_code(code);
        self.status = Some(status.clone());
        Ok(Some(status))
    }
}

#[cfg(feature = "pty")]
impl Drop for SandboxedConPty {
    fn drop(&mut self) {
        if self.hpc != 0 {
            // SAFETY: `self.hpc` was created by `CreatePseudoConsole` and is closed once.
            unsafe { ClosePseudoConsole(self.hpc) };
        }
    }
}

pub(crate) fn spawn_pipe(
    spec: ProcessSpec,
    token: &OwnedHandle,
    job: native::Job,
    desktop: LaunchDesktop,
    stdin_mode: SpawnStdin,
) -> io::Result<(SandboxedProcess, native::Job)> {
    let (stdin_read, stdin_write) = match stdin_mode {
        SpawnStdin::Null => (open_null_stdin()?, None),
        SpawnStdin::Pipe => {
            let (read, write) = create_pipe()?;
            mark_inheritable(read.as_raw_handle() as HANDLE)?;
            (read, Some(write))
        }
    };
    let (stdout_read, stdout_write) = create_pipe()?;
    mark_inheritable(stdout_write.as_raw_handle() as HANDLE)?;
    let (stderr_read, stderr_write) = create_pipe()?;
    mark_inheritable(stderr_write.as_raw_handle() as HANDLE)?;

    let child_handles = vec![
        stdin_read.as_raw_handle() as HANDLE,
        stdout_write.as_raw_handle() as HANDLE,
        stderr_write.as_raw_handle() as HANDLE,
    ];
    let mut attrs = ProcThreadAttributeList::new(3)?;
    attrs.set_job(job.raw_handle())?;
    attrs.set_handle_list(child_handles)?;
    attrs.set_mitigation_policy(SAFE_MITIGATION_POLICY)?;

    let (app_name, mut cmdline) = build_command_line(&spec.executable, &spec.args, &spec.env)?;
    let env_block = encode_wide_env_block(&spec.env);
    let cwd_wide = to_wide_nul(strip_verbatim_prefix(&spec.cwd).as_os_str());

    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = stdin_read.as_raw_handle() as HANDLE;
    si.StartupInfo.hStdOutput = stdout_write.as_raw_handle() as HANDLE;
    si.StartupInfo.hStdError = stderr_write.as_raw_handle() as HANDLE;
    si.StartupInfo.lpDesktop = desktop.startup_info_desktop();
    si.lpAttributeList = attrs.as_mut_ptr();

    let mut pi = PROCESS_INFORMATION::default();
    let creation_flags =
        CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW;
    // SAFETY: `token`, `app_name`, `cmdline`, `env_block`, `cwd_wide`, `si`, `attrs`, and `desktop` stay alive through process creation.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            app_name.as_ref().map_or(ptr::null(), Vec::as_ptr),
            cmdline.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            creation_flags,
            env_block.as_ptr().cast(),
            cwd_wide.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    drop(attrs);
    drop(stdin_read);
    drop(stdout_write);
    drop(stderr_write);
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if !pi.hThread.is_null() {
        // SAFETY: `pi.hThread` is a newly created thread handle not needed after spawn.
        unsafe { CloseHandle(pi.hThread) };
    }
    // SAFETY: `pi.hProcess` is a valid process handle owned exclusively here.
    let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) };
    let stdout = tokio::fs::File::from_std(std::fs::File::from(stdout_read));
    let stderr = tokio::fs::File::from_std(std::fs::File::from(stderr_read));
    let stdin = stdin_write.map(|handle| tokio::fs::File::from_std(std::fs::File::from(handle)));
    Ok((
        SandboxedProcess {
            waiting: None,
            process,
            stdout: Some(stdout),
            stderr: Some(stderr),
            stdin,
            _desktop: desktop,
        },
        job,
    ))
}

#[cfg(feature = "pty")]
pub(crate) fn spawn_conpty(
    spec: ProcessSpec,
    token: &OwnedHandle,
    job: native::Job,
    desktop: LaunchDesktop,
    size: PtySize,
) -> io::Result<(
    SandboxedConPty,
    Box<dyn io::Read + Send>,
    Box<dyn io::Write + Send>,
    native::Job,
)> {
    let (pty_in_read, pty_in_write) = create_pipe()?;
    let (pty_out_read, pty_out_write) = create_pipe()?;
    let coord = COORD {
        X: size.cols.max(1).min(i16::MAX as u16) as i16,
        Y: size.rows.max(1).min(i16::MAX as u16) as i16,
    };
    let mut hpc: HPCON = 0;
    // SAFETY: pipe handles are live; `hpc` receives the created pseudo-console handle.
    let hr = unsafe {
        CreatePseudoConsole(
            coord,
            pty_in_read.as_raw_handle() as HANDLE,
            pty_out_write.as_raw_handle() as HANDLE,
            0,
            &mut hpc,
        )
    };
    drop(pty_in_read);
    drop(pty_out_write);
    if hr < 0 {
        return Err(io::Error::from_raw_os_error(hr));
    }

    struct PseudoConsoleGuard(HPCON);
    impl Drop for PseudoConsoleGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` was created by `CreatePseudoConsole` and not yet transferred.
                unsafe { ClosePseudoConsole(self.0) };
            }
        }
    }
    let mut hpc_guard = PseudoConsoleGuard(hpc);

    let mut attrs = ProcThreadAttributeList::new(3)?;
    attrs.set_pseudoconsole(hpc)?;
    attrs.set_job(job.raw_handle())?;
    attrs.set_mitigation_policy(SAFE_MITIGATION_POLICY)?;

    let (app_name, mut cmdline) = build_command_line(&spec.executable, &spec.args, &spec.env)?;
    let env_block = encode_wide_env_block(&spec.env);
    let cwd_wide = to_wide_nul(strip_verbatim_prefix(&spec.cwd).as_os_str());

    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
    si.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
    si.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    si.StartupInfo.lpDesktop = desktop.startup_info_desktop();
    si.lpAttributeList = attrs.as_mut_ptr();

    let mut pi = PROCESS_INFORMATION::default();
    let creation_flags = CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    // SAFETY: `token`, `app_name`, `cmdline`, `env_block`, `cwd_wide`, `si`, `attrs`, `hpc`, and `desktop` stay alive through process creation.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            app_name.as_ref().map_or(ptr::null(), Vec::as_ptr),
            cmdline.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            creation_flags,
            env_block.as_ptr().cast(),
            cwd_wide.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };
    drop(attrs);
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if !pi.hThread.is_null() {
        // SAFETY: `pi.hThread` is a newly created thread handle not needed after spawn.
        unsafe { CloseHandle(pi.hThread) };
    }
    // SAFETY: `pi.hProcess` is a valid process handle owned exclusively here.
    let process = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) };
    let owned_hpc = std::mem::take(&mut hpc_guard.0);
    let reader: Box<dyn io::Read + Send> = Box::new(std::fs::File::from(pty_out_read));
    let writer: Box<dyn io::Write + Send> = Box::new(std::fs::File::from(pty_in_write));
    Ok((
        SandboxedConPty {
            process,
            hpc: owned_hpc,
            status: None,
            _desktop: desktop,
        },
        reader,
        writer,
        job,
    ))
}
