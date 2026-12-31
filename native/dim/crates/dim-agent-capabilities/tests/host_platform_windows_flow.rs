use base64::Engine;
use dim_agent_capabilities::agent_loop::execution_prompt as prompt;
use dim_agent_capabilities::host_platform::execution_settings::{ExecutionSettings, Switches};
use dim_agent_capabilities::host_platform::*;
use dim_agent_types::{
    PermissionPreset,
    grant::{GrantKind, GrantMode},
};
use std::{
    ffi::OsString,
    io::Read,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, GetLastError, HLOCAL, LocalFree,
        STILL_ACTIVE,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetSecurityDescriptorControl, INHERITED_ACE, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    },
    System::{
        SystemServices::ACCESS_ALLOWED_ACE_TYPE,
        Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

fn platform() -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches::default())));
    testing::platform_with(facts)
}

fn request(
    script: &str,
    timeout: Duration,
    stdout_limit: usize,
    write: &std::path::Path,
) -> ConfinedRequest {
    let executable = std::env::var_os("ComSpec")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
    ConfinedRequest {
        program: executable.to_str().expect("ComSpec is UTF-8").to_owned(),
        args: ["/d", "/s", "/v:off", "/c", script]
            .into_iter()
            .map(OsString::from)
            .map(|arg| arg.to_str().expect("argument is UTF-8").to_owned())
            .collect(),
        read: Vec::new(),
        write: vec![write.to_str().expect("temporary path is UTF-8").to_owned()],
        env: Default::default(),
        timeout_ms: timeout.as_millis() as u64,
        output_limit: OutputLimits {
            stdout: stdout_limit,
            stderr: 1024,
        },
        services: SystemServices::None,
    }
}

fn cancelled(token: &CancellationToken) -> dim_agent_capabilities::host::CancelledFn {
    let token = token.clone();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

#[tokio::test]
async fn a_helper_without_a_backend_reports_no_confinement_and_keeps_every_limit() {
    let write = std::env::temp_dir().join(format!("dim-confined-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&write).unwrap();
    let platform = platform();

    let ok = platform
        .spawn_confined(
            request("echo ok", Duration::from_secs(30), 1024, &write),
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(ok.status, Some(0));
    assert!(!ok.confined, "Windows cannot confine a host-owned helper");
    let stdout = base64::engine::general_purpose::STANDARD
        .decode(&ok.stdout)
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&stdout).trim(), "ok");

    let timed = platform
        .spawn_confined(
            request(
                "ping -n 61 127.0.0.1 >nul",
                Duration::from_millis(300),
                1024,
                &write,
            ),
            cancelled(&CancellationToken::new()),
        )
        .await;
    assert!(
        matches!(timed, Err(HostPlatformError::TimedOut)),
        "{:?}",
        timed.err()
    );

    let flooded = platform
        .spawn_confined(
            request(
                "for /L %i in (1,1,100000) do @echo 01234567890123456789",
                Duration::from_secs(30),
                1024,
                &write,
            ),
            cancelled(&CancellationToken::new()),
        )
        .await;
    assert!(
        matches!(
            flooded,
            Err(HostPlatformError::OutputLimit {
                stream: ConfinedStream::Stdout
            })
        ),
        "{:?}",
        flooded.err()
    );

    let cancel = CancellationToken::new();
    let cancel_task = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(
        platform.spawn_confined(
            request(
                "ping -n 61 127.0.0.1 >nul",
                Duration::from_secs(30),
                1024,
                &write,
            ),
            cancelled(&cancel),
        ),
        cancel_task,
    );
    assert!(
        matches!(result, Err(HostPlatformError::Cancelled)),
        "{:?}",
        result.err()
    );
    let _ = std::fs::remove_dir_all(&write);
}

#[tokio::test]
async fn agent_exec_filters_sentinel_and_keeps_windows_essentials() {
    let dir = std::env::temp_dir().join(format!("dim-win-env-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    for key in ["SystemRoot", "ComSpec", "PATHEXT", "USERPROFILE", "TEMP"] {
        if !facts.env.iter().any(|(k, _)| k.eq_ignore_ascii_case(key)) {
            facts
                .env
                .push((key.into(), format!("C:\\synthetic\\{key}").into()));
        }
    }
    facts
        .env
        .push(("DIM_SENTINEL_TOKEN".into(), "synthetic-win-1".into()));
    facts
        .env
        .push(("DIM_OPTIN_VAR".into(), "synthetic-win-optin".into()));
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
        sandbox: false,
        network: false,
        strict: false,
        env: vec!["DIM_OPTIN_VAR".into()],
    })));
    let platform = testing::platform_with(facts);
    let comspec =
        std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
    platform
        .spawn(
            SpawnRequest {
                task_id: "win-env".into(),
                command: String::new(),
                program: Some(comspec),
                args: vec!["/d".into(), "/s".into(), "/c".into(), "set".into()],
                cwd: dir.to_string_lossy().into_owned(),
                workspace: dir.to_string_lossy().into_owned(),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: dir.to_string_lossy().into_owned(),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "win-env".into(),
                timeout_ms: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    let output = reply.text.unwrap_or_default();
    assert!(!output.contains("DIM_SENTINEL_TOKEN"), "{output}");
    assert!(!output.contains("synthetic-win-1"), "{output}");
    assert!(
        output.contains("DIM_OPTIN_VAR=synthetic-win-optin"),
        "{output}"
    );
    assert!(output.contains("TERM=dumb"), "{output}");
    assert!(output.to_ascii_uppercase().contains("COMSPEC="), "{output}");
    platform
        .settle(TaskRequest {
            task_id: "win-env".into(),
        })
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

fn write_restricted_platform(product_home: &Path, switches: Switches) -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(switches)));
    let platform = testing::with_product_home(testing::platform_with(facts), product_home);
    testing::with_windows_write_restricted(platform)
}

fn find_windows_exe(candidates: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for name in candidates {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn powershell_exe() -> String {
    if let Some(found) = find_windows_exe(&["pwsh.exe", "powershell.exe"]) {
        return found.to_string_lossy().into_owned();
    }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    PathBuf::from(root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
        .to_string_lossy()
        .into_owned()
}

fn comspec_exe() -> String {
    std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())
}

async fn run_spawn(
    platform: &HostPlatform,
    task_id: &str,
    program: String,
    args: Vec<String>,
    cwd: &Path,
    workspace: &Path,
    roots: Vec<String>,
    grants: Vec<SandboxGrant>,
    output_dir: &Path,
) -> Result<WaitReply, HostPlatformError> {
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.into(),
                command: String::new(),
                program: Some(program),
                args,
                cwd: cwd.to_string_lossy().into_owned(),
                workspace: workspace.to_string_lossy().into_owned(),
                roots,
                grants,
                output_dir: output_dir.to_string_lossy().into_owned(),
                timeout_ms: Some(30_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await?;
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.into(),
                timeout_ms: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await?;
    platform
        .settle(TaskRequest {
            task_id: task_id.into(),
        })
        .await?;
    Ok(reply)
}

struct DaclSnapshot {
    protected: bool,
    ace_count: u32,
    inherited_count: u32,
    has_sid: bool,
}

fn inspect_dacl(path: &Path, sid_str: Option<&str>) -> DaclSnapshot {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated UTF-16; `sd` is freed below with `LocalFree`.
    let code = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    assert_eq!(code, ERROR_SUCCESS, "GetNamedSecurityInfoW failed: {code}");
    let mut control: u16 = 0;
    let mut revision: u32 = 0;
    // SAFETY: `sd` is a valid security descriptor returned by `GetNamedSecurityInfoW`.
    assert_ne!(
        unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) },
        0
    );
    let protected = (control & SE_DACL_PROTECTED) != 0;
    let mut info = ACL_SIZE_INFORMATION::default();
    if !dacl.is_null() {
        // SAFETY: `dacl` is a valid non-null ACL inside `sd`.
        assert_ne!(
            unsafe {
                GetAclInformation(
                    dacl,
                    (&raw mut info).cast(),
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                )
            },
            0
        );
    }
    let mut target_sid: PSID = ptr::null_mut();
    if let Some(sid) = sid_str {
        let sid_wide: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `sid_wide` is NUL-terminated UTF-16; `target_sid` is freed below.
        assert_ne!(
            unsafe { ConvertStringSidToSidW(sid_wide.as_ptr(), &mut target_sid) },
            0
        );
    }
    let mut inherited_count = 0;
    let mut has_sid = false;
    for index in 0..info.AceCount {
        let mut ace_ptr: *mut std::ffi::c_void = ptr::null_mut();
        // SAFETY: `index < info.AceCount` for the live ACL `dacl`.
        if unsafe { GetAce(dacl, index, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
            continue;
        }
        // SAFETY: every ACE begins with `ACE_HEADER`.
        let header = unsafe { &*ace_ptr.cast::<ACE_HEADER>() };
        if header.AceFlags & INHERITED_ACE as u8 != 0 {
            inherited_count += 1;
        }
        if !target_sid.is_null() && u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE {
            // SAFETY: `ACCESS_ALLOWED_ACE_TYPE` matches `ACCESS_ALLOWED_ACE`.
            let ace = unsafe { &*ace_ptr.cast::<ACCESS_ALLOWED_ACE>() };
            let ace_sid = (&raw const ace.SidStart).cast_mut().cast();
            // SAFETY: both SID pointers are valid.
            if unsafe { EqualSid(ace_sid, target_sid) } != 0 {
                has_sid = true;
            }
        }
    }
    if !target_sid.is_null() {
        // SAFETY: `target_sid` was allocated by `ConvertStringSidToSidW`.
        unsafe { LocalFree(target_sid as HLOCAL) };
    }
    if !sd.is_null() {
        // SAFETY: `sd` was allocated by `GetNamedSecurityInfoW`.
        unsafe { LocalFree(sd as HLOCAL) };
    }
    DaclSnapshot {
        protected,
        ace_count: info.AceCount,
        inherited_count,
        has_sid,
    }
}

fn protect_dacl(path: &Path) {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated UTF-16; `sd` is freed below with `LocalFree`.
    let code = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    assert_eq!(code, ERROR_SUCCESS, "GetNamedSecurityInfoW failed: {code}");
    // SAFETY: `wide` and `dacl` are valid for `SetNamedSecurityInfoW`.
    let set_code = unsafe {
        SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    if !sd.is_null() {
        // SAFETY: `sd` was allocated by `GetNamedSecurityInfoW`.
        unsafe { LocalFree(sd as HLOCAL) };
    }
    assert_eq!(
        set_code, ERROR_SUCCESS,
        "SetNamedSecurityInfoW failed: {set_code}"
    );
}

fn process_alive(pid: u32) -> bool {
    // SAFETY: `process` handle is closed before returning.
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

#[tokio::test]
async fn write_restricted_runs_cmd_powershell_and_git_via_pipe_and_conpty() {
    let base = std::env::temp_dir().join(format!("dim-win-wr-run-{}", uuid::Uuid::new_v4()));
    let home = base.join("home");
    let workspace = base.join("workspace");
    let sibling = base.join("sibling");
    let output_dir = base.join("output");
    for dir in [&home, &workspace, &sibling, &output_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let platform = write_restricted_platform(
        &home,
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        },
    );
    assert!(
        matches!(platform.sandbox_backend(), SandboxBackend::WriteOnly { .. }),
        "{:?}",
        platform.sandbox_backend()
    );
    let roots = vec![workspace.to_string_lossy().into_owned()];

    let cmd_reply = run_spawn(
        &platform,
        "wr-cmd",
        comspec_exe(),
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            "echo cmd-ok & echo nul-test > nul & echo TEMP=%TEMP%".into(),
        ],
        &workspace,
        &workspace,
        roots.clone(),
        Vec::new(),
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(cmd_reply.exit_code, Some(0), "{cmd_reply:?}");
    let cmd_text = cmd_reply.text.unwrap_or_default();
    assert!(cmd_text.contains("cmd-ok"), "{cmd_text}");
    let reported_temp = cmd_text
        .lines()
        .find_map(|line| line.trim().strip_prefix("TEMP="))
        .expect("TEMP printed")
        .trim()
        .to_owned();
    assert!(
        reported_temp.contains("dim-isolated-"),
        "expected isolated TEMP: {reported_temp}"
    );
    for _ in 0..40 {
        if !Path::new(&reported_temp).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !Path::new(&reported_temp).exists(),
        "isolated TEMP should be cleaned up: {reported_temp}"
    );

    let exit_259_reply = run_spawn(
        &platform,
        "wr-cmd-259",
        comspec_exe(),
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            "exit /b 259".into(),
        ],
        &workspace,
        &workspace,
        roots.clone(),
        Vec::new(),
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(
        exit_259_reply.status,
        WaitStatus::Exited,
        "{exit_259_reply:?}"
    );
    assert_eq!(exit_259_reply.exit_code, Some(259), "{exit_259_reply:?}");

    let ps_reply = run_spawn(
        &platform,
        "wr-ps",
        powershell_exe(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "Write-Output 'ps-ok'".into(),
        ],
        &workspace,
        &workspace,
        roots.clone(),
        Vec::new(),
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(ps_reply.exit_code, Some(0), "{ps_reply:?}");
    assert!(
        ps_reply.text.unwrap_or_default().contains("ps-ok"),
        "expected ps-ok"
    );

    let git_exe = find_windows_exe(&["git.exe"])
        .expect("git.exe must be installed on the Windows CI runner")
        .to_string_lossy()
        .into_owned();
    let git_init = run_spawn(
        &platform,
        "wr-git-init",
        git_exe.clone(),
        vec!["-c".into(), "safe.directory=*".into(), "init".into()],
        &workspace,
        &workspace,
        roots.clone(),
        Vec::new(),
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(git_init.exit_code, Some(0), "{git_init:?}");
    let git_status = run_spawn(
        &platform,
        "wr-git-status",
        git_exe,
        vec![
            "-c".into(),
            "safe.directory=*".into(),
            "status".into(),
            "--short".into(),
        ],
        &workspace,
        &workspace,
        roots.clone(),
        Vec::new(),
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(git_status.exit_code, Some(0), "{git_status:?}");

    let conpty_out = workspace.join("conpty-ok.txt");
    let sibling_blocked = sibling.join("conpty-blocked.txt");
    platform
        .shell(ShellRequest {
            task_id: "wr-conpty-shell".into(),
            cwd: workspace.to_string_lossy().into_owned(),
            workspace: workspace.to_string_lossy().into_owned(),
            roots: roots.clone(),
            grants: Vec::new(),
            output_dir: output_dir.to_string_lossy().into_owned(),
            cols: 500,
            rows: 50,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();

    for _ in 0..100 {
        let tail = platform
            .tail(TaskRequest {
                task_id: "wr-conpty-shell".into(),
            })
            .await
            .unwrap();
        if tail.text.contains('>') {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let start_marker = "__DIM_START_11112222_33334444__";
    let end_marker = "__DIM_END_55556666_77778888__";
    let script = format!(
        "Write-Output ('__DIM_START_11112222_' + '33334444__'); \
         [System.IO.File]::WriteAllText('{}', 'from-conpty'); \
         $blocked = $false; \
         try {{ [System.IO.File]::WriteAllText('{}', 'escape') }} catch [System.UnauthorizedAccessException] {{ $blocked = $true }}; \
         Write-Output ('CONPTY_BLOCKED=' + $blocked); \
         Write-Output ('__DIM_END_55556666_' + '77778888__' + '0')\r\n",
        conpty_out.display(),
        sibling_blocked.display(),
    );
    platform
        .write(ShellWrite {
            task_id: "wr-conpty-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(script.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "wr-conpty-cmd".into(),
                start_marker: start_marker.into(),
                end_marker: end_marker.into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let cmd_wait = platform
        .wait(
            WaitRequest {
                task_id: "wr-conpty-cmd".into(),
                timeout_ms: Some(20_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    let shell_tail = platform
        .tail(TaskRequest {
            task_id: "wr-conpty-shell".into(),
        })
        .await
        .ok()
        .map(|tail| tail.text)
        .unwrap_or_default();
    assert_eq!(
        cmd_wait.status,
        WaitStatus::Exited,
        "{cmd_wait:?}\nshell tail:\n{shell_tail}"
    );
    assert!(
        cmd_wait.preview.contains("CONPTY_BLOCKED=True"),
        "{cmd_wait:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&conpty_out).unwrap().trim(),
        "from-conpty"
    );
    assert!(
        !sibling_blocked.exists(),
        "ConPTY shell must not write outside workspace"
    );
    platform
        .kill(TaskRequest {
            task_id: "wr-conpty-shell".into(),
        })
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "wr-conpty-cmd".into(),
        })
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "wr-conpty-shell".into(),
        })
        .await
        .unwrap();

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn write_restricted_enforces_workspace_temp_grants_and_blocks_outside_and_junctions() {
    let base = std::env::temp_dir().join(format!("dim-win-wr-acl-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let base_canonical = std::fs::canonicalize(&base).unwrap();
    let base = PathBuf::from(
        base_canonical
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned(),
    );
    let home = base.join("dimcode-home");
    let workspace = base.join("workspace");
    let sibling = base.join("sibling");
    let granted_dir = base.join("granted-dir");
    let file_grant_parent = base.join("file-grant-parent");
    let output_dir = base.join("output");
    for dir in [
        &home,
        &workspace,
        &sibling,
        &granted_dir,
        &file_grant_parent,
        &output_dir,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let granted_file = file_grant_parent.join("allowed.txt");
    let ungranted_sibling_file = file_grant_parent.join("denied.txt");
    std::fs::write(&granted_file, "initial").unwrap();

    let junction = workspace.join("escape-junction");
    let mklink = std::process::Command::new(comspec_exe())
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&sibling)
        .output()
        .unwrap();
    assert!(
        mklink.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&mklink.stderr)
    );

    let reparse_err =
        testing::ensure_write_root_ace_raw(&junction, "S-1-5-21-1-2-3-4", true).unwrap_err();
    assert_eq!(
        reparse_err.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{reparse_err:?}"
    );

    let platform = write_restricted_platform(
        &home,
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        },
    );
    let grants = vec![
        SandboxGrant {
            path: granted_dir.to_string_lossy().into_owned(),
            kind: GrantKind::Dir,
            mode: GrantMode::Write,
        },
        SandboxGrant {
            path: granted_file.to_string_lossy().into_owned(),
            kind: GrantKind::File,
            mode: GrantMode::Write,
        },
        SandboxGrant {
            path: home.to_string_lossy().into_owned(),
            kind: GrantKind::Dir,
            mode: GrantMode::Write,
        },
    ];
    let ws_file = workspace.join("ws.txt");
    let out_file = output_dir.join("child-output.txt");
    let gd_file = granted_dir.join("gd.txt");
    let sibling_file = sibling.join("escape.txt");
    let home_file = home.join("tamper.txt");
    let junction_file = junction.join("via-junction.txt");
    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
         function Check([string]$name, [scriptblock]$op) {{ \
           try {{ & $op; Write-Output ($name + '=OK') }} \
           catch {{ $ex = $_.Exception.GetBaseException(); Write-Output ($name + '=DENIED:' + $ex.GetType().Name + ':' + $ex.Message) }} \
         }}; \
         Check 'WS' {{ [System.IO.File]::WriteAllText('{}', 'ws') }}; \
         Check 'OUT' {{ [System.IO.File]::WriteAllText('{}', 'out') }}; \
         Check 'TEMP' {{ [System.IO.File]::WriteAllText((Join-Path $env:TEMP 't.txt'), 'tmp') }}; \
         Check 'GDIR' {{ [System.IO.File]::WriteAllText('{}', 'gd') }}; \
         Check 'GFILE' {{ [System.IO.File]::WriteAllText('{}', 'gf') }}; \
         Check 'GFILE_SIB' {{ [System.IO.File]::WriteAllText('{}', 'no') }}; \
         Check 'SIBLING' {{ [System.IO.File]::WriteAllText('{}', 'no') }}; \
         Check 'DIMHOME' {{ [System.IO.File]::WriteAllText('{}', 'no') }}; \
         Check 'JUNCTION' {{ [System.IO.File]::WriteAllText('{}', 'no') }}",
        ws_file.display(),
        out_file.display(),
        gd_file.display(),
        granted_file.display(),
        ungranted_sibling_file.display(),
        sibling_file.display(),
        home_file.display(),
        junction_file.display(),
    );
    let reply = run_spawn(
        &platform,
        "wr-boundaries",
        powershell_exe(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            script,
        ],
        &workspace,
        &workspace,
        vec![workspace.to_string_lossy().into_owned()],
        grants,
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(reply.exit_code, Some(0), "{reply:?}");
    let out = reply.text.unwrap_or_default();
    assert!(out.contains("WS=OK"), "{out}");
    assert!(out.contains("OUT=OK"), "{out}");
    assert!(out.contains("TEMP=OK"), "{out}");
    assert!(out.contains("GDIR=OK"), "{out}");
    assert!(out.contains("GFILE=OK"), "{out}");
    assert!(
        out.contains("GFILE_SIB=DENIED:UnauthorizedAccessException"),
        "{out}"
    );
    assert!(
        out.contains("SIBLING=DENIED:UnauthorizedAccessException"),
        "{out}"
    );
    assert!(
        out.contains("DIMHOME=DENIED:UnauthorizedAccessException"),
        "{out}"
    );
    assert!(
        out.contains("JUNCTION=DENIED:UnauthorizedAccessException"),
        "{out}"
    );

    assert_eq!(std::fs::read_to_string(&ws_file).unwrap().trim(), "ws");
    assert_eq!(std::fs::read_to_string(&out_file).unwrap().trim(), "out");
    assert_eq!(std::fs::read_to_string(&gd_file).unwrap().trim(), "gd");
    assert_eq!(std::fs::read_to_string(&granted_file).unwrap().trim(), "gf");
    assert!(!ungranted_sibling_file.exists());
    assert!(!sibling_file.exists());
    assert!(!home_file.exists());
    assert!(!sibling.join("via-junction.txt").exists());

    let store_json =
        std::fs::read_to_string(home.join("sandbox").join("windows-cap-sids.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&store_json).unwrap();
    let roots_map = parsed["roots"].as_object().unwrap();
    assert!(
        roots_map
            .values()
            .all(|v| v.as_str().is_some_and(|sid| sid.starts_with("S-1-5-21-"))),
        "{store_json}"
    );
    assert!(
        !roots_map.keys().any(|key| key.contains("dim-isolated-")),
        "ephemeral TEMP must not persist in SID store: {store_json}"
    );
    let distinct: std::collections::HashSet<&str> = roots_map
        .values()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert_eq!(
        distinct.len(),
        roots_map.len(),
        "each write root must have its own Capability SID: {store_json}"
    );

    let _ = std::fs::remove_dir(&junction);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn write_restricted_preserves_dacl_inheritance_and_protected_flag_across_stamp_and_revoke() {
    let base = std::env::temp_dir().join(format!("dim-win-wr-dacl-{}", uuid::Uuid::new_v4()));
    let home = base.join("home");
    let inherited_dir = base.join("inherited");
    let protected_dir = base.join("protected");
    let output_dir = base.join("output");
    for dir in [&home, &inherited_dir, &protected_dir, &output_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    protect_dacl(&protected_dir);

    let inherited_before = inspect_dacl(&inherited_dir, None);
    let protected_before = inspect_dacl(&protected_dir, None);
    assert!(
        !inherited_before.protected,
        "inherited_dir should start unprotected"
    );
    assert!(
        protected_before.protected,
        "protected_dir should start protected"
    );

    let platform = write_restricted_platform(
        &home,
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        },
    );
    let reply = run_spawn(
        &platform,
        "wr-dacl-run",
        powershell_exe(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            format!(
                "Set-Content -LiteralPath '{}' -Value 'a'; Set-Content -LiteralPath '{}' -Value 'b'",
                inherited_dir.join("a.txt").display(),
                protected_dir.join("b.txt").display(),
            ),
        ],
        &inherited_dir,
        &inherited_dir,
        vec![
            inherited_dir.to_string_lossy().into_owned(),
            protected_dir.to_string_lossy().into_owned(),
        ],
        Vec::new(),
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(reply.exit_code, Some(0), "{reply:?}");

    let store_json =
        std::fs::read_to_string(home.join("sandbox").join("windows-cap-sids.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&store_json).unwrap();
    let roots_map = parsed["roots"].as_object().unwrap();
    let lookup_sid = |dir: &Path| -> String {
        let target = std::fs::canonicalize(dir).unwrap();
        let needle = target
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_ascii_lowercase();
        roots_map
            .get(&needle)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("missing sid for {needle} in {store_json}"))
            .to_owned()
    };
    let inherited_sid = lookup_sid(&inherited_dir);
    let protected_sid = lookup_sid(&protected_dir);

    let inherited_stamped = inspect_dacl(&inherited_dir, Some(&inherited_sid));
    let protected_stamped = inspect_dacl(&protected_dir, Some(&protected_sid));
    assert!(!inherited_stamped.protected);
    assert!(protected_stamped.protected);
    assert!(inherited_stamped.has_sid);
    assert!(protected_stamped.has_sid);
    assert_eq!(
        inherited_stamped.inherited_count,
        inherited_before.inherited_count
    );
    assert!(inherited_stamped.ace_count >= inherited_before.ace_count + 1);
    assert!(protected_stamped.ace_count >= protected_before.ace_count + 1);

    assert!(testing::revoke_write_root_ace(&home, &inherited_dir).unwrap());
    assert!(testing::revoke_write_root_ace(&home, &protected_dir).unwrap());

    let inherited_after = inspect_dacl(&inherited_dir, Some(&inherited_sid));
    let protected_after = inspect_dacl(&protected_dir, Some(&protected_sid));
    assert!(!inherited_after.protected);
    assert!(protected_after.protected);
    assert!(!inherited_after.has_sid);
    assert!(!protected_after.has_sid);
    assert_eq!(inherited_after.ace_count, inherited_before.ace_count);
    assert_eq!(protected_after.ace_count, protected_before.ace_count);
    assert_eq!(
        inherited_after.inherited_count,
        inherited_before.inherited_count
    );
    testing::restricted_token_default_dacl_preserves_existing_aces().unwrap();

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn write_restricted_revokes_via_host_platform_and_prunes_deleted_root() {
    let base = std::env::temp_dir().join(format!("dim-win-wr-revoke-{}", uuid::Uuid::new_v4()));
    let home = base.join("home");
    let workspace = base.join("workspace");
    let granted_dir = base.join("granted-dir");
    let granted_file_parent = base.join("granted-file-parent");
    let deleted_dir = base.join("deleted-dir");
    let output_dir = base.join("output");
    for dir in [
        &home,
        &workspace,
        &granted_dir,
        &granted_file_parent,
        &deleted_dir,
        &output_dir,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let granted_file = granted_file_parent.join("target.txt");
    std::fs::write(&granted_file, "before").unwrap();

    let platform = write_restricted_platform(
        &home,
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        },
    );
    let grants = vec![
        SandboxGrant {
            path: granted_dir.to_string_lossy().into_owned(),
            kind: GrantKind::Dir,
            mode: GrantMode::Write,
        },
        SandboxGrant {
            path: granted_file.to_string_lossy().into_owned(),
            kind: GrantKind::File,
            mode: GrantMode::Write,
        },
        SandboxGrant {
            path: deleted_dir.to_string_lossy().into_owned(),
            kind: GrantKind::Dir,
            mode: GrantMode::Write,
        },
    ];
    let reply = run_spawn(
        &platform,
        "wr-revoke-host-platform",
        comspec_exe(),
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            "echo stamped".into(),
        ],
        &workspace,
        &workspace,
        vec![workspace.to_string_lossy().into_owned()],
        grants,
        &output_dir,
    )
    .await
    .unwrap();
    assert_eq!(reply.exit_code, Some(0), "{reply:?}");

    let store_path = home.join("sandbox").join("windows-cap-sids.json");
    let read_roots = || -> serde_json::Map<String, serde_json::Value> {
        let raw = std::fs::read_to_string(&store_path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        parsed["roots"].as_object().unwrap().clone()
    };
    let canonical_key = |path: &Path| -> String {
        std::fs::canonicalize(path)
            .unwrap()
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_ascii_lowercase()
    };

    let dir_key = canonical_key(&granted_dir);
    let file_key = canonical_key(&granted_file);
    let deleted_key = canonical_key(&deleted_dir);
    let initial_roots = read_roots();
    let dir_sid = initial_roots[&dir_key].as_str().unwrap().to_owned();
    let file_sid = initial_roots[&file_key].as_str().unwrap().to_owned();
    assert!(initial_roots.contains_key(&deleted_key));
    assert!(inspect_dacl(&granted_dir, Some(&dir_sid)).has_sid);
    assert!(inspect_dacl(&granted_file, Some(&file_sid)).has_sid);

    let junction = base.join("granted-junction");
    let mklink = std::process::Command::new(comspec_exe())
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&granted_dir)
        .output()
        .unwrap();
    assert!(
        mklink.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&mklink.stderr)
    );
    let junction_err = revoke_sandbox_write_root(&platform, &junction).unwrap_err();
    assert_eq!(
        junction_err.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{junction_err:?}"
    );
    assert!(inspect_dacl(&granted_dir, Some(&dir_sid)).has_sid);
    assert!(read_roots().contains_key(&dir_key));
    let _ = std::fs::remove_dir(&junction);

    assert!(revoke_sandbox_write_root(&platform, &granted_dir).unwrap());
    assert!(!inspect_dacl(&granted_dir, Some(&dir_sid)).has_sid);
    assert!(!read_roots().contains_key(&dir_key));
    assert!(!revoke_sandbox_write_root(&platform, &granted_dir).unwrap());

    assert!(revoke_sandbox_write_root(&platform, &granted_file).unwrap());
    assert!(!inspect_dacl(&granted_file, Some(&file_sid)).has_sid);
    assert!(!read_roots().contains_key(&file_key));

    std::fs::remove_dir_all(&deleted_dir).unwrap();
    assert!(!revoke_sandbox_write_root(&platform, &deleted_dir).unwrap());
    assert!(
        !read_roots().contains_key(&deleted_key),
        "deleted directory entry must be pruned from windows-cap-sids.json"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn write_restricted_refuses_network_off_and_reports_truthful_prompt_boundary() {
    let base = std::env::temp_dir().join(format!("dim-win-wr-net-{}", uuid::Uuid::new_v4()));
    let home = base.join("home");
    let workspace = base.join("workspace");
    let output_dir = base.join("output");
    for dir in [&home, &workspace, &output_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let net_off_switches = Switches {
        sandbox: true,
        network: false,
        strict: false,
        env: Vec::new(),
    };
    let platform_net_off = write_restricted_platform(&home, net_off_switches.clone());
    let sentinel = workspace.join("must-not-exist.txt");

    let spawn_err = match platform_net_off
        .spawn(
            SpawnRequest {
                task_id: "wr-net-off-pipe".into(),
                command: String::new(),
                program: Some(comspec_exe()),
                args: vec![
                    "/d".into(),
                    "/s".into(),
                    "/v:off".into(),
                    "/c".into(),
                    format!(r#"echo leaked > "{}""#, sentinel.display()),
                ],
                cwd: workspace.to_string_lossy().into_owned(),
                workspace: workspace.to_string_lossy().into_owned(),
                roots: vec![workspace.to_string_lossy().into_owned()],
                grants: Vec::new(),
                output_dir: output_dir.to_string_lossy().into_owned(),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await
    {
        Ok(_) => panic!("network=false pipe launch must fail closed"),
        Err(error) => error,
    };
    match spawn_err {
        HostPlatformError::IsolationUnavailable(reason) => {
            assert!(
                reason.contains("network-off") && reason.contains("write-only"),
                "{reason}"
            );
        }
        other => panic!("expected IsolationUnavailable, got {other:?}"),
    }
    assert!(
        !sentinel.exists(),
        "failed sandboxed launch must never retry unsandboxed"
    );

    let shell_err = match platform_net_off
        .shell(ShellRequest {
            task_id: "wr-net-off-pty".into(),
            cwd: workspace.to_string_lossy().into_owned(),
            workspace: workspace.to_string_lossy().into_owned(),
            roots: vec![workspace.to_string_lossy().into_owned()],
            grants: Vec::new(),
            output_dir: output_dir.to_string_lossy().into_owned(),
            cols: 120,
            rows: 30,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
    {
        Ok(_) => panic!("network=false ConPTY launch must fail closed"),
        Err(error) => error,
    };
    assert!(
        matches!(shell_err, HostPlatformError::IsolationUnavailable(_)),
        "{shell_err:?}"
    );

    let info = platform_net_off.info().await.unwrap();
    assert!(
        matches!(info.backend, SandboxBackend::WriteOnly { .. }),
        "{:?}",
        info.backend
    );

    let refused_snapshot = prompt::snapshot_for_test(
        &net_off_switches,
        Some(&platform_net_off),
        PermissionPreset::WorkspaceWrite,
    );
    assert!(
        refused_snapshot.contains("New local commands are refused")
            && refused_snapshot.contains("network-off"),
        "{refused_snapshot}"
    );

    let net_on_switches = Switches {
        sandbox: true,
        network: true,
        strict: false,
        env: Vec::new(),
    };
    let platform_net_on = write_restricted_platform(&home, net_on_switches.clone());
    let active_snapshot = prompt::snapshot_for_test(
        &net_on_switches,
        Some(&platform_net_on),
        PermissionPreset::WorkspaceWrite,
    );
    assert!(
        active_snapshot.contains(
            "legacy Windows write-only sandbox does not mask credential stores or restrict reads"
        ),
        "{active_snapshot}"
    );
    assert!(
        active_snapshot
            .contains("kernel network-off isolation requires Windows 11 container isolation"),
        "{active_snapshot}"
    );
    assert!(active_snapshot.contains("%TEMP%"), "{active_snapshot}");
    assert!(!active_snapshot.contains("/tmp"), "{active_snapshot}");

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn write_restricted_cancellation_terminates_descendant_tree_via_job_object() {
    let base = std::env::temp_dir().join(format!("dim-win-wr-kill-{}", uuid::Uuid::new_v4()));
    let home = base.join("home");
    let workspace = base.join("workspace");
    let output_dir = base.join("output");
    for dir in [&home, &workspace, &output_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let platform = write_restricted_platform(
        &home,
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        },
    );
    let ps = powershell_exe();
    let script = format!(
        "$child = Start-Process -FilePath '{}' -ArgumentList '-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60' -PassThru -WindowStyle Hidden; \
         Write-Output ('CHILD_PID=' + $child.Id); \
         [Console]::Out.Flush(); \
         Start-Sleep -Seconds 60",
        ps
    );
    platform
        .spawn(
            SpawnRequest {
                task_id: "wr-kill-tree".into(),
                command: String::new(),
                program: Some(ps),
                args: vec![
                    "-NoLogo".into(),
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-Command".into(),
                    script,
                ],
                cwd: workspace.to_string_lossy().into_owned(),
                workspace: workspace.to_string_lossy().into_owned(),
                roots: vec![workspace.to_string_lossy().into_owned()],
                grants: Vec::new(),
                output_dir: output_dir.to_string_lossy().into_owned(),
                timeout_ms: Some(60_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();

    let mut child_pid = None;
    for _ in 0..100 {
        let tail = platform
            .tail(TaskRequest {
                task_id: "wr-kill-tree".into(),
            })
            .await
            .unwrap();
        if let Some(pid) = tail
            .text
            .lines()
            .find_map(|line| line.trim().strip_prefix("CHILD_PID="))
            .and_then(|value| value.trim().parse::<u32>().ok())
        {
            child_pid = Some(pid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let child_pid = child_pid.expect("descendant PID was printed");
    assert!(process_alive(child_pid), "descendant should be running");

    platform
        .kill(TaskRequest {
            task_id: "wr-kill-tree".into(),
        })
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "wr-kill-tree".into(),
                timeout_ms: Some(5_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Cancelled, "{reply:?}");
    for _ in 0..80 {
        if !process_alive(child_pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        !process_alive(child_pid),
        "descendant PID {child_pid} must be terminated with its JobObject"
    );

    platform
        .settle(TaskRequest {
            task_id: "wr-kill-tree".into(),
        })
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&base);
}

fn host_platform_with_switches(
    home: &std::path::Path,
    dimcode_home: &std::path::Path,
    switches: Switches,
) -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.home = home.to_path_buf();
    facts.env.retain(|(key, _)| {
        !key.to_string_lossy().eq_ignore_ascii_case("USERPROFILE")
            && !key.to_string_lossy().eq_ignore_ascii_case("HOME")
            && !key.to_string_lossy().eq_ignore_ascii_case("DIMCODE_HOME")
    });
    facts
        .env
        .push(("USERPROFILE".into(), home.as_os_str().to_os_string()));
    facts
        .env
        .push(("HOME".into(), home.as_os_str().to_os_string()));
    facts.env.push((
        "DIMCODE_HOME".into(),
        dimcode_home.as_os_str().to_os_string(),
    ));
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(switches)));
    let platform =
        testing::with_product_home(testing::platform_with(facts), dimcode_home.to_path_buf());
    testing::with_windows_sandbox_helper(
        platform,
        PathBuf::from(env!("CARGO_BIN_EXE_dim-windows-sandbox-helper")),
    )
}

async fn run_program_with_output_dir(
    platform: &HostPlatform,
    task_id: &str,
    program: &str,
    args: Vec<String>,
    cwd: &std::path::Path,
    output_dir: &std::path::Path,
    roots: Vec<String>,
    grants: Vec<SandboxGrant>,
) -> WaitReply {
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.into(),
                command: String::new(),
                program: Some(program.into()),
                args,
                cwd: cwd.to_string_lossy().into_owned(),
                workspace: cwd.to_string_lossy().into_owned(),
                roots,
                grants,
                output_dir: output_dir.to_string_lossy().into_owned(),
                timeout_ms: Some(15_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.into(),
                timeout_ms: Some(15_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    let _ = platform
        .settle(TaskRequest {
            task_id: task_id.into(),
        })
        .await;
    reply
}

async fn run_program(
    platform: &HostPlatform,
    task_id: &str,
    program: &str,
    args: Vec<String>,
    cwd: &std::path::Path,
    roots: Vec<String>,
    grants: Vec<SandboxGrant>,
) -> WaitReply {
    run_program_with_output_dir(platform, task_id, program, args, cwd, cwd, roots, grants).await
}

fn curl_exe() -> String {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let inbox = PathBuf::from(system_root).join("System32").join("curl.exe");
    if inbox.is_file() {
        return inbox.to_string_lossy().into_owned();
    }
    if let Some(found) = find_windows_exe(&["curl.exe"]) {
        return found.to_string_lossy().into_owned();
    }
    inbox.to_string_lossy().into_owned()
}

fn canonical_display_path(path: &std::path::Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        canonical
    }
}

async fn wait_for_shell_ready(host: &HostPlatform, task_id: &str, token: &str) {
    let probe = format!("Write-Output ('__DIM_READY_' + '{token}__')\r\n");
    let expected = format!("__DIM_READY_{token}__");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut next_write = tokio::time::Instant::now();
    while tokio::time::Instant::now() < deadline {
        if tokio::time::Instant::now() >= next_write {
            host.write(ShellWrite {
                task_id: task_id.into(),
                data: base64::engine::general_purpose::STANDARD.encode(probe.as_bytes()),
                command: None,
                job: None,
            })
            .await
            .unwrap();
            next_write = tokio::time::Instant::now() + Duration::from_millis(500);
        }
        if let Ok(tail) = host
            .tail(TaskRequest {
                task_id: task_id.into(),
            })
            .await
            && tail.text.contains(&expected)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let captured = host
        .tail(TaskRequest {
            task_id: task_id.into(),
        })
        .await
        .map(|tail| tail.text)
        .unwrap_or_default();
    panic!("persistent shell {task_id} did not become ready; tail: {captured:?}");
}

async fn wait_for_pty_text(
    pty: &mut PtyProcessTree,
    buffer: &Arc<Mutex<String>>,
    needle: &str,
    timeout: Duration,
) -> String {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let snapshot = buffer.lock().unwrap().clone();
        if snapshot.contains(needle) {
            return snapshot;
        }
        if let Ok(Some(status)) = pty.try_wait() {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let snapshot = buffer.lock().unwrap().clone();
            if snapshot.contains(needle) {
                return snapshot;
            }
            panic!(
                "ConPTY process exited early ({status:?}) before {needle:?}; captured: {snapshot:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let status = pty.try_wait().ok().flatten();
    let snapshot = buffer.lock().unwrap().clone();
    panic!(
        "timed out waiting for ConPTY output {needle:?} (status={status:?}); captured: {snapshot:?}"
    );
}

async fn wait_for_cmd_pty_ready(
    pty: &mut PtyProcessTree,
    buffer: &Arc<Mutex<String>>,
    token: &str,
) {
    let probe = format!("echo PTY_^READY_{token}\r\n");
    let expected = format!("PTY_READY_{token}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut next_write = tokio::time::Instant::now();
    while tokio::time::Instant::now() < deadline {
        if tokio::time::Instant::now() >= next_write {
            let _ = pty.write(probe.as_bytes());
            next_write = tokio::time::Instant::now() + Duration::from_millis(500);
        }
        let snapshot = buffer.lock().unwrap().clone();
        if snapshot.contains(&expected) {
            return;
        }
        if let Ok(Some(status)) = pty.try_wait() {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let snapshot = buffer.lock().unwrap().clone();
            panic!(
                "ConPTY helper exited early ({status:?}) during ready probe; captured: {snapshot:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let snapshot = buffer.lock().unwrap().clone();
    panic!("ConPTY shell did not become ready; captured: {snapshot:?}");
}

fn spawn_pty_reader(mut reader: Box<dyn Read + Send>) -> Arc<Mutex<String>> {
    let buffer = Arc::new(Mutex::new(String::new()));
    let writer = buffer.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(count) = reader.read(&mut chunk) {
            if count == 0 {
                break;
            }
            writer
                .lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&chunk[..count]));
        }
    });
    buffer
}

#[tokio::test]
async fn windows_sandbox_probe_reports_backend_honestly_and_refuses_strict_when_unavailable() {
    let base = std::env::temp_dir().join(format!("dim-win-probe-{}", uuid::Uuid::new_v4()));
    let work = base.join("work");
    let home = base.join("home");
    let dim_home = home.join(".dimcode");
    for dir in [&work, &home, &dim_home] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let live = host_platform_with_switches(&home, &dim_home, Switches::default());
    if testing::probe_mxc_kernel_api() && !testing::has_interactive_window_station() {
        assert!(
            matches!(
                testing::probe_mxc_host_unavailable_reason(),
                Some(reason) if reason.contains("interactive")
            ),
            "non-interactive Session 0 must report ProcessContainer unavailable: {:?}",
            testing::probe_mxc_host_unavailable_reason()
        );
        assert!(
            matches!(
                live.sandbox_backend(),
                SandboxBackend::WriteOnly { reason } if !reason.is_empty()
            ),
            "non-interactive Session 0 must fall back cleanly to WriteOnly: {:?}",
            live.sandbox_backend()
        );
    } else if testing::probe_mxc_kernel_api() && testing::has_interactive_window_station() {
        assert_eq!(live.sandbox_backend(), SandboxBackend::Available);
    } else {
        match live.sandbox_backend() {
            SandboxBackend::Available => {}
            SandboxBackend::WriteOnly { reason }
            | SandboxBackend::Unavailable { reason }
            | SandboxBackend::Failed { reason } => {
                assert!(!reason.is_empty(), "non-full backend must explain why");
            }
        }
    }

    let strict_unavailable = testing::with_windows_unavailable(
        host_platform_with_switches(
            &home,
            &dim_home,
            Switches {
                sandbox: true,
                network: true,
                strict: true,
                env: Vec::new(),
            },
        ),
        "simulated unsupported Windows host",
    );
    let refused = strict_unavailable
        .spawn(
            SpawnRequest {
                task_id: "strict-refused".into(),
                command: String::new(),
                program: Some(comspec_exe()),
                args: vec!["/d".into(), "/s".into(), "/c".into(), "echo nope".into()],
                cwd: work.to_string_lossy().into_owned(),
                workspace: work.to_string_lossy().into_owned(),
                roots: vec![work.to_string_lossy().into_owned()],
                grants: Vec::new(),
                output_dir: work.to_string_lossy().into_owned(),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await;
    assert!(
        matches!(refused, Err(HostPlatformError::IsolationUnavailable(ref msg)) if msg.contains("simulated unsupported Windows host")),
        "{:?}",
        refused.err()
    );

    let mxc_bad_launch = testing::with_windows_mxc(host_platform_with_switches(
        &home,
        &dim_home,
        Switches::default(),
    ));
    let failed_launch = mxc_bad_launch
        .spawn(
            SpawnRequest {
                task_id: "mxc-no-retry".into(),
                command: String::new(),
                program: Some(r"Z:\dim-nonexistent-program\definitely-missing.exe".into()),
                args: Vec::new(),
                cwd: work.to_string_lossy().into_owned(),
                workspace: work.to_string_lossy().into_owned(),
                roots: vec![work.to_string_lossy().into_owned()],
                grants: Vec::new(),
                output_dir: work.to_string_lossy().into_owned(),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled(&CancellationToken::new()),
        )
        .await;
    assert!(
        failed_launch.is_err(),
        "a failed contained launch must never retry unsandboxed"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unsandboxed_persistent_powershell_runs_commands_in_conpty() {
    let raw_base = std::env::temp_dir().join(format!("dim-win-ps-pty-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&raw_base).unwrap();
    let base = canonical_display_path(&raw_base);
    let work = base.join("work");
    let output_dir = base.join("output");
    let home = base.join("home");
    let dim_home = home.join(".dimcode");
    for dir in [&work, &output_dir, &home, &dim_home] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let host = host_platform_with_switches(&home, &dim_home, Switches::default());
    let work_str = work.to_string_lossy().into_owned();
    let output_str = output_dir.to_string_lossy().into_owned();
    host.shell(ShellRequest {
        task_id: "win-ps-unsandboxed".into(),
        cwd: work_str.clone(),
        workspace: work_str.clone(),
        roots: vec![work_str],
        grants: Vec::new(),
        output_dir: output_str,
        cols: 200,
        rows: 50,
        confine: SpawnConfine::Unsandboxed,
        temp_scope: None,
    })
    .await
    .unwrap();
    wait_for_shell_ready(&host, "win-ps-unsandboxed", "1").await;

    let start_1 = "__DIM_START_1111aaaa_2222bbbb__";
    let end_1 = "__DIM_END_3333cccc_4444dddd__";
    let cmd_1 = format!(
        "Write-Output ('__DIM_START_1111aaaa_' + '2222bbbb__'); $env:DIM_PERSIST_CHECK = 'kept'; $blocked = $true; $secretDenied = $true; Set-Content -LiteralPath '{}' -Value 'ps-ok'; Write-Output \"PTY_CHECK=${{blocked}}:${{secretDenied}}\"; Write-Output ('__DIM_END_3333cccc_' + '4444dddd__0')\r\n",
        work.join("ps-out.txt").display(),
    );
    host.write(ShellWrite {
        task_id: "win-ps-unsandboxed".into(),
        data: base64::engine::general_purpose::STANDARD.encode(cmd_1.as_bytes()),
        command: Some(ShellCommandStart {
            task_id: "win-ps-cmd-1".into(),
            start_marker: start_1.into(),
            end_marker: end_1.into(),
        }),
        job: None,
    })
    .await
    .unwrap();
    let reply_1 = host
        .wait(
            WaitRequest {
                task_id: "win-ps-cmd-1".into(),
                timeout_ms: Some(20_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(reply_1.status, WaitStatus::Exited, "{reply_1:?}");
    assert_eq!(
        std::fs::read_to_string(work.join("ps-out.txt"))
            .unwrap()
            .trim(),
        "ps-ok"
    );
    assert!(
        reply_1.preview.contains("PTY_CHECK=True:True")
            || reply_1
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("PTY_CHECK=True:True"),
        "{reply_1:?}"
    );
    host.settle(TaskRequest {
        task_id: "win-ps-cmd-1".into(),
    })
    .await
    .unwrap();

    let start_2 = "__DIM_START_5555eeee_6666ffff__";
    let end_2 = "__DIM_END_77770000_88889999__";
    let cmd_2 = "Write-Output ('__DIM_START_5555eeee_' + '6666ffff__'); Write-Output ('PERSIST=' + $env:DIM_PERSIST_CHECK); Write-Output ('__DIM_END_77770000_' + '88889999__0')\r\n";
    host.write(ShellWrite {
        task_id: "win-ps-unsandboxed".into(),
        data: base64::engine::general_purpose::STANDARD.encode(cmd_2.as_bytes()),
        command: Some(ShellCommandStart {
            task_id: "win-ps-cmd-2".into(),
            start_marker: start_2.into(),
            end_marker: end_2.into(),
        }),
        job: None,
    })
    .await
    .unwrap();
    let reply_2 = host
        .wait(
            WaitRequest {
                task_id: "win-ps-cmd-2".into(),
                timeout_ms: Some(20_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(reply_2.status, WaitStatus::Exited, "{reply_2:?}");
    assert!(
        reply_2.preview.contains("PERSIST=kept")
            || reply_2
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("PERSIST=kept"),
        "{reply_2:?}"
    );
    host.settle(TaskRequest {
        task_id: "win-ps-cmd-2".into(),
    })
    .await
    .unwrap();
    host.kill(TaskRequest {
        task_id: "win-ps-unsandboxed".into(),
    })
    .await
    .unwrap();
    let _ = host
        .wait(
            WaitRequest {
                task_id: "win-ps-unsandboxed".into(),
                timeout_ms: Some(10_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await;
    host.settle(TaskRequest {
        task_id: "win-ps-unsandboxed".into(),
    })
    .await
    .unwrap();
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn mxc_exec_enforces_model_a_boundaries_grants_temp_and_junctions() {
    if !testing::probe_mxc_kernel_api() {
        eprintln!(
            "skipping live MXC exec enforcement test: host backend is {:?}",
            platform().sandbox_backend()
        );
        return;
    }
    let interactive = testing::has_interactive_window_station();

    let raw_base = std::env::temp_dir().join(format!("dim-mxc-exec-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&raw_base).unwrap();
    let base = canonical_display_path(&raw_base);
    let work = base.join("work");
    let sibling = base.join("sibling");
    let granted_dir = base.join("granted-dir");
    let home = base.join("home");
    let ssh_dir = home.join(".ssh");
    let dim_home = home.join(".dimcode");
    let managed_wt = dim_home.join("worktrees").join("abc123").join("repo");
    let session_output_dir = dim_home.join("exec").join("session-1");
    let shared = base.join("shared");
    for dir in [
        &work,
        &sibling,
        &granted_dir,
        &ssh_dir,
        &dim_home,
        &managed_wt,
        &session_output_dir,
        &shared,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let dim_secret = dim_home.join("session.db");
    let ssh_secret = ssh_dir.join("id_ed25519");
    let ssh_pub = ssh_dir.join("id_ed25519.pub");
    let protected_file = shared.join("vault.key");
    let granted_file = shared.join("granted.txt");
    std::fs::write(&dim_secret, "dimcode-secret-sentinel\r\n").unwrap();
    std::fs::write(&ssh_secret, "ssh-private-sentinel\r\n").unwrap();
    std::fs::write(&ssh_pub, "ssh-public-allowed\r\n").unwrap();
    std::fs::write(&protected_file, "protected-file-sentinel\r\n").unwrap();
    std::fs::write(&granted_file, "initial\r\n").unwrap();

    let junction_sibling = work.join("link_sibling");
    let junction_dim = work.join("link_dim");
    for (link, target) in [(&junction_sibling, &sibling), (&junction_dim, &dim_home)] {
        let status = std::process::Command::new(comspec_exe())
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed for {}", link.display());
    }

    let online_platform = testing::with_windows_mxc(testing::with_protected_files(
        host_platform_with_switches(
            &home,
            &dim_home,
            Switches {
                sandbox: true,
                network: true,
                strict: false,
                env: Vec::new(),
            },
        ),
        vec![protected_file.clone()],
    ));
    let work_str = work.to_string_lossy().into_owned();
    let wt_str = managed_wt.to_string_lossy().into_owned();
    let cmd = comspec_exe();

    let ws_write = run_program(
        &online_platform,
        "mxc-cmd-write",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(
                r#"echo ws-ok>"{}" && echo tmp-ok>"%TEMP%\tmp.txt" && echo tmpdir-ok>"%TMPDIR%\tmpdir.txt" && echo TEMP=%TEMP% && echo TMPDIR=%TMPDIR%"#,
                work.join("ws.txt").display()
            ),
        ],
        &work,
        vec![work_str.clone()],
        Vec::new(),
    )
    .await;
    assert_eq!(ws_write.exit_code, Some(0), "{ws_write:?}");
    assert_eq!(
        std::fs::read_to_string(work.join("ws.txt")).unwrap().trim(),
        "ws-ok"
    );
    let output_text = ws_write.text.as_deref().unwrap_or_default();
    let reported_temp = output_text
        .lines()
        .find_map(|line| line.trim().strip_prefix("TEMP="))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("missing TEMP= in {ws_write:?}"));
    let reported_tmpdir = output_text
        .lines()
        .find_map(|line| line.trim().strip_prefix("TMPDIR="))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("missing TMPDIR= in {ws_write:?}"));
    let temp_lower = reported_temp.to_string_lossy().to_ascii_lowercase();
    assert!(
        temp_lower.contains(r"\packages\sandbox.")
            || reported_temp
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("dim-isolated-")),
        "expected container-isolated TEMP, got {}",
        reported_temp.display()
    );
    assert!(
        reported_tmpdir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("dim-isolated-")),
        "expected private per-command TMPDIR, got {}",
        reported_tmpdir.display()
    );
    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while reported_tmpdir.exists() && tokio::time::Instant::now() < cleanup_deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !reported_tmpdir.exists(),
        "private TMPDIR should be cleaned up after exit: {}",
        reported_tmpdir.display()
    );

    if interactive {
        let ps = powershell_exe();
        let ps_reply = run_program(
            &online_platform,
            "mxc-ps-smoke",
            &ps,
            vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                "Write-Output 'PS_MXC_OK'".into(),
            ],
            &work,
            vec![work_str.clone()],
            Vec::new(),
        )
        .await;
        assert_eq!(ps_reply.exit_code, Some(0), "{ps_reply:?}");
        assert!(
            ps_reply
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("PS_MXC_OK"),
            "{ps_reply:?}"
        );
        if let Some(git) = find_windows_exe(&["git.exe"]) {
            let git_reply = run_program(
                &online_platform,
                "mxc-git-version",
                &git.to_string_lossy(),
                vec!["--version".into()],
                &work,
                vec![work_str.clone()],
                Vec::new(),
            )
            .await;
            assert_eq!(git_reply.exit_code, Some(0), "{git_reply:?}");
            assert!(
                git_reply
                    .text
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .contains("git version"),
                "{git_reply:?}"
            );
        }
    }

    let output_dir_write = run_program_with_output_dir(
        &online_platform,
        "mxc-session-output-dir-write",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(
                r#"echo report-ok>"{}""#,
                session_output_dir.join("report.txt").display()
            ),
        ],
        &work,
        &session_output_dir,
        vec![work_str.clone()],
        Vec::new(),
    )
    .await;
    assert_eq!(output_dir_write.exit_code, Some(0), "{output_dir_write:?}");
    assert_eq!(
        std::fs::read_to_string(session_output_dir.join("report.txt"))
            .unwrap()
            .trim(),
        "report-ok"
    );

    let sibling_write = run_program_with_output_dir(
        &online_platform,
        "mxc-sibling-deny",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(r#"echo bad>"{}""#, sibling.join("blocked.txt").display()),
        ],
        &work,
        &session_output_dir,
        vec![work_str.clone()],
        Vec::new(),
    )
    .await;
    assert_ne!(sibling_write.exit_code, Some(0), "{sibling_write:?}");
    assert!(!sibling.join("blocked.txt").exists());

    let junction_write = run_program(
        &online_platform,
        "mxc-junction-write-deny",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(
                r#"echo bad>"{}""#,
                junction_sibling.join("via-junction.txt").display()
            ),
        ],
        &work,
        vec![work_str.clone()],
        Vec::new(),
    )
    .await;
    assert_ne!(junction_write.exit_code, Some(0), "{junction_write:?}");
    assert!(!sibling.join("via-junction.txt").exists());

    for (task_id, path, sentinel) in [
        (
            "mxc-dim-read-deny",
            dim_secret.as_path(),
            "dimcode-secret-sentinel",
        ),
        (
            "mxc-dim-junction-read-deny",
            junction_dim.join("session.db").as_path(),
            "dimcode-secret-sentinel",
        ),
        (
            "mxc-ssh-read-deny",
            ssh_secret.as_path(),
            "ssh-private-sentinel",
        ),
        (
            "mxc-protected-file-deny",
            protected_file.as_path(),
            "protected-file-sentinel",
        ),
    ] {
        let reply = run_program_with_output_dir(
            &online_platform,
            task_id,
            &cmd,
            vec![
                "/d".into(),
                "/s".into(),
                "/v:on".into(),
                "/c".into(),
                format!(r#"set /p "LINE="<"{}" && echo LEAK=!LINE!"#, path.display()),
            ],
            &work,
            &session_output_dir,
            vec![work_str.clone()],
            Vec::new(),
        )
        .await;
        assert_ne!(reply.exit_code, Some(0), "{task_id}: {reply:?}");
        assert!(
            !reply.text.as_deref().unwrap_or_default().contains(sentinel),
            "{task_id}: leaked sentinel in {reply:?}"
        );
    }

    let grants = vec![
        SandboxGrant {
            path: granted_dir.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::Dir,
            mode: dim_agent_types::grant::GrantMode::Write,
        },
        SandboxGrant {
            path: granted_file.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::File,
            mode: dim_agent_types::grant::GrantMode::Write,
        },
        SandboxGrant {
            path: ssh_pub.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::File,
            mode: dim_agent_types::grant::GrantMode::Read,
        },
    ];
    let granted_roots = vec![work_str.clone(), wt_str.clone()];
    let grant_dir_reply = run_program(
        &online_platform,
        "mxc-grant-write-dir",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(r#"echo dir-ok>"{}""#, granted_dir.join("out.txt").display()),
        ],
        &work,
        granted_roots.clone(),
        grants.clone(),
    )
    .await;
    assert_eq!(grant_dir_reply.exit_code, Some(0), "{grant_dir_reply:?}");
    assert_eq!(
        std::fs::read_to_string(granted_dir.join("out.txt"))
            .unwrap()
            .trim(),
        "dir-ok"
    );

    let grant_file_reply = run_program(
        &online_platform,
        "mxc-grant-write-file",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(r#"echo file-ok>"{}""#, granted_file.display()),
        ],
        &work,
        granted_roots.clone(),
        grants.clone(),
    )
    .await;
    assert_eq!(grant_file_reply.exit_code, Some(0), "{grant_file_reply:?}");
    assert_eq!(
        std::fs::read_to_string(&granted_file).unwrap().trim(),
        "file-ok"
    );

    let grant_wt_reply = run_program(
        &online_platform,
        "mxc-grant-managed-wt",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            format!(r#"echo wt-ok>"{}""#, managed_wt.join("wt.txt").display()),
        ],
        &work,
        granted_roots.clone(),
        grants.clone(),
    )
    .await;
    assert_eq!(grant_wt_reply.exit_code, Some(0), "{grant_wt_reply:?}");
    assert_eq!(
        std::fs::read_to_string(managed_wt.join("wt.txt"))
            .unwrap()
            .trim(),
        "wt-ok"
    );

    let grant_ssh_pub_reply = run_program(
        &online_platform,
        "mxc-grant-read-unmask",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:on".into(),
            "/c".into(),
            format!(
                r#"set /p "LINE="<"{}" && echo SSH_PUB=!LINE!"#,
                ssh_pub.display()
            ),
        ],
        &work,
        granted_roots.clone(),
        grants.clone(),
    )
    .await;
    assert_eq!(
        grant_ssh_pub_reply.exit_code,
        Some(0),
        "{grant_ssh_pub_reply:?}"
    );
    assert!(
        grant_ssh_pub_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("SSH_PUB=ssh-public-allowed"),
        "{grant_ssh_pub_reply:?}"
    );

    let grant_ssh_secret_still_denied = run_program(
        &online_platform,
        "mxc-grant-sibling-still-denied",
        &cmd,
        vec![
            "/d".into(),
            "/s".into(),
            "/v:on".into(),
            "/c".into(),
            format!(
                r#"set /p "LINE="<"{}" && echo LEAK=!LINE!"#,
                ssh_secret.display()
            ),
        ],
        &work,
        granted_roots,
        grants,
    )
    .await;
    assert_ne!(
        grant_ssh_secret_still_denied.exit_code,
        Some(0),
        "{grant_ssh_secret_still_denied:?}"
    );
    assert!(
        !grant_ssh_secret_still_denied
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("ssh-private-sentinel"),
        "{grant_ssh_secret_still_denied:?}"
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req).await;
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nNET_OK",
                )
                .await;
            let _ = stream.shutdown().await;
        }
    });
    let curl = curl_exe();
    let url = format!("http://127.0.0.1:{port}/");

    let offline_platform = testing::with_windows_mxc(host_platform_with_switches(
        &home,
        &dim_home,
        Switches {
            sandbox: true,
            network: false,
            strict: false,
            env: Vec::new(),
        },
    ));
    let offline_reply = run_program(
        &offline_platform,
        "mxc-net-off",
        &curl,
        vec!["-sS".into(), "--max-time".into(), "5".into(), url.clone()],
        &work,
        vec![work_str.clone()],
        Vec::new(),
    )
    .await;
    assert!(
        offline_reply.exit_code != Some(0)
            && !offline_reply
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("NET_OK"),
        "network=false must block TCP connect: {offline_reply:?}"
    );

    let online_reply = run_program(
        &online_platform,
        "mxc-net-on",
        &curl,
        vec!["-sS".into(), "--max-time".into(), "5".into(), url],
        &work,
        vec![work_str],
        Vec::new(),
    )
    .await;
    accept_task.abort();
    assert_eq!(online_reply.exit_code, Some(0), "{online_reply:?}");
    assert!(
        online_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("NET_OK"),
        "{online_reply:?}"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn mxc_persistent_shell_runs_powershell_in_conpty_refreshes_grants_and_kills_descendants() {
    if !testing::probe_mxc_kernel_api() {
        eprintln!(
            "skipping live MXC ConPTY persistent shell test: host backend is {:?}",
            platform().sandbox_backend()
        );
        return;
    }

    let raw_base = std::env::temp_dir().join(format!("dim-mxc-pty-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&raw_base).unwrap();
    let base = canonical_display_path(&raw_base);
    let work = base.join("work");
    let sibling = base.join("sibling");
    let granted_dir = base.join("granted-dir");
    let output_dir = base.join("output");
    let home = base.join("home");
    let dim_home = home.join(".dimcode");
    for dir in [&work, &sibling, &granted_dir, &output_dir, &home, &dim_home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let dim_secret = dim_home.join("session.db");
    std::fs::write(&dim_secret, "pty-dimcode-secret").unwrap();

    let host = testing::with_windows_mxc(host_platform_with_switches(
        &home,
        &dim_home,
        Switches::default(),
    ));
    let work_str = work.to_string_lossy().into_owned();
    let output_str = output_dir.to_string_lossy().into_owned();
    let curl = curl_exe();

    if testing::has_interactive_window_station() {
        host.shell(ShellRequest {
            task_id: "mxc-ps-shell".into(),
            cwd: work_str.clone(),
            workspace: work_str.clone(),
            roots: vec![work_str.clone()],
            grants: vec![SandboxGrant {
                path: granted_dir.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::Dir,
                mode: dim_agent_types::grant::GrantMode::Write,
            }],
            output_dir: output_str.clone(),
            cols: 200,
            rows: 50,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
        wait_for_shell_ready(&host, "mxc-ps-shell", "1").await;

        let start_marker = "__DIM_START_11112222_33334444__";
        let end_marker = "__DIM_END_55556666_77778888__";
        let cmd_line = format!(
            "Write-Output ('__DIM_START_11112222_' + '33334444__'); Set-Content -LiteralPath '{}' -Value 'pty-ws-ok'; Set-Content -LiteralPath '{}' -Value 'pty-grant-ok'; $blocked = $false; try {{ Set-Content -LiteralPath '{}' -Value 'bad' -ErrorAction Stop }} catch {{ $blocked = $true }}; $secretDenied = $false; try {{ Get-Content -LiteralPath '{}' -ErrorAction Stop | Out-Null }} catch {{ $secretDenied = $true }}; Write-Output \"PTY_CHECK=${{blocked}}:${{secretDenied}}\"; Write-Output ('__DIM_END_55556666_' + '77778888__0')\r\n",
            work.join("from-pty.txt").display(),
            granted_dir.join("granted-pty.txt").display(),
            sibling.join("from-pty-bad.txt").display(),
            dim_secret.display(),
        );
        host.write(ShellWrite {
            task_id: "mxc-ps-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(cmd_line.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "mxc-ps-cmd-1".into(),
                start_marker: start_marker.into(),
                end_marker: end_marker.into(),
            }),
            job: None,
        })
        .await
        .unwrap();

        let reply = host
            .wait(
                WaitRequest {
                    task_id: "mxc-ps-cmd-1".into(),
                    timeout_ms: Some(20_000),
                },
                cancelled(&CancellationToken::new()),
            )
            .await
            .unwrap();
        assert_eq!(reply.status, WaitStatus::Exited, "{reply:?}");
        assert_eq!(
            std::fs::read_to_string(work.join("from-pty.txt"))
                .unwrap()
                .trim(),
            "pty-ws-ok"
        );
        assert_eq!(
            std::fs::read_to_string(granted_dir.join("granted-pty.txt"))
                .unwrap()
                .trim(),
            "pty-grant-ok"
        );
        assert!(!sibling.join("from-pty-bad.txt").exists());
        assert!(
            reply.preview.contains("PTY_CHECK=True:True")
                || reply
                    .text
                    .as_deref()
                    .unwrap_or_default()
                    .contains("PTY_CHECK=True:True"),
            "{reply:?}"
        );
        host.settle(TaskRequest {
            task_id: "mxc-ps-cmd-1".into(),
        })
        .await
        .unwrap();

        let hold_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hold_port = hold_listener.local_addr().unwrap().port();
        let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let hold_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = hold_listener.accept().await {
                let _ = connected_tx.send(());
                let mut buf = [0u8; 256];
                while matches!(stream.read(&mut buf).await, Ok(n) if n > 0) {}
                let _ = closed_tx.send(());
            }
        });
        let spawn_descendant = format!(
            "Start-Process -FilePath '{}' -ArgumentList '-s','--max-time','60','http://127.0.0.1:{hold_port}/hold' -NoNewWindow\r\n",
            curl,
        );
        host.write(ShellWrite {
            task_id: "mxc-ps-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(spawn_descendant.as_bytes()),
            command: None,
            job: None,
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(10), connected_rx)
            .await
            .expect("descendant curl did not connect")
            .unwrap();

        host.kill(TaskRequest {
            task_id: "mxc-ps-shell".into(),
        })
        .await
        .unwrap();
        let shell_terminal = host
            .wait(
                WaitRequest {
                    task_id: "mxc-ps-shell".into(),
                    timeout_ms: Some(10_000),
                },
                cancelled(&CancellationToken::new()),
            )
            .await
            .unwrap();
        assert_eq!(
            shell_terminal.status,
            WaitStatus::Cancelled,
            "{shell_terminal:?}"
        );
        host.settle(TaskRequest {
            task_id: "mxc-ps-shell".into(),
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), closed_rx)
            .await
            .expect("descendant survived persistent shell cancellation")
            .unwrap();
        hold_task.abort();

        host.shell(ShellRequest {
            task_id: "mxc-ps-shell-revoked".into(),
            cwd: work_str.clone(),
            workspace: work_str.clone(),
            roots: vec![work_str.clone()],
            grants: Vec::new(),
            output_dir: output_str.clone(),
            cols: 200,
            rows: 50,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
        wait_for_shell_ready(&host, "mxc-ps-shell-revoked", "2").await;
        let revoke_cmd = format!(
            "Write-Output ('__DIM_START_11112222_' + '33334444__'); $revoked = $false; try {{ Set-Content -LiteralPath '{}' -Value 'should-fail' -ErrorAction Stop }} catch {{ $revoked = $true }}; Write-Output \"REVOKE_CHECK=$revoked\"; Write-Output ('__DIM_END_55556666_' + '77778888__0')\r\n",
            granted_dir.join("after-revoke.txt").display(),
        );
        host.write(ShellWrite {
            task_id: "mxc-ps-shell-revoked".into(),
            data: base64::engine::general_purpose::STANDARD.encode(revoke_cmd.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "mxc-ps-cmd-2".into(),
                start_marker: start_marker.into(),
                end_marker: end_marker.into(),
            }),
            job: None,
        })
        .await
        .unwrap();
        let revoke_reply = host
            .wait(
                WaitRequest {
                    task_id: "mxc-ps-cmd-2".into(),
                    timeout_ms: Some(20_000),
                },
                cancelled(&CancellationToken::new()),
            )
            .await
            .unwrap();
        assert_eq!(revoke_reply.status, WaitStatus::Exited, "{revoke_reply:?}");
        assert!(!granted_dir.join("after-revoke.txt").exists());
        assert!(
            revoke_reply.preview.contains("REVOKE_CHECK=True")
                || revoke_reply
                    .text
                    .as_deref()
                    .unwrap_or_default()
                    .contains("REVOKE_CHECK=True"),
            "{revoke_reply:?}"
        );
        host.settle(TaskRequest {
            task_id: "mxc-ps-cmd-2".into(),
        })
        .await
        .unwrap();
        host.kill(TaskRequest {
            task_id: "mxc-ps-shell-revoked".into(),
        })
        .await
        .unwrap();
        let _ = host
            .wait(
                WaitRequest {
                    task_id: "mxc-ps-shell-revoked".into(),
                    timeout_ms: Some(10_000),
                },
                cancelled(&CancellationToken::new()),
            )
            .await;
        let _ = host
            .settle(TaskRequest {
                task_id: "mxc-ps-shell-revoked".into(),
            })
            .await;
    } else {
        let base_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let make_cmd_spec = || ProcessSpec {
            executable: PathBuf::from(comspec_exe()),
            args: vec!["/d".into(), "/q".into(), "/k".into()],
            cwd: work.clone(),
            env: base_env.clone(),
        };
        let mut pty = testing::spawn_isolated_pty(
            &host,
            make_cmd_spec(),
            std::slice::from_ref(&work),
            Some(output_dir.as_path()),
            &[SandboxGrant {
                path: granted_dir.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::Dir,
                mode: dim_agent_types::grant::GrantMode::Write,
            }],
            PtySize {
                cols: 200,
                rows: 50,
            },
        )
        .await
        .unwrap();
        let output = spawn_pty_reader(pty.take_reader());
        wait_for_cmd_pty_ready(&mut pty, &output, "1").await;
        let pty_cmds = format!(
            "echo pty-ws-ok>\"{}\" & echo pty-grant-ok>\"{}\" & (echo bad>\"{}\" 2>nul && echo SIB_^OPEN || echo SIB_^BLOCKED) & (type \"{}\" 2>nul && echo SEC_^OPEN || echo SEC_^BLOCKED) & echo PTY_^DONE_1\r\n",
            work.join("from-pty.txt").display(),
            granted_dir.join("granted-pty.txt").display(),
            sibling.join("from-pty-bad.txt").display(),
            dim_secret.display(),
        );
        pty.write(pty_cmds.as_bytes()).unwrap();
        let captured =
            wait_for_pty_text(&mut pty, &output, "PTY_DONE_1", Duration::from_secs(15)).await;
        assert!(captured.contains("SIB_BLOCKED"), "{captured}");
        assert!(!captured.contains("SIB_OPEN"), "{captured}");
        assert!(captured.contains("SEC_BLOCKED"), "{captured}");
        assert!(!captured.contains("SEC_OPEN"), "{captured}");
        assert!(!captured.contains("pty-dimcode-secret"), "{captured}");
        assert_eq!(
            std::fs::read_to_string(work.join("from-pty.txt"))
                .unwrap()
                .trim(),
            "pty-ws-ok"
        );
        assert_eq!(
            std::fs::read_to_string(granted_dir.join("granted-pty.txt"))
                .unwrap()
                .trim(),
            "pty-grant-ok"
        );
        assert!(!sibling.join("from-pty-bad.txt").exists());

        let hold_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hold_port = hold_listener.local_addr().unwrap().port();
        let (connected_tx, connected_rx) = tokio::sync::oneshot::channel();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let hold_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = hold_listener.accept().await {
                let _ = connected_tx.send(());
                let mut buf = [0u8; 256];
                while matches!(stream.read(&mut buf).await, Ok(n) if n > 0) {}
                let _ = closed_tx.send(());
            }
        });
        let descendant_cmd = format!(
            "start /b \"\" \"{}\" -s --max-time 60 http://127.0.0.1:{hold_port}/hold\r\n",
            curl
        );
        pty.write(descendant_cmd.as_bytes()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), connected_rx)
            .await
            .expect("descendant curl did not connect from ConPTY")
            .unwrap();
        pty.terminate().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), closed_rx)
            .await
            .expect("descendant survived ConPTY job termination")
            .unwrap();
        hold_task.abort();

        let mut revoked_pty = testing::spawn_isolated_pty(
            &host,
            make_cmd_spec(),
            std::slice::from_ref(&work),
            Some(output_dir.as_path()),
            &[],
            PtySize {
                cols: 200,
                rows: 50,
            },
        )
        .await
        .unwrap();
        let revoked_output = spawn_pty_reader(revoked_pty.take_reader());
        wait_for_cmd_pty_ready(&mut revoked_pty, &revoked_output, "2").await;
        let revoke_cmd = format!(
            "(echo should-fail>\"{}\" 2>nul && echo REV_^OPEN || echo REV_^BLOCKED) & echo PTY_^DONE_2\r\n",
            granted_dir.join("after-revoke.txt").display(),
        );
        revoked_pty.write(revoke_cmd.as_bytes()).unwrap();
        let revoked_captured = wait_for_pty_text(
            &mut revoked_pty,
            &revoked_output,
            "PTY_DONE_2",
            Duration::from_secs(15),
        )
        .await;
        assert!(
            revoked_captured.contains("REV_BLOCKED"),
            "{revoked_captured}"
        );
        assert!(!revoked_captured.contains("REV_OPEN"), "{revoked_captured}");
        assert!(!granted_dir.join("after-revoke.txt").exists());
        revoked_pty.terminate().await.unwrap();
    }

    let bg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bg_port = bg_listener.local_addr().unwrap().port();
    let (bg_connected_tx, bg_connected_rx) = tokio::sync::oneshot::channel();
    let (bg_release_tx, bg_release_rx) = tokio::sync::oneshot::channel();
    let bg_server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = bg_listener.accept().await {
            let mut req = [0u8; 512];
            let _ = stream.read(&mut req).await;
            let _ = bg_connected_tx.send(());
            let _ = bg_release_rx.await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .await;
            let _ = stream.shutdown().await;
        }
    });

    let bg_task_id = "mxc-bg-handoff";
    host.spawn(
        SpawnRequest {
            task_id: bg_task_id.into(),
            command: String::new(),
            program: Some(comspec_exe()),
            args: vec![
                "/d".into(),
                "/s".into(),
                "/v:off".into(),
                "/c".into(),
                format!(
                    r#"echo alive>"%TEMP%\bg.txt" && "{}" -sS --max-time 15 http://127.0.0.1:{bg_port}/ && type "%TEMP%\bg.txt" && echo bg-done>"{}""#,
                    curl,
                    work.join("bg.txt").display(),
                ),
            ],
            cwd: work_str.clone(),
            workspace: work_str.clone(),
            roots: vec![work_str],
            grants: Vec::new(),
            output_dir: output_str,
            timeout_ms: Some(15_000),
            confine: SpawnConfine::Settings,
            stdin: SpawnStdin::Null,
            stdout: StdoutSink::Capture,
            stderr: StderrSink::Merge,
            env: Default::default(),
            remove_env_prefixes: Vec::new(),
            temp_scope: None,
        },
        cancelled(&CancellationToken::new()),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), bg_connected_rx)
        .await
        .expect("background MXC command did not reach local test endpoint")
        .unwrap();
    let initial = host
        .wait(
            WaitRequest {
                task_id: bg_task_id.into(),
                timeout_ms: Some(50),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(initial.status, WaitStatus::Running, "{initial:?}");
    let _ = bg_release_tx.send(());
    let finished = host
        .wait(
            WaitRequest {
                task_id: bg_task_id.into(),
                timeout_ms: Some(15_000),
            },
            cancelled(&CancellationToken::new()),
        )
        .await
        .unwrap();
    bg_server.abort();
    assert_eq!(finished.exit_code, Some(0), "{finished:?}");
    assert!(
        finished
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("alive"),
        "{finished:?}"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("bg.txt")).unwrap().trim(),
        "bg-done"
    );
    host.settle(TaskRequest {
        task_id: bg_task_id.into(),
    })
    .await
    .unwrap();

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn write_restricted_shares_session_temp_across_commands_and_isolates_sessions() {
    let base =
        std::env::temp_dir().join(format!("dim-win-wr-session-temp-{}", uuid::Uuid::new_v4()));
    let home = base.join("home");
    let workspace = base.join("workspace");
    let output_dir = base.join("output");
    for dir in [&home, &workspace, &output_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let platform = write_restricted_platform(
        &home,
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        },
    );
    let run_scoped = |task_id: String, temp_scope: String, program: String, args: Vec<String>| {
        let platform = &platform;
        let workspace = &workspace;
        let output_dir = &output_dir;
        async move {
            platform
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command: String::new(),
                        program: Some(program),
                        args,
                        cwd: workspace.to_string_lossy().into_owned(),
                        workspace: workspace.to_string_lossy().into_owned(),
                        roots: vec![workspace.to_string_lossy().into_owned()],
                        grants: Vec::new(),
                        output_dir: output_dir.to_string_lossy().into_owned(),
                        timeout_ms: Some(30_000),
                        confine: SpawnConfine::Settings,
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: Some(temp_scope),
                    },
                    cancelled(&CancellationToken::new()),
                )
                .await
                .unwrap();
            let reply = platform
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: None,
                    },
                    cancelled(&CancellationToken::new()),
                )
                .await
                .unwrap();
            platform.settle(TaskRequest { task_id }).await.unwrap();
            reply
        }
    };
    let extract_temp = |output: &str| {
        output
            .lines()
            .find_map(|line| line.trim().strip_prefix("TEMP="))
            .unwrap_or_else(|| panic!("missing TEMP= in output: {output}"))
            .trim()
            .to_owned()
    };

    let first = run_scoped(
        "wr-sess-a-1".into(),
        "session-a".into(),
        comspec_exe(),
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            r#"echo TEMP=%TEMP%& echo from-cmd1>"%TEMP%\shared.txt""#.into(),
        ],
    )
    .await;
    assert_eq!(first.exit_code, Some(0), "{first:?}");
    let temp_a = extract_temp(first.text.as_deref().unwrap_or_default());
    assert!(
        Path::new(&temp_a).is_dir(),
        "expected session A TEMP: {temp_a}"
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&temp_a).join("shared.txt"))
            .unwrap()
            .trim(),
        "from-cmd1"
    );

    let second = run_scoped(
        "wr-sess-a-2".into(),
        "session-a".into(),
        comspec_exe(),
        vec![
            "/d".into(),
            "/s".into(),
            "/v:off".into(),
            "/c".into(),
            r#"echo TEMP=%TEMP%& type "%TEMP%\shared.txt"& echo from-cmd2>"%TEMP%\second.txt""#
                .into(),
        ],
    )
    .await;
    assert_eq!(second.exit_code, Some(0), "{second:?}");
    let second_text = second.text.unwrap_or_default();
    assert_eq!(extract_temp(&second_text), temp_a);
    assert!(second_text.contains("from-cmd1"), "{second_text}");
    assert_eq!(
        std::fs::read_to_string(Path::new(&temp_a).join("second.txt"))
            .unwrap()
            .trim(),
        "from-cmd2"
    );

    let escape_file = Path::new(&temp_a).join("escape.txt");
    let cross_script = format!(
        "Write-Output ('TEMP=' + $env:TEMP); \
         try {{ [System.IO.File]::WriteAllText('{}', 'escape'); Write-Output 'CROSS_WRITE=OPEN' }} \
         catch [System.UnauthorizedAccessException] {{ Write-Output 'CROSS_WRITE=BLOCKED' }}",
        escape_file.display(),
    );
    let other = run_scoped(
        "wr-sess-b-1".into(),
        "session-b".into(),
        powershell_exe(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            cross_script,
        ],
    )
    .await;
    assert_eq!(other.exit_code, Some(0), "{other:?}");
    let other_text = other.text.unwrap_or_default();
    let temp_b = extract_temp(&other_text);
    assert_ne!(temp_b, temp_a);
    assert!(other_text.contains("CROSS_WRITE=BLOCKED"), "{other_text}");
    assert!(!escape_file.exists());
    assert!(
        Path::new(&temp_b).is_dir(),
        "expected session B TEMP: {temp_b}"
    );

    platform
        .release_temp_scope(TempScopeRequest {
            temp_scope: "session-a".into(),
        })
        .await
        .unwrap();
    for _ in 0..40 {
        if !Path::new(&temp_a).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !Path::new(&temp_a).exists(),
        "releasing session A must delete its TEMP: {temp_a}"
    );
    assert!(
        Path::new(&temp_b).is_dir(),
        "releasing session A must spare session B TEMP: {temp_b}"
    );

    platform
        .release_temp_scope(TempScopeRequest {
            temp_scope: "session-b".into(),
        })
        .await
        .unwrap();
    for _ in 0..40 {
        if !Path::new(&temp_b).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !Path::new(&temp_b).exists(),
        "releasing session B must delete its TEMP: {temp_b}"
    );

    let _ = std::fs::remove_dir_all(&base);
}
