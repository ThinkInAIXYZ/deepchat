use super::*;

pub(super) fn valid_temp_scope(scope: &str) -> bool {
    !scope.is_empty() && !scope.contains('\0')
}

pub(super) async fn read_config(
    storage: &Arc<FileStorage>,
    root: usize,
    relative: &Path,
) -> Result<Option<Vec<u8>>, String> {
    let failed = |error: crate::file_storage::FileError| {
        format!(
            "Failed to read exec shell config: {}: {error}",
            relative.display()
        )
    };
    let base = storage
        .root_path(RootRef { root })
        .await
        .map_err(failed)?
        .path;
    let reply = storage
        .read(ReadRequest {
            path: std::path::PathBuf::from(base)
                .join(relative)
                .to_string_lossy()
                .into_owned(),
            offset: None,
            length: None,
        })
        .await
        .map_err(failed)?;
    match reply.data {
        None => Ok(None),
        Some(data) => data.decode().map(Some).map_err(failed),
    }
}

pub async fn resolve_shell(
    config: Result<Option<Vec<u8>>, String>,
    env: &[(OsString, OsString)],
) -> ShellStatus {
    let explicit = match config.and_then(|bytes| match bytes {
        None => Ok(None),
        Some(bytes) => parse_preference(&bytes),
    }) {
        Ok(explicit) => explicit,
        Err(reason) => {
            return ShellStatus::Unavailable {
                code: EXEC_SHELL_CONFIG_INVALID,
                reason,
            };
        }
    };
    #[cfg(unix)]
    let detected = {
        let env = env.to_vec();
        match tokio::task::spawn_blocking(move || native::detect(&env)).await {
            Ok(detected) => detected,
            Err(error) => {
                return ShellStatus::Unavailable {
                    code: EXEC_SHELL_UNAVAILABLE,
                    reason: format!("Failed to detect command shells: {error}"),
                };
            }
        }
    };
    #[cfg(windows)]
    let detected = native::detect(env).await;
    let selected = match &explicit {
        Some(path) => detected
            .shells
            .iter()
            .find(|shell| paths_equal(&shell.path, Path::new(path)))
            .map(|shell| (shell, ShellSource::Explicit)),
        None => detected
            .auto
            .map(|(index, source)| (&detected.shells[index], source)),
    };
    match selected {
        Some((shell, source)) => available_shell(
            shell.path.clone(),
            shell.edition,
            source,
            match shell.edition {
                ShellEdition::GitBash | ShellEdition::WindowsPowershell | ShellEdition::Cmd => {
                    OutputEncoding::Unknown
                }
                _ => OutputEncoding::Utf8,
            },
        ),
        None => ShellStatus::Unavailable {
            code: EXEC_SHELL_UNAVAILABLE,
            reason: match explicit {
                Some(path) => format!("Selected command shell is unavailable: {path}"),
                None => "No supported command shell was found.".into(),
            },
        },
    }
}

pub(super) fn parse_preference(bytes: &[u8]) -> Result<Option<String>, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid exec shell config: {error}"))?;
    let serde_json::Value::Object(map) = value else {
        return Err("Exec shell config must be an object.".into());
    };
    if let Some(key) = map
        .keys()
        .find(|key| *key != "version" && *key != "executablePath")
    {
        return Err(format!("Unknown exec shell config field: {key}"));
    }
    if map.get("version").and_then(serde_json::Value::as_f64) != Some(1.0) {
        return Err("Exec shell config version must be 1.".into());
    }
    match map.get("executablePath") {
        None => Ok(None),
        Some(serde_json::Value::String(path))
            if !path.trim().is_empty() && is_absolute_executable_path(path) =>
        {
            Ok(Some(path.clone()))
        }
        Some(_) => Err("Exec shell executablePath must be a non-empty absolute path.".into()),
    }
}

pub(super) fn is_absolute_executable_path(value: &str) -> bool {
    if cfg!(windows) {
        let bytes = value.as_bytes();
        (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
            || value.starts_with("\\\\")
    } else {
        Path::new(value).is_absolute()
    }
}

pub(super) fn paths_equal(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
    } else {
        left == right
    }
}

pub(super) struct Candidate {
    pub(super) path: PathBuf,
    pub(super) edition: ShellEdition,
}
pub(super) struct Detection {
    pub(super) shells: Vec<Candidate>,
    pub(super) auto: Option<(usize, ShellSource)>,
}

pub(super) fn path_entries(env: &[(OsString, OsString)]) -> Vec<PathBuf> {
    let Some(value) = env_var(env, "PATH") else {
        return vec![];
    };
    if cfg!(windows) {
        value
            .to_string_lossy()
            .split(';')
            .map(|entry| strip_outer_quotes(entry.trim()))
            .filter(|entry| !entry.is_empty())
            .map(PathBuf::from)
            .collect()
    } else {
        std::env::split_paths(value)
            .filter(|entry| !entry.as_os_str().is_empty())
            .collect()
    }
}

pub(super) fn strip_outer_quotes(value: &str) -> &str {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

#[cfg(unix)]
pub(super) use unix as native;
#[cfg(unix)]
pub(super) mod unix {
    use super::*;
    use std::{
        ffi::CStr,
        os::unix::ffi::{OsStrExt, OsStringExt},
        time::Duration,
    };

    const TERMINATE_GRACE: Duration = Duration::from_secs(2);
    const POSIX_SHELLS: [(&str, ShellEdition); 5] = [
        ("bash", ShellEdition::Bash),
        ("zsh", ShellEdition::Zsh),
        ("sh", ShellEdition::Sh),
        ("dash", ShellEdition::Dash),
        ("ksh", ShellEdition::Ksh),
    ];

    pub fn home(env: &[(OsString, OsString)]) -> io::Result<PathBuf> {
        if let Some(home) = env_var(env, "HOME").filter(|home| !home.is_empty()) {
            return Ok(home.into());
        }
        passwd(|entry| entry.pw_dir)
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("cannot determine the home directory"))
    }

    fn passwd(field: impl Fn(&libc::passwd) -> *mut libc::c_char) -> Option<OsString> {
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        let mut result = std::ptr::null_mut();
        // SAFETY: the buffer outlives the entry fields read below.
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut result,
            )
        };
        let value = field(&entry);
        if status != 0 || result.is_null() || value.is_null() {
            return None;
        }
        // SAFETY: getpwuid_r stored a NUL-terminated string in the buffer.
        let bytes = unsafe { CStr::from_ptr(value) }.to_bytes().to_vec();
        (!bytes.is_empty()).then(|| OsString::from_vec(bytes))
    }

    fn executable(path: &Path) -> bool {
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: access only reads the NUL-terminated path.
        unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
    }

    fn edition(path: &Path) -> Option<ShellEdition> {
        let name = path.file_name()?.to_str()?;
        POSIX_SHELLS
            .iter()
            .find(|(shell, _)| *shell == name)
            .map(|(_, edition)| *edition)
    }

    pub fn detect(env: &[(OsString, OsString)]) -> Detection {
        let env_login = env_var(env, "SHELL")
            .and_then(OsStr::to_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let user_login = passwd(|entry| entry.pw_shell).map(PathBuf::from);
        let logins: Vec<PathBuf> = env_login.iter().chain(&user_login).cloned().collect();
        let supported_login = logins
            .iter()
            .find(|path| edition(path).is_some() && executable(path))
            .cloned();
        let mut shells: Vec<Candidate> = Vec::new();
        let mut add = |path: PathBuf| {
            if !path.is_absolute() || shells.iter().any(|shell| shell.path == path) {
                return;
            }
            if let Some(edition) = edition(&path)
                && executable(&path)
            {
                shells.push(Candidate { path, edition });
            }
        };
        logins.iter().cloned().for_each(&mut add);
        if let Ok(text) = std::fs::read_to_string("/etc/shells") {
            text.lines()
                .map(str::trim)
                .filter(|line| line.starts_with('/'))
                .for_each(|line| add(line.into()));
        }
        let entries = path_entries(env);
        for (name, _) in POSIX_SHELLS {
            add(Path::new("/bin").join(name));
            for entry in &entries {
                add(entry.join(name));
            }
        }
        let position = |found: &dyn Fn(&Candidate) -> bool| shells.iter().position(found);
        let auto = match &supported_login {
            Some(login) => position(&|shell| shell.path == *login).map(|i| (i, ShellSource::Login)),
            None => position(&|shell| shell.path == Path::new("/bin/bash"))
                .or_else(|| position(&|shell| shell.edition == ShellEdition::Bash))
                .or_else(|| position(&|shell| shell.path == Path::new("/bin/sh")))
                .or_else(|| position(&|shell| shell.edition == ShellEdition::Sh))
                .map(|i| (i, ShellSource::Fallback)),
        };
        Detection { shells, auto }
    }

    pub fn spawn(mut command: tokio::process::Command) -> io::Result<ProcessTree> {
        // SAFETY: setsid is async-signal-safe; the child leads a new session
        // and process group, so the tree is signalled through its group.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let child = command.spawn()?;
        Ok(ProcessTree {
            pid: child.id().expect("a just started child has a pid"),
            child,
            reaped: false,
            terminating: false,
            terminated: false,
            temporary: None,
        })
    }

    pub fn signal(pid: u32, signal: libc::c_int) {
        // SAFETY: plain syscall on the group this handle created.
        unsafe { libc::kill(-(pid as libc::pid_t), signal) };
    }

    pub fn kill_tree(pid: u32) {
        fn children(pid: u32) -> Vec<u32> {
            let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            else {
                return Vec::new();
            };
            text.split_whitespace()
                .filter_map(|value| value.parse().ok())
                .collect()
        }
        let mut pending = children(pid);
        let mut seen = Vec::new();
        while let Some(child) = pending.pop() {
            if seen.contains(&child) {
                continue;
            }
            seen.push(child);
            pending.extend(children(child));
            unsafe { libc::kill(-(child as libc::pid_t), libc::SIGKILL) };
            unsafe { libc::kill(child as libc::pid_t, libc::SIGKILL) };
        }
        unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
    }

    async fn group_gone(tree: &mut ProcessTree, pid: u32, within: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if !tree.reaped && tree.child.try_wait().ok().flatten().is_some() {
                tree.reaped = true;
            }
            // SAFETY: signal 0 only probes the group.
            let probe = unsafe { libc::kill(-(pid as libc::pid_t), 0) };
            if tree.reaped
                && probe == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn terminate(tree: &mut ProcessTree) -> io::Result<()> {
        let pid = tree.pid;
        if group_gone(tree, pid, Duration::ZERO).await {
            return Ok(());
        }
        signal(pid, libc::SIGTERM);
        if group_gone(tree, pid, TERMINATE_GRACE).await {
            return Ok(());
        }
        signal(pid, libc::SIGKILL);
        if group_gone(tree, pid, TERMINATE_GRACE).await {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "process group {pid} is still alive after SIGKILL"
        )))
    }
}

#[cfg(windows)]
pub(super) use windows as native;
#[cfg(windows)]
pub(super) mod windows {
    use super::super::process::WindowsProcess;
    use super::*;
    use std::{os::windows::ffi::OsStringExt, time::Duration};
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, GetLastError, HANDLE,
            INVALID_HANDLE_VALUE, STILL_ACTIVE,
        },
        System::{
            Com::CoTaskMemFree,
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
                JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
                JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
                JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_UI_RESTRICTIONS,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
                JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, GetExitCodeProcess, OpenProcess, OpenThread,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
                ResumeThread, THREAD_SUSPEND_RESUME, TerminateProcess,
            },
        },
        UI::Shell::{FOLDERID_Profile, SHGetKnownFolderPath},
    };

    pub fn kill_tree(pid: u32) {
        let _ = terminate_tree(pid);
    }

    pub fn process_alive(pid: u32) -> bool {
        // SAFETY: the process handle is closed below.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return GetLastError() != ERROR_INVALID_PARAMETER;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(process, &mut code);
            CloseHandle(process);
            ok == 0 || code == STILL_ACTIVE as u32
        }
    }

    pub fn tree_pids(pid: u32) -> Option<Vec<u32>> {
        // SAFETY: snapshot handle is closed below; entries are sized.
        let parents = unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut parents = Vec::new();
            if Process32FirstW(snapshot, &mut entry) == 0 {
                let error = GetLastError();
                CloseHandle(snapshot);
                let _ = error;
                return None;
            }
            loop {
                parents.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snapshot, &mut entry) == 0 {
                    if GetLastError() != ERROR_NO_MORE_FILES {
                        CloseHandle(snapshot);
                        return None;
                    }
                    break;
                }
            }
            CloseHandle(snapshot);
            parents
        };
        let mut tree = vec![pid];
        let mut index = 0;
        while index < tree.len() {
            let parent = tree[index];
            tree.extend(
                parents
                    .iter()
                    .filter(|(child, of)| *of == parent && !tree.contains(child))
                    .map(|(child, _)| *child)
                    .collect::<Vec<_>>(),
            );
            index += 1;
        }
        Some(tree)
    }

    pub fn tree_alive(pid: u32) -> bool {
        tree_pids(pid).is_none_or(|tree| tree.into_iter().any(process_alive))
    }

    const SHELL_PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
    const SHELL_PROBE_CONCURRENCY: usize = 4;
    const TERMINATE_CONFIRM: Duration = Duration::from_secs(5);

    pub fn home(env: &[(OsString, OsString)]) -> io::Result<PathBuf> {
        if let Some(home) = env_var(env, "USERPROFILE").filter(|home| !home.is_empty()) {
            return Ok(home.into());
        }
        let mut path = std::ptr::null_mut();
        // SAFETY: the returned buffer is freed with CoTaskMemFree below.
        let status =
            unsafe { SHGetKnownFolderPath(&FOLDERID_Profile, 0, std::ptr::null_mut(), &mut path) };
        if status != 0 || path.is_null() {
            return Err(io::Error::other("cannot determine the home directory"));
        }
        // SAFETY: the known folder path is NUL-terminated UTF-16.
        let home = unsafe {
            let length = (0..).take_while(|&i| *path.add(i) != 0).count();
            let value = OsString::from_wide(std::slice::from_raw_parts(path, length));
            CoTaskMemFree(path as *const _);
            value
        };
        Ok(home.into())
    }

    type Edition = ShellEdition;

    fn executable(path: &Path) -> bool {
        path.is_file()
    }

    fn var(env: &[(OsString, OsString)], names: &[&str]) -> Option<PathBuf> {
        names
            .iter()
            .find_map(|name| env_var(env, name))
            .and_then(OsStr::to_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    fn find_all_in_path(name: &str, env: &[(OsString, OsString)]) -> Vec<PathBuf> {
        let mut output = vec![];
        for directory in path_entries(env) {
            for extension in [".exe", ""] {
                let candidate = directory.join(format!("{name}{extension}"));
                if executable(&candidate) {
                    output.push(candidate);
                }
            }
        }
        output
    }

    fn program_roots(env: &[(OsString, OsString)]) -> Vec<PathBuf> {
        ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|name| var(env, &[name]))
            .collect()
    }

    fn git_root(executable_path: &Path) -> Option<PathBuf> {
        let mut current = executable_path.parent()?.to_path_buf();
        for _ in 0..4 {
            if executable(&current.join("cmd").join("git.exe"))
                && executable(&current.join("usr").join("bin").join("cygpath.exe"))
            {
                return Some(current);
            }
            current = current.parent()?.to_path_buf();
        }
        None
    }

    fn bundled_git_root(root: &Path, env: &[(OsString, OsString)]) -> bool {
        let Some(bundled) = var(env, &["DIMCODE_BUNDLED_GIT_BIN"]) else {
            return false;
        };
        let bundled_root = git_root(&bundled).or_else(|| {
            bundled
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        });
        bundled_root.is_some_and(|bundled| paths_equal(root, &bundled))
    }

    fn collect(env: &[(OsString, OsString)]) -> Vec<(PathBuf, Edition)> {
        let mut candidates: Vec<(PathBuf, Edition)> = vec![];
        let mut seen: Vec<String> = vec![];
        let mut add = |path: PathBuf, edition: Edition| {
            let Some(value) = path.to_str().map(|value| strip_outer_quotes(value.trim())) else {
                return;
            };
            if value.is_empty() {
                return;
            }
            let key = value.to_lowercase();
            if seen.contains(&key) {
                return;
            }
            seen.push(key);
            let path = PathBuf::from(value);
            if executable(&path) {
                candidates.push((path, edition));
            }
        };
        for path in find_all_in_path("pwsh", env) {
            add(path, Edition::Pwsh);
        }
        for root in program_roots(env) {
            let installations = root.join("PowerShell");
            if let Ok(entries) = std::fs::read_dir(&installations) {
                let mut directories: Vec<String> = entries
                    .flatten()
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .collect();
                directories.sort_by(|left, right| natural_order(right, left));
                for directory in directories {
                    add(
                        installations.join(directory).join("pwsh.exe"),
                        Edition::Pwsh,
                    );
                }
            }
        }
        for path in find_all_in_path("powershell", env) {
            add(path, Edition::WindowsPowershell);
        }
        let system_root = var(env, &["SystemRoot", "SYSTEMROOT", "windir", "WINDIR"]);
        if let Some(root) = &system_root {
            add(
                root.join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe"),
                Edition::WindowsPowershell,
            );
        }
        if let Some(comspec) = var(env, &["ComSpec", "COMSPEC"]) {
            add(comspec, Edition::Cmd);
        }
        if let Some(root) = &system_root {
            add(root.join("System32").join("cmd.exe"), Edition::Cmd);
        }
        for path in find_all_in_path("cmd", env) {
            add(path, Edition::Cmd);
        }
        let mut git_roots: Vec<PathBuf> = program_roots(env)
            .into_iter()
            .map(|root| root.join("Git"))
            .collect();
        if let Some(local) = var(env, &["LOCALAPPDATA", "LocalAppData"]) {
            git_roots.push(local.join("Programs").join("Git"));
        }
        for git in find_all_in_path("git", env) {
            if let Some(root) = git_root(&git) {
                git_roots.push(root);
            }
        }
        let mut unique: Vec<PathBuf> = vec![];
        for root in git_roots {
            if !unique.contains(&root) {
                unique.push(root);
            }
        }
        for root in unique {
            add(root.join("bin").join("bash.exe"), Edition::GitBash);
        }
        for path in find_all_in_path("bash", env) {
            add(path, Edition::GitBash);
        }
        candidates
    }

    fn natural_order(left: &str, right: &str) -> std::cmp::Ordering {
        let key = |value: &str| {
            value
                .split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect::<Vec<_>>()
        };
        key(left).cmp(&key(right)).then_with(|| left.cmp(right))
    }

    fn probe_args(edition: Edition) -> &'static [&'static str] {
        match edition {
            Edition::Pwsh => &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::Out.Write('DIMCODE_PWSH:' + $PSVersionTable.PSEdition + ':' + $PSVersionTable.PSVersion.Major)",
            ],
            Edition::WindowsPowershell => &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::Out.Write('DIMCODE_WINPS:' + $PSVersionTable.PSEdition + ':' + $PSVersionTable.PSVersion.Major)",
            ],
            Edition::Cmd => &["/d", "/s", "/v:off", "/c", "echo DIMCODE_CMD"],
            _ => &[
                "--noprofile",
                "--norc",
                "-c",
                "printf 'DIMCODE_GIT_BASH:%s' \"$MSYSTEM\"",
            ],
        }
    }

    fn probe_matches(edition: Edition, stdout: &str) -> bool {
        match edition {
            Edition::Pwsh => stdout
                .strip_prefix("DIMCODE_PWSH:Core:")
                .and_then(|major| major.parse::<u32>().ok())
                .is_some_and(|major| major >= 7),
            Edition::WindowsPowershell => stdout == "DIMCODE_WINPS:Desktop:5",
            Edition::Cmd => stdout == "DIMCODE_CMD",
            _ => stdout
                .strip_prefix("DIMCODE_GIT_BASH:")
                .is_some_and(|system| system.starts_with("MINGW") || system.starts_with("MSYS")),
        }
    }

    async fn probe(path: &Path, edition: Edition) -> bool {
        let mut command = tokio::process::Command::new(path);
        command
            .args(probe_args(edition))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true);
        let Ok(child) = command.spawn() else {
            return false;
        };
        match tokio::time::timeout(SHELL_PROBE_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(output)) if output.status.success() => {
                probe_matches(edition, String::from_utf8_lossy(&output.stdout).trim())
            }
            _ => false,
        }
    }

    pub async fn detect(env: &[(OsString, OsString)]) -> Detection {
        let collected = collect(env);
        let mut shells = vec![];
        for batch in collected.chunks(SHELL_PROBE_CONCURRENCY) {
            let probes = batch.iter().map(|(path, edition)| probe(path, *edition));
            for ((path, edition), passed) in batch
                .iter()
                .zip(futures_util::future::join_all(probes).await)
            {
                let accepted = passed
                    && (*edition != Edition::GitBash
                        || git_root(path).is_some_and(|root| !bundled_git_root(&root, env)));
                if accepted {
                    shells.push(Candidate {
                        path: path.clone(),
                        edition: *edition,
                    });
                }
            }
        }
        let auto = [Edition::Pwsh, Edition::WindowsPowershell, Edition::Cmd]
            .iter()
            .find_map(|edition| shells.iter().position(|shell| shell.edition == *edition))
            .map(|index| (index, ShellSource::Automatic));
        Detection { shells, auto }
    }

    pub struct Job(HANDLE);
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}
    impl Job {
        pub fn new() -> io::Result<Self> {
            // SAFETY: anonymous job with default security.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(handle);
            job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            Ok(job)
        }
        fn limit(&self, flags: u32) -> io::Result<()> {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = flags;
            // SAFETY: `info` has the size passed for this information class.
            let ok = unsafe {
                SetInformationJobObject(
                    self.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of_val(&info) as u32,
                )
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
        pub fn raw_handle(&self) -> HANDLE {
            self.0
        }
        pub fn restrict_ui(&self) -> io::Result<()> {
            let info = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                UIRestrictionsClass: JOB_OBJECT_UILIMIT_HANDLES
                    | JOB_OBJECT_UILIMIT_READCLIPBOARD
                    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                    | JOB_OBJECT_UILIMIT_GLOBALATOMS
                    | JOB_OBJECT_UILIMIT_DESKTOP
                    | JOB_OBJECT_UILIMIT_EXITWINDOWS,
            };
            // SAFETY: `self.0` is a live job handle and `info` has the size passed for this class.
            let ok = unsafe {
                SetInformationJobObject(
                    self.0,
                    JobObjectBasicUIRestrictions,
                    (&raw const info).cast(),
                    std::mem::size_of_val(&info) as u32,
                )
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
        pub fn keep_processes(&self) {
            let _ = self.limit(0);
        }
        pub fn assign(&self, pid: u32) -> io::Result<()> {
            // SAFETY: the process handle is closed below.
            unsafe {
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if process.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let ok = AssignProcessToJobObject(self.0, process);
                CloseHandle(process);
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        }
        pub fn terminate(&self, code: u32) -> io::Result<()> {
            // SAFETY: the job handle is live.
            if unsafe { TerminateJobObject(self.0, code) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        pub fn active_processes(&self) -> io::Result<u32> {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `info` has the size passed for this information class.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut _,
                    std::mem::size_of_val(&info) as u32,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(info.ActiveProcesses)
            }
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is owned and closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn resume(pid: u32) -> io::Result<()> {
        // SAFETY: snapshot handle is closed below; entries are sized.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed = false;
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        resumed |= ResumeThread(thread) != u32::MAX;
                        CloseHandle(thread);
                    }
                }
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
            if resumed {
                Ok(())
            } else {
                Err(io::Error::other("cannot resume the started process"))
            }
        }
    }

    pub fn terminate_tree(pid: u32) -> io::Result<()> {
        // SAFETY: snapshot handle is closed below; entries are sized.
        let parents = unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut parents = Vec::new();
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                parents.push((entry.th32ProcessID, entry.th32ParentProcessID));
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
            parents
        };
        let mut tree = vec![pid];
        let mut index = 0;
        while index < tree.len() {
            let parent = tree[index];
            tree.extend(
                parents
                    .iter()
                    .filter(|(child, of)| *of == parent && !tree.contains(child))
                    .map(|(child, _)| *child)
                    .collect::<Vec<_>>(),
            );
            index += 1;
        }
        for target in tree {
            // SAFETY: the process handle is closed right after use.
            unsafe {
                let process = OpenProcess(PROCESS_TERMINATE, 0, target);
                if !process.is_null() {
                    TerminateProcess(process, 1);
                    CloseHandle(process);
                }
            }
        }
        Ok(())
    }

    pub fn spawn(mut command: tokio::process::Command) -> io::Result<ProcessTree> {
        let job = Job::new()?;
        command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let mut child = command.spawn()?;
        let attached = (|| {
            let handle = child
                .raw_handle()
                .ok_or_else(|| io::Error::other("started process has no handle"))?;
            // SAFETY: both handles are live.
            if unsafe { AssignProcessToJobObject(job.0, handle as HANDLE) } == 0 {
                return Err(io::Error::last_os_error());
            }
            resume(child.id().unwrap_or_default())
        })();
        if let Err(error) = attached {
            let _ = child.start_kill();
            return Err(error);
        }
        Ok(ProcessTree {
            child: WindowsProcess::Tokio { child, job },
            reaped: false,
            terminating: false,
            terminated: false,
            temporary: None,
        })
    }

    pub async fn terminate(tree: &mut ProcessTree) -> io::Result<()> {
        match &mut tree.child {
            WindowsProcess::Tokio { job, .. } | WindowsProcess::Sandboxed { job, .. } => {
                job.terminate(1)?;
                tree.wait().await?;
                let deadline = tokio::time::Instant::now() + TERMINATE_CONFIRM;
                while match &tree.child {
                    WindowsProcess::Tokio { job, .. } | WindowsProcess::Sandboxed { job, .. } => {
                        job.active_processes()?
                    }
                    WindowsProcess::Mxc(_) => 0,
                } > 0
                {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(io::Error::other("job processes are still alive"));
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Ok(())
            }
            WindowsProcess::Mxc(child) => {
                child.terminate().await?;
                tree.reaped = true;
                Ok(())
            }
        }
    }
}
