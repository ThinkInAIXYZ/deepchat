use base64::Engine;
use dim_agent_capabilities::host_platform::execution_settings::{ExecutionSettings, Switches};
use dim_agent_capabilities::host_platform::toolchain::{InstalledToolchain, Toolchains};
use dim_agent_capabilities::host_platform::*;
use rutis::host::CtxHost;
use std::{
    ffi::OsString,
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs
        .iter()
        .map(|(key, value)| (OsString::from(key), OsString::from(value)))
        .collect()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only probes the process.
    unsafe { libc::kill(pid, 0) == 0 }
}

const FIXTURE_BOUND: Duration = Duration::from_secs(5);
struct Health {
    fifo: PathBuf,
    pid: tokio::sync::oneshot::Receiver<Result<i32, String>>,
    ended: tokio::sync::oneshot::Receiver<Result<(), String>>,
}
impl Health {
    fn start(directory: &std::path::Path) -> Self {
        let fifo = directory.join("alive.fifo");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: mkfifo only creates the named node.
        let created = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        assert_eq!(
            created,
            0,
            "mkfifo {}: {}",
            fifo.display(),
            std::io::Error::last_os_error()
        );
        let (pid, received) = tokio::sync::oneshot::channel();
        let (done, ended) = tokio::sync::oneshot::channel();
        let reading = fifo.clone();
        tokio::task::spawn_blocking(move || {
            let (mut reader, keep) = match open_channel(&reading) {
                Ok(channel) => channel,
                Err(error) => {
                    let _ = pid.send(Err(error.clone()));
                    let _ = done.send(Err(error));
                    return;
                }
            };
            match read_pid(&mut reader, &reading) {
                Ok(child) => {
                    drop(keep);
                    let _ = pid.send(Ok(child));
                    let _ = done.send(read_eof(&mut reader, &reading));
                }
                Err(error) => {
                    drop(keep);
                    let _ = pid.send(Err(error.clone()));
                    let _ = done.send(Err(error));
                }
            }
        });
        Self {
            fifo,
            pid: received,
            ended,
        }
    }
    fn path(&self) -> &std::path::Path {
        &self.fifo
    }
    async fn spawned(&mut self) -> i32 {
        (&mut self.pid)
            .await
            .expect("the health reader ended")
            .unwrap_or_else(|error| panic!("{error}"))
    }
    async fn ended(self) {
        self.ended
            .await
            .expect("the health reader ended")
            .unwrap_or_else(|error| panic!("{error}"))
    }
}

fn open_channel(path: &std::path::Path) -> Result<(std::fs::File, std::fs::File), String> {
    let reader = open_fifo(path, libc::O_RDONLY | libc::O_NONBLOCK)?;
    let keep = open_fifo(path, libc::O_WRONLY | libc::O_NONBLOCK)?;
    Ok((reader, keep))
}

fn open_fifo(path: &std::path::Path, flags: libc::c_int) -> Result<std::fs::File, String> {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: open reads only the path and returns a fresh descriptor.
    let fd = unsafe { libc::open(name.as_ptr(), flags | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "open {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: fd is a fresh descriptor owned by this file.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

fn ready_before(fd: std::os::fd::RawFd, remaining: std::time::Duration) -> libc::c_int {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            #[link_name = "select$DARWIN_EXTSN"]
            fn select_unlimited(
                nfds: libc::c_int,
                readfds: *mut u32,
                writefds: *mut u32,
                errorfds: *mut u32,
                timeout: *mut libc::timeval,
            ) -> libc::c_int;
        }
        assert!(
            (0..libc::c_int::MAX).contains(&fd),
            "invalid health channel descriptor: {fd}"
        );
        let bit_index = fd as usize;
        let word_index = bit_index / 32;
        let mut read_set = vec![0u32; word_index + 1];
        read_set[word_index] = 1u32 << (bit_index % 32);
        let mut timeout = libc::timeval {
            tv_sec: remaining.as_secs() as libc::time_t,
            tv_usec: remaining.subsec_micros() as libc::suseconds_t,
        };
        // SAFETY: `read_set` allocates at least `fd + 1` bits and `select$DARWIN_EXTSN`
        // accepts descriptor sets larger than `FD_SETSIZE` on macOS.
        unsafe {
            select_unlimited(
                fd + 1,
                read_set.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut timeout,
            )
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut polled = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = remaining.as_millis().min(i32::MAX as u128) as libc::c_int;
        // SAFETY: poll reads one descriptor entry and does not retain it.
        unsafe { libc::poll(&mut polled, 1, millis) }
    }
}

fn readable(file: &std::fs::File, deadline: std::time::Instant) -> bool {
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let fd = file.as_raw_fd();
        let ready = ready_before(fd, remaining);
        if ready > 0 {
            return true;
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            assert_eq!(
                error.kind(),
                std::io::ErrorKind::Interrupted,
                "wait for the health channel: {error}"
            );
        }
    }
}

fn read_pid(file: &mut std::fs::File, path: &std::path::Path) -> Result<i32, String> {
    let deadline = std::time::Instant::now() + FIXTURE_BOUND;
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match file.read(&mut byte) {
            Ok(0) => return Err(format!("{} closed before the pid line", path.display())),
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if !readable(file, deadline) {
                    return Err(format!(
                        "{} held no pid line within {FIXTURE_BOUND:?}",
                        path.display()
                    ));
                }
            }
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        }
    }
    String::from_utf8(line)
        .map_err(|error| format!("{} held a non-UTF-8 pid: {error}", path.display()))?
        .trim()
        .parse()
        .map_err(|error| format!("{} held no pid: {error}", path.display()))
}

fn read_eof(file: &mut std::fs::File, path: &std::path::Path) -> Result<(), String> {
    let deadline = std::time::Instant::now() + FIXTURE_BOUND;
    let mut buffer = [0u8; 4096];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if !readable(file, deadline) {
                    return Err(format!(
                        "a process still held {} after {FIXTURE_BOUND:?}",
                        path.display()
                    ));
                }
            }
            Err(error) => return Err(format!("read {}: {error}", path.display())),
        }
    }
}

async fn drained(stdout: &mut (impl tokio::io::AsyncRead + Unpin), pid: i32) {
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut rest = Vec::new();
        stdout.read_to_end(&mut rest).await.unwrap();
    })
    .await
    .unwrap_or_else(|_| panic!("{pid} still wrote to stdout after {:?}", started.elapsed()));
}

#[tokio::test]
async fn shell_resolution_follows_the_preference_and_never_fails_the_service() {
    let path = env(&[("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/sh")]);
    let ShellStatus::Available(login) = resolve_shell(Ok(None), &path).await else {
        panic!("a POSIX host has /bin/sh")
    };
    assert_eq!(login.executable_path, PathBuf::from("/bin/sh"));
    assert_eq!(login.edition, ShellEdition::Sh);
    assert_eq!(login.source, ShellSource::Login);
    assert_eq!(login.output_encoding, OutputEncoding::Utf8);

    let explicit = br#"{"version":1,"executablePath":"/bin/sh"}"#.to_vec();
    let ShellStatus::Available(chosen) = resolve_shell(Ok(Some(explicit)), &path).await else {
        panic!("/bin/sh is a candidate")
    };
    assert_eq!(chosen.source, ShellSource::Explicit);

    let missing = br#"{"version":1,"executablePath":"/nonexistent/zsh"}"#.to_vec();
    match resolve_shell(Ok(Some(missing)), &path).await {
        ShellStatus::Unavailable { code, reason } => {
            assert_eq!(code, EXEC_SHELL_UNAVAILABLE);
            assert!(reason.contains("/nonexistent/zsh"), "{reason}");
        }
        other => panic!("an explicit path never falls back: {other:?}"),
    }
    for invalid in [
        &br#"{"version":2}"#[..],
        br#"{"version":1,"shell":"bash"}"#,
        br#"{"version":1,"executablePath":"bin/bash"}"#,
        br#"{"version":1,"executablePath":""}"#,
        br#"{"executablePath":"/bin/sh"}"#,
        b"not json",
    ] {
        assert!(matches!(
            resolve_shell(Ok(Some(invalid.to_vec())), &path).await,
            ShellStatus::Unavailable {
                code: EXEC_SHELL_CONFIG_INVALID,
                ..
            }
        ));
    }
    assert!(matches!(
        resolve_shell(Err("unreadable".into()), &path).await,
        ShellStatus::Unavailable {
            code: EXEC_SHELL_CONFIG_INVALID,
            ..
        }
    ));
}

fn path_string(path: impl AsRef<std::path::Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

#[tokio::test]
async fn spawn_isolates_the_environment_and_terminate_releases_the_tree() {
    let platform = testing::current(ShellStatus::Unavailable {
        code: EXEC_SHELL_UNAVAILABLE,
        reason: "spawn does not need a shell".into(),
    });
    let cwd = std::env::temp_dir();

    let mut tree = testing::spawn_tree(
        &platform,
        ProcessSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "env; cat".into()],
            cwd: cwd.clone(),
            env: env(&[("ONLY", "this")]),
        },
    )
    .unwrap();
    let mut output = String::new();
    tree.stdout().read_to_string(&mut output).await.unwrap();
    assert!(tree.wait().await.unwrap().success());
    assert!(output.contains("ONLY=this"), "{output}");
    assert!(!output.contains("HOME="), "{output}");

    let spawn_tree = || {
        testing::spawn_tree(
            &platform,
            ProcessSpec {
                executable: "/bin/sh".into(),
                args: vec!["-c".into(), "sleep 100 & echo $!; wait".into()],
                cwd: cwd.clone(),
                env: vec![],
            },
        )
        .unwrap()
    };
    let grandchild = |tree: &mut ProcessTree| {
        let mut stdout = tree.stdout();
        async move {
            let mut line = Vec::new();
            let mut byte = [0u8];
            while stdout.read(&mut byte).await.unwrap() == 1 && byte[0] != b'\n' {
                line.push(byte[0]);
            }
            (
                String::from_utf8(line).unwrap().parse::<i32>().unwrap(),
                stdout,
            )
        }
    };
    let mut tree = spawn_tree();
    let (pid, mut stdout) = grandchild(&mut tree).await;
    assert!(alive(pid));
    tree.terminate().await.unwrap();
    drained(&mut stdout, pid).await;

    let mut tree = spawn_tree();
    let (pid, mut stdout) = grandchild(&mut tree).await;
    drop(tree);
    drained(&mut stdout, pid).await;

    assert!(
        testing::spawn_tree(
            &platform,
            ProcessSpec {
                executable: "/bin/sh".into(),
                args: vec!["-c".into(), "true".into()],
                cwd: cwd.join("dim-missing-cwd-for-spawn"),
                env: vec![],
            }
        )
        .is_err()
    );
}

#[tokio::test]
async fn unchanged_shell_preferences_reuse_detection_and_edits_recover() {
    const CHILD_HOME: &str = "DIM_TEST_SHELL_CACHE_HOME";
    let Some(home) = std::env::var_os(CHILD_HOME) else {
        let home = std::env::temp_dir().join(format!("dim-shell-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let home = home.canonicalize().unwrap();
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let shell = bin.join("bash");
        std::os::unix::fs::symlink("/bin/bash", &shell).unwrap();
        std::fs::write(
            home.join("exec-shell.json"),
            serde_json::json!({
                "version": 1, "executablePath": shell,
            })
            .to_string(),
        )
        .unwrap();
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host_platform_flow::unchanged_shell_preferences_reuse_detection_and_edits_recover",
                "--nocapture",
            ])
            .env(CHILD_HOME, &home)
            .env("SHELL", &shell)
            .env("PATH", &bin)
            .output()
            .await
            .unwrap();
        std::fs::remove_dir_all(home).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(
            stdout.contains("1 passed;"),
            "child shell-cache probe ran no test:\n{stdout}\n{stderr}"
        );
        return;
    };
    let home = PathBuf::from(home);
    let shell = home.join("bin/bash");
    std::fs::remove_file(&shell).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let storage = root
        .plugin(dim_agent_capabilities::file_storage::FileStoragePlugin::new(vec![home.clone()]));
    (&storage).await.unwrap();
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root
        .provide(dim_agent_capabilities::host_platform::toolchain::Toolchains::fixed(vec![]))
        .unwrap();
    let platform = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: Some((0, "exec-shell.json".into())),
                home: None,
            },
        )
        .unwrap(),
    );
    (&platform).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    assert!(matches!(
        platform.exec_shell().await,
        ShellStatus::Unavailable {
            code: EXEC_SHELL_UNAVAILABLE,
            ..
        }
    ));
    std::os::unix::fs::symlink("/bin/bash", &shell).unwrap();
    let selected = platform.exec_shell().await;
    assert!(matches!(selected, ShellStatus::Available(_)));
    std::fs::remove_file(&shell).unwrap();
    let cloned = (*platform).clone();
    for status in futures_util::future::join_all([platform.exec_shell(), cloned.exec_shell()]).await
    {
        assert_eq!(status, selected);
    }
    let config = home.join("exec-shell.json");
    let changed = serde_json::json!({"version":1,"executablePath":shell}).to_string() + "\n";
    std::fs::write(&config, &changed).unwrap();
    assert!(matches!(
        platform.exec_shell().await,
        ShellStatus::Unavailable {
            code: EXEC_SHELL_UNAVAILABLE,
            ..
        }
    ));
    std::os::unix::fs::symlink("/bin/bash", &shell).unwrap();
    assert_eq!(platform.exec_shell().await, selected);
    std::fs::write(&config, "invalid").unwrap();
    assert!(matches!(
        platform.exec_shell().await,
        ShellStatus::Unavailable {
            code: EXEC_SHELL_CONFIG_INVALID,
            ..
        }
    ));
    std::fs::remove_file(&config).unwrap();
    assert!(matches!(
        platform.exec_shell().await,
        ShellStatus::Available(_)
    ));
    root.shutdown().await.unwrap();
}

#[tokio::test]
async fn spawn_with_stdin_delivers_the_bytes_and_closes_the_pipe() {
    let platform = testing::current(ShellStatus::Unavailable {
        code: EXEC_SHELL_UNAVAILABLE,
        reason: "spawn does not need a shell".into(),
    });
    let cwd = std::env::temp_dir();
    let payload = br#"{"hook_event_name":"Stop"}"#.to_vec();
    let mut tree = testing::spawn_with_stdin_process(
        &platform,
        ProcessSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "cat; echo done".into()],
            cwd: cwd.clone(),
            env: vec![],
        },
        payload.clone(),
    )
    .unwrap();
    let mut output = String::new();
    tree.stdout().read_to_string(&mut output).await.unwrap();
    assert!(tree.wait().await.unwrap().success());
    assert_eq!(output, "{\"hook_event_name\":\"Stop\"}done\n");

    let mut tree = testing::spawn_with_stdin_process(
        &platform,
        ProcessSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "echo ok".into()],
            cwd,
            env: vec![],
        },
        vec![b'x'; 4 * 1024 * 1024],
    )
    .unwrap();
    let mut output = String::new();
    tree.stdout().read_to_string(&mut output).await.unwrap();
    assert!(tree.wait().await.unwrap().success());
    assert_eq!(output, "ok\n");
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn sandbox_backend_reports_the_bubblewrap_preparation_uses() {
    use std::os::unix::fs::PermissionsExt;
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(format!("dim-backend-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&base).unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.env = env(&[("PATH", base.to_str().unwrap())]);
    let platform = testing::platform_with(facts);
    assert!(matches!(
        platform.sandbox_backend(),
        SandboxBackend::Unavailable { reason } if reason.contains("bubblewrap")
    ));
    let bwrap = base.join("bwrap");
    std::fs::write(&bwrap, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(platform.sandbox_backend(), SandboxBackend::Available);
    std::fs::remove_dir_all(base).unwrap();
}

fn confined_facts(settings: Switches) -> HostFacts {
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(settings)));
    facts
}
fn confined_platform(settings: Switches) -> HostPlatform {
    testing::platform_with(confined_facts(settings))
}

fn switch_off() -> Switches {
    Switches {
        sandbox: false,
        network: false,
        strict: false,
        env: Vec::new(),
    }
}

fn quote(path: &std::path::Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn unique(name: &str) -> String {
    format!("{name}-{}", uuid::Uuid::new_v4().simple())
}

fn bash() -> Option<PathBuf> {
    let bash = PathBuf::from("/bin/bash");
    if bash.is_file() {
        return Some(bash);
    }
    std::env::var_os("PATH").and_then(|entries| {
        std::env::split_paths(&entries)
            .map(|directory| directory.join("bash"))
            .find(|candidate| candidate.is_file())
    })
}

fn perl() -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|entries| {
        std::env::split_paths(&entries)
            .map(|directory| directory.join("perl"))
            .find(|candidate| candidate.is_file())
    })
}

async fn confined(
    platform: &HostPlatform,
    script: &str,
    write: &std::path::Path,
    timeout: Duration,
) -> Result<ConfinedOutput, ConfinedError> {
    confined_for_test(
        platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.to_owned()],
            timeout,
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn a_confined_helper_reads_its_grants_and_writes_only_its_directory() {
    let base = std::env::temp_dir().join(unique("dim-confined"));
    let read = base.join("read");
    let write = base.join("write");
    std::fs::create_dir_all(&read).unwrap();
    std::fs::create_dir_all(&write).unwrap();
    let input = read.join("input.txt");
    std::fs::write(&input, "confined-input").unwrap();
    let platform = confined_platform(switch_off());
    #[cfg(not(target_os = "macos"))]
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        eprintln!("bubblewrap is not installed; the confined cases need it");
        std::fs::remove_dir_all(&base).unwrap();
        return;
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let temp_escape = std::env::temp_dir().join(unique("dim-confined-escape"));
    let home_escape = unique("dim-confined-escape");
    let script = format!(
        "cat {input} > /dev/null && echo read=yes || echo read=no\n\
         printf '%s' \"$(cat {input})\" > {write}/result.txt && echo write=yes || echo write=no\n\
         echo x > {read}/escape.txt 2>/dev/null && echo read-side=yes || echo read-side=no\n\
         echo x > {temp} 2>/dev/null && echo temp=yes || echo temp=no\n\
         echo x > \"$HOME/{home_escape}\" 2>/dev/null && echo home=yes || echo home=no\n",
        input = quote(&input),
        write = quote(&write),
        read = quote(&read),
        temp = quote(&temp_escape),
    );
    let has_home = std::env::var_os("HOME").is_some();

    let mut control = testing::spawn_tree(
        &platform,
        ProcessSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.clone().into()],
            cwd: write.clone(),
            env: vec![],
        },
    )
    .unwrap();
    let mut control_output = String::new();
    control
        .stdout()
        .read_to_string(&mut control_output)
        .await
        .unwrap();
    assert!(control.wait().await.unwrap().success());
    for probe in ["read=yes", "write=yes", "read-side=yes", "temp=yes"] {
        assert!(
            control_output.contains(probe),
            "the unconfined control did not report {probe}: {control_output}"
        );
    }
    std::fs::remove_file(&temp_escape).unwrap();
    std::fs::remove_file(read.join("escape.txt")).unwrap();

    let output = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![],
        },
        Confinement {
            read: vec![input.clone()],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output.confined, "the helper must report its confinement");
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = String::from_utf8(output.stdout).unwrap();
    for probe in ["read=yes", "write=yes", "read-side=no", "temp=no"] {
        assert!(
            output.contains(probe),
            "the confined helper did not report {probe}: {output}"
        );
    }
    assert!(
        output.contains("home=no") || !has_home,
        "a confined helper must not write into the home: {output}"
    );
    assert_eq!(
        std::fs::read_to_string(write.join("result.txt")).unwrap(),
        "confined-input"
    );
    assert!(!read.join("escape.txt").exists());
    assert!(!temp_escape.exists());

    let Some(bash) = bash() else {
        eprintln!("bash is not installed; the loopback probe is skipped");
        std::fs::remove_dir_all(&base).unwrap();
        return;
    };
    let probe = format!(
        "if exec 3<>/dev/tcp/127.0.0.1/{port} 2>/dev/null; then echo tcp=yes; else echo tcp=no; fi\n"
    );
    let mut control = testing::spawn_tree(
        &platform,
        ProcessSpec {
            executable: bash.clone(),
            args: vec!["-c".into(), probe.clone().into()],
            cwd: write.clone(),
            env: vec![],
        },
    )
    .unwrap();
    let mut control_output = String::new();
    control
        .stdout()
        .read_to_string(&mut control_output)
        .await
        .unwrap();
    assert!(control.wait().await.unwrap().success());
    assert!(
        control_output.contains("tcp=yes"),
        "the unconfined control did not reach the listener: {control_output}"
    );
    let output = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: bash,
            args: vec!["-c".into(), probe.into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output.confined, "the helper must report its confinement");
    assert!(output.status.success());
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.contains("tcp=no"),
        "a confined helper reached a loopback listener: {output}"
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_timeout_kills_its_grandchild() {
    let base = std::env::temp_dir().join(unique("dim-confined-timeout"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let health = Health::start(&write);
    let script = format!(
        "exec 9>{}\nsleep 100 &\necho $! >&9\nwait\n",
        quote(health.path())
    );
    let platform = confined_platform(switch_off());
    let result = confined(&platform, &script, &write, Duration::from_millis(300)).await;
    assert!(
        matches!(result, Err(ConfinedError::TimedOut)),
        "{:?}",
        result.err()
    );
    health.ended().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_stdout_cap_kills_the_tree() {
    let base = std::env::temp_dir().join(unique("dim-confined-cap"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let health = Health::start(&write);
    let script = format!(
        "exec 9>{}\nsleep 100 &\necho $! >&9\nwhile :; do echo 0123456789abcdef; done\n",
        quote(health.path())
    );
    let platform = confined_platform(switch_off());
    let result = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(
            result,
            Err(ConfinedError::OutputLimit {
                stream: ConfinedStream::Stdout
            })
        ),
        "{:?}",
        result.err()
    );
    health.ended().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_cancel_kills_the_tree() {
    let base = std::env::temp_dir().join(unique("dim-confined-cancel"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let mut health = Health::start(&write);
    let script = format!(
        "exec 9>{}\nsleep 100 &\necho $! >&9\nwait\n",
        quote(health.path())
    );
    let platform = confined_platform(switch_off());
    let cancel = CancellationToken::new();
    let (result, cancelled_at) = tokio::join!(
        confined_for_test(
            &platform,
            ConfinedSpec {
                executable: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                env: vec![],
            },
            Confinement {
                read: vec![],
                write: vec![write.clone()],
                timeout: Duration::from_secs(30),
                stdout_limit: 64 * 1024,
                stderr_limit: 64 * 1024,
                services: SystemServices::None,
            },
            cancel.clone(),
        ),
        async {
            health.spawned().await;
            let cancelled_at = std::time::Instant::now();
            cancel.cancel();
            cancelled_at
        },
    );
    assert!(
        matches!(result, Err(ConfinedError::Cancelled)),
        "{:?}",
        result.err()
    );
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(10),
        "cancel waited for the helper"
    );
    health.ended().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_refuses_relative_and_missing_paths() {
    let base = std::env::temp_dir().join(unique("dim-confined-invalid"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let file = base.join("file");
    std::fs::write(&file, "x").unwrap();
    let platform = confined_platform(switch_off());
    let missing = base.join("missing");
    let cases = [
        Confinement {
            read: vec![PathBuf::from("relative.txt")],
            write: vec![write.clone()],
            timeout: Duration::from_secs(5),
            stdout_limit: 1024,
            stderr_limit: 1024,
            services: SystemServices::None,
        },
        Confinement {
            read: vec![missing],
            write: vec![write.clone()],
            timeout: Duration::from_secs(5),
            stdout_limit: 1024,
            stderr_limit: 1024,
            services: SystemServices::None,
        },
        Confinement {
            read: vec![],
            write: vec![file],
            timeout: Duration::from_secs(5),
            stdout_limit: 1024,
            stderr_limit: 1024,
            services: SystemServices::None,
        },
    ];
    for confinement in cases {
        let result = confined_for_test(
            &platform,
            ConfinedSpec {
                executable: "/bin/sh".into(),
                args: vec!["-c".into(), "true".into()],
                env: vec![],
            },
            confinement,
            CancellationToken::new(),
        )
        .await;
        assert!(
            matches!(result, Err(ConfinedError::InvalidPath { .. })),
            "{:?}",
            result.err()
        );
    }
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_host_without_bubblewrap_runs_the_confined_helper_unconfined() {
    let base = std::env::temp_dir().join(unique("dim-confined-unconfined"));
    let write = base.join("write");
    let bin = base.join("bin");
    std::fs::create_dir_all(&write).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let mut facts = confined_facts(switch_off());
    facts.env = env(&[("PATH", bin.to_str().unwrap())]);
    let platform = testing::platform_with(facts);
    let output = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "echo artifact > artifact.txt".into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output.status.success());
    assert!(!output.confined, "a host without bubblewrap cannot confine");
    assert_eq!(
        std::fs::read_to_string(write.join("artifact.txt")).unwrap(),
        "artifact\n"
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn the_isolation_switch_does_not_change_a_confined_helper() {
    let base = std::env::temp_dir().join(unique("dim-confined-switch"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let platform = confined_platform(Switches {
        sandbox: true,
        network: true,
        strict: false,
        env: Vec::new(),
    });
    #[cfg(not(target_os = "macos"))]
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        eprintln!("bubblewrap is not installed; the confined cases need it");
        std::fs::remove_dir_all(&base).unwrap();
        return;
    }
    let Some(bash) = bash() else {
        eprintln!("bash is not installed; the loopback probe is skipped");
        std::fs::remove_dir_all(&base).unwrap();
        return;
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = format!(
        "if exec 3<>/dev/tcp/127.0.0.1/{port} 2>/dev/null; then echo tcp=yes; else echo tcp=no; fi\n"
    );
    let output = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: bash,
            args: vec!["-c".into(), script.into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output.confined);
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.contains("tcp=no"),
        "Sandboxed · Network allowed must not lift a confined helper's denial: {output}"
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_leaves_no_process_after_it_exits() {
    let base = std::env::temp_dir().join(unique("dim-confined-exit"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let health = Health::start(&write);
    let script = format!(
        "exec 9>{}\nsleep 100 >/dev/null 2>&1 &\necho $! >&9\nexit 0\n",
        quote(health.path())
    );
    let platform = confined_platform(switch_off());
    let output = confined(&platform, &script, &write, Duration::from_secs(30))
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    health.ended().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_returns_when_its_root_exits_with_a_descendant_on_its_pipes() {
    let base = std::env::temp_dir().join(unique("dim-confined-drain"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let health = Health::start(&write);
    let script = format!(
        "exec 9>{}\nsleep 100 &\necho $! >&9\necho done\nexit 0\n",
        quote(health.path())
    );
    let platform = confined_platform(switch_off());
    let started = std::time::Instant::now();
    let output = confined(&platform, &script, &write, Duration::from_secs(30))
        .await
        .expect("the root exited at once");
    let elapsed = started.elapsed();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("done"), "{stdout:?}");
    assert!(
        elapsed < Duration::from_secs(5),
        "the call took {elapsed:?} for a root that exited at once"
    );
    health.ended().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_returns_when_an_escaped_descendant_holds_its_pipes() {
    let Some(perl) = perl() else {
        println!("skipping the escaped-descendant probe: perl is not on PATH");
        return;
    };
    let base = std::env::temp_dir().join(unique("dim-confined-escape"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let pid_file = write.join("escapee.pid");
    let escape = format!(
        "use Fcntl qw(:flock); setpgrp(0, 0); open my $f, q(>), q({}) or die; \
         flock($f, LOCK_EX) or die; syswrite($f, $$) or die; sleep 100;",
        pid_file.display()
    );
    let script = format!(
        "{} -e '{}' &\nwhile [ ! -s {} ]; do sleep 0.01; done\necho done\nexit 0\n",
        quote(&perl),
        escape,
        quote(&pid_file)
    );
    let platform = confined_platform(switch_off());
    let started = std::time::Instant::now();
    let output = confined(&platform, &script, &write, Duration::from_secs(30))
        .await
        .expect("the root exited at once");
    let elapsed = started.elapsed();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("done"), "{stdout:?}");
    assert!(
        elapsed < Duration::from_secs(5),
        "the call took {elapsed:?} with the drain bound at one second"
    );
    #[cfg(target_os = "linux")]
    if output.confined {
        std::fs::File::open(&pid_file)
            .unwrap()
            .try_lock()
            .expect("the descendant must release its file lock when the PID namespace ends");
        std::fs::remove_dir_all(&base).unwrap();
        return;
    }
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .expect("the escapee records its pid")
        .trim()
        .parse()
        .unwrap();
    assert!(
        alive(pid),
        "the escapee {pid} ended with the group, so this probe no longer proves the limit"
    );
    // SAFETY: the probe records the pid of the process it started, and the
    // kill ends that escaped process.
    let killed = unsafe { libc::kill(pid, libc::SIGKILL) };
    assert_eq!(killed, 0, "the escaped process {pid} could not be killed");
    let released = std::fs::File::open(&pid_file).unwrap();
    let (locked, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = locked.send(released.lock());
    });
    received
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|_| panic!("the escaped process {pid} kept its file lock"))
        .expect("the escapee must release its file lock when it dies");
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_stderr_cap_kills_the_tree() {
    let base = std::env::temp_dir().join(unique("dim-confined-stderr"));
    let write = base.join("write");
    std::fs::create_dir_all(&write).unwrap();
    let health = Health::start(&write);
    let script = format!(
        "exec 9>{}\nsleep 100 &\necho $! >&9\nwhile :; do echo 0123456789abcdef >&2; done\n",
        quote(health.path())
    );
    let platform = confined_platform(switch_off());
    let result = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(
            result,
            Err(ConfinedError::OutputLimit {
                stream: ConfinedStream::Stderr
            })
        ),
        "{:?}",
        result.err()
    );
    health.ended().await;
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn a_confined_helper_gets_the_allowlist_plus_its_own_environment() {
    let base = std::env::temp_dir().join(unique("dim-confined-env"));
    let write = base.join("write");
    let temporary = write.join("tmp");
    std::fs::create_dir_all(&temporary).unwrap();
    let mut facts = confined_facts(switch_off());
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    facts.env = env(&[
        ("PATH", &path),
        ("HOME", "/service-home"),
        ("LANG", "C"),
        ("DIM_CONFINED_FIXTURE_SECRET", "service-only"),
    ]);
    let platform = testing::platform_with(facts);
    let mktemp = write.join("mktemp.txt");
    let script = format!(
        "env\nmktemp \"$TMPDIR/dim-helper.XXXXXX\" > {}\n",
        quote(&mktemp)
    );
    let output = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: env(&[
                ("HELPER_ONLY", "1"),
                ("HOME", write.to_str().unwrap()),
                ("TMPDIR", temporary.to_str().unwrap()),
            ]),
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(30),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = output.lines().collect();
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("DIM_CONFINED_FIXTURE_SECRET=")),
        "the service environment reached the helper: {output}"
    );
    assert!(
        lines.contains(&"HELPER_ONLY=1"),
        "the helper's own entry is missing: {output}"
    );
    let homes: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("HOME="))
        .collect();
    let expected = format!("HOME={}", write.display());
    assert_eq!(homes, [expected.as_str()], "unexpected HOME: {output}");
    assert!(
        lines.contains(&format!("PATH={path}").as_str()),
        "PATH is not the captured value: {output}"
    );
    assert!(
        lines.contains(&"LANG=C"),
        "LANG is not the captured value: {output}"
    );
    let created = std::fs::read_to_string(&mktemp).expect("mktemp records its file");
    let created = PathBuf::from(created.trim());
    assert!(
        created.starts_with(&temporary),
        "{created:?} is not inside the helper's TMPDIR {temporary:?}"
    );
    assert!(created.exists());
    std::fs::remove_dir_all(&base).unwrap();
}

fn runtime_fixture(base: &std::path::Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = base.join(name);
    std::fs::create_dir_all(&bin).unwrap();
    let tool = bin.join("fixturetool");
    std::fs::write(&tool, "#!/bin/sh\necho fixture\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn toolchain_platform(pairs: &[(&str, &str)], toolchains: Vec<InstalledToolchain>) -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.env = env(pairs);
    facts.toolchain = Some(Toolchains::fixed(toolchains));
    testing::platform_with(facts)
}

#[tokio::test]
async fn an_exec_resolves_a_command_only_the_toolchain_source_provides() {
    let base = std::env::temp_dir().join(unique("dim-toolchain"));
    let bin = runtime_fixture(&base, "runtimes/node-v-test/bin");
    let installed = InstalledToolchain {
        bin: bin.clone(),
        root: bin.parent().unwrap().to_path_buf(),
    };
    let platform = toolchain_platform(&[("PATH", "/usr/bin:/bin")], vec![installed]);
    let (spec, _) = testing::build_process_spec(&platform, "command -v fixturetool", &base)
        .await
        .unwrap();
    let mut tree = testing::spawn_tree(&platform, spec).unwrap();
    let mut output = String::new();
    tree.stdout().read_to_string(&mut output).await.unwrap();
    assert!(tree.wait().await.unwrap().success());
    assert_eq!(output.trim(), bin.join("fixturetool").to_str().unwrap());

    let shadow = runtime_fixture(&base, "shadow");
    let installed = InstalledToolchain {
        bin: bin.clone(),
        root: bin.parent().unwrap().to_path_buf(),
    };
    let platform = toolchain_platform(&[("PATH", shadow.to_str().unwrap())], vec![installed]);
    let (spec, _) = testing::build_process_spec(&platform, "command -v fixturetool", &base)
        .await
        .unwrap();
    let mut tree = testing::spawn_tree(&platform, spec).unwrap();
    let mut output = String::new();
    tree.stdout().read_to_string(&mut output).await.unwrap();
    assert!(tree.wait().await.unwrap().success());
    assert_eq!(
        output.trim(),
        shadow.join("fixturetool").to_str().unwrap(),
        "a command on the base PATH is not replaced by the runtime's"
    );
    std::fs::remove_dir_all(base).unwrap();
}

fn never_cancelled() -> dim_agent_capabilities::host::CancelledFn {
    let never = CancellationToken::new();
    std::sync::Arc::new(move || {
        let never = never.clone();
        Box::pin(async move {
            never.cancelled().await;
            Ok(())
        })
    })
}

#[tokio::test]
async fn the_host_platform_service_answers_info() {
    let platform = testing::current(ShellStatus::Unavailable {
        code: "TEST",
        reason: "no shell".into(),
    });
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    root.provide_as::<HostPlatform>(std::sync::Arc::new(platform.clone()))
        .unwrap();
    let face = root
        .get_at::<dyn rutis_bridge::session::HostDispatch>(&rutis_bridge::session::host_key(
            "hostPlatform",
        ))
        .expect("hostPlatform is served");
    let reply =
        rutis_bridge::session::settle(face.invoke("info", serde_json::json!([]).into()).unwrap())
            .await
            .unwrap()
            .json()
            .unwrap();
    assert_eq!(
        reply,
        serde_json::to_value(platform.info().await.unwrap()).unwrap()
    );
}

#[test]
fn public_output_has_no_event_fields() {
    assert!(
        serde_json::from_value::<OutputRequest>(serde_json::json!({
            "taskId": "task",
            "eventCursor": 0
        }))
        .is_err()
    );
    let reply = serde_json::to_value(OutputPageReply {
        text: "done".into(),
        bytes: 4,
        total_bytes: 4,
        next_cursor: None,
        truncated: false,
        retained_from: 0,
        reset: None,
    })
    .unwrap();
    assert!(reply.get("events").is_none());
    assert!(reply.get("nextEventCursor").is_none());
    assert!(reply.get("eventRetainedFrom").is_none());
    assert!(reply.get("state").is_none());
}

#[test]
fn task_failure_serializes_with_its_code() {
    assert_eq!(
        serde_json::to_value(TaskFailure::OutputWriteFailed {
            message: "disk full".into()
        })
        .unwrap(),
        serde_json::json!({"code": "output_write_failed", "message": "disk full"})
    );
    assert_eq!(
        serde_json::to_value(TaskFailure::ShellExited).unwrap(),
        serde_json::json!({"code": "shell_exited"})
    );
}

#[tokio::test]
async fn the_host_platform_service_starts_and_waits_for_a_command() {
    let dir = std::env::temp_dir().join(unique("dim-host-service"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let face = root
        .get_at::<dyn rutis_bridge::session::HostDispatch>(&rutis_bridge::session::host_key(
            "hostPlatform",
        ))
        .unwrap();
    let invoke = |method: &'static str, request: serde_json::Value| {
        let face = face.clone();
        async move {
            rutis_bridge::session::settle(
                face.invoke(method, serde_json::json!([request]).into())
                    .unwrap(),
            )
            .await?
            .json()
        }
    };
    let path = dir.to_string_lossy().into_owned();
    let cancel = {
        let pending = rutis_bridge::session::Value::future(std::future::pending::<
            Result<rutis_bridge::session::Value, rutis_bridge::session::Error>,
        >());
        rutis_bridge::session::Value::callback(move |_| Ok(pending.clone()))
    };
    let spawn = rutis_bridge::session::settle(
        face.invoke(
            "spawn",
            rutis_bridge::session::Value::List(vec![
                serde_json::json!({
                    "taskId": "service-task",
                    "command": "printf hi",
                    "cwd": path,
                    "workspace": path,
                    "roots": [path],
                    "outputDir": path,
                    "timeoutMs": 10000
                })
                .into(),
                cancel,
            ]),
        )
        .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(spawn["taskId"], "service-task");
    let terminal = serde_json::to_value(
        platform
            .wait(
                WaitRequest {
                    task_id: "service-task".into(),
                    timeout_ms: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(terminal["status"], "exited");
    assert_eq!(terminal["text"], "hi");
    assert!(terminal.get("failure").is_none());
    assert_eq!(terminal["preview"], "hi");
    assert_eq!(terminal["outputPath"], spawn["outputPath"]);
    let page = invoke(
        "output",
        serde_json::json!({"taskId": "service-task", "limit": 16}),
    )
    .await
    .unwrap();
    assert_eq!(page["text"], "hi");
    invoke("settle", serde_json::json!({"taskId": "service-task"}))
        .await
        .unwrap();
    let missing = platform
        .wait(
            WaitRequest {
                task_id: "service-task".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap_err();
    assert!(matches!(missing, HostPlatformError::TaskUnknown));

    platform
        .spawn(
            SpawnRequest {
                task_id: "long-task".into(),
                command: "seq 1 2500".into(),
                cwd: path.clone(),
                workspace: path.clone(),
                roots: vec![path.clone()],
                grants: Vec::new(),
                output_dir: path.clone(),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let long = platform
        .wait(
            WaitRequest {
                task_id: "long-task".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(long.status, WaitStatus::Exited);
    let text = long.text.expect("an inline task keeps its complete text");
    assert_eq!(text.lines().count(), 2_500);
    assert!(long.preview.lines().count() <= 2_000);
    assert!(long.preview.lines().count() < text.lines().count());
    let retained = platform
        .retain_output(TaskRequest {
            task_id: "long-task".into(),
        })
        .await
        .unwrap();
    let file = std::fs::read_to_string(&retained.output_path).unwrap();
    assert_eq!(file, text);
    let page = platform
        .output(OutputRequest {
            task_id: "long-task".into(),
            cursor: None,
            limit: Some(64 * 1024),
        })
        .await
        .unwrap();
    assert_eq!(page.text, text);
    platform
        .settle(TaskRequest {
            task_id: "long-task".into(),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn the_host_platform_service_serves_a_shell() {
    let dir = std::env::temp_dir().join(unique("dim-host-shell"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let face = root
        .get_at::<dyn rutis_bridge::session::HostDispatch>(&rutis_bridge::session::host_key(
            "hostPlatform",
        ))
        .unwrap();
    let invoke = |method: &'static str, request: serde_json::Value| {
        let face = face.clone();
        async move {
            rutis_bridge::session::settle(
                face.invoke(method, serde_json::json!([request]).into())
                    .unwrap(),
            )
            .await?
            .json()
        }
    };
    let path = dir.to_string_lossy().into_owned();
    invoke(
        "shell",
        serde_json::json!({
            "taskId": "service-shell",
            "cwd": path,
            "workspace": path,
            "roots": [path],
            "outputDir": path,
            "cols": 80,
            "rows": 24
        }),
    )
    .await
    .unwrap();
    invoke(
        "write",
        serde_json::json!({"taskId": "service-shell", "data": "cHJpbnRmIGhpOyBleGl0IDcK"}),
    )
    .await
    .unwrap();
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: "service-shell".into(),
                timeout_ms: Some(10000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status, WaitStatus::Exited);
    assert_eq!(terminal.exit_code, Some(7));
    assert!(terminal.preview.contains("hi"));
    assert!(std::path::Path::new(terminal.output_path.as_deref().unwrap()).exists());
    assert!(
        std::fs::read_to_string(terminal.output_path.as_deref().unwrap())
            .unwrap()
            .contains("hi")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(terminal.output_path.as_deref().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let page = invoke(
        "output",
        serde_json::json!({"taskId": "service-shell", "limit": 4096}),
    )
    .await
    .unwrap();
    assert!(page["text"].as_str().unwrap().contains("hi"));
    assert!(matches!(
        platform
            .write(ShellWrite {
                task_id: "service-shell".into(),
                data: String::new(),
                command: None,
                job: None,
            })
            .await,
        Err(HostPlatformError::TaskEnded)
    ));
    invoke("settle", serde_json::json!({"taskId": "service-shell"}))
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "service-shell".into(),
        })
        .await
        .unwrap();
    assert!(std::path::Path::new(terminal.output_path.as_deref().unwrap()).exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn the_host_platform_service_runs_a_command_with_stdin() {
    let dir = std::env::temp_dir().join(unique("dim-host-stdin"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let never = CancellationToken::new();
    let cancelled: dim_agent_capabilities::host::CancelledFn = std::sync::Arc::new(move || {
        let never = never.clone();
        Box::pin(async move {
            never.cancelled().await;
            Ok(())
        })
    });
    let reply = platform
        .spawn_with_stdin(
            SpawnWithStdinRequest {
                command: "cat".into(),
                program: None,
                args: Vec::new(),
                cwd: path_string(&dir),
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                stdin: Some("aGk=".into()),
                timeout_ms: 10000,
                limits: OutputLimits {
                    stdout: 64 * 1024,
                    stderr: 64 * 1024,
                },
            },
            cancelled,
        )
        .await
        .unwrap();
    assert_eq!(reply.status, SpawnWithStdinStatus::Exited);
    assert_eq!(reply.exit_code, Some(0));
    assert_eq!(reply.stdout, "aGk=");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn the_host_platform_service_runs_a_confined_helper() {
    let dir = std::env::temp_dir().join(unique("dim-host-confined"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let never = CancellationToken::new();
    let cancelled: dim_agent_capabilities::host::CancelledFn = std::sync::Arc::new(move || {
        let never = never.clone();
        Box::pin(async move {
            never.cancelled().await;
            Ok(())
        })
    });
    let reply = platform
        .spawn_confined(
            ConfinedRequest {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "printf hi; printf err >&2".into()],
                read: vec![],
                write: vec![path_string(&dir)],
                env: Default::default(),
                timeout_ms: 10000,
                output_limit: OutputLimits {
                    stdout: 64 * 1024,
                    stderr: 64 * 1024,
                },
                services: dim_agent_capabilities::host_platform::SystemServices::None,
            },
            cancelled,
        )
        .await
        .unwrap();
    assert_eq!(reply.status, Some(0));
    assert_eq!(reply.stdout, "aGk=");
    assert_eq!(reply.stderr, "ZXJy");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn the_host_platform_service_removes_output_and_composes_a_path() {
    let dir = std::env::temp_dir().join(unique("dim-host-remove"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let output = dir.join(".dim/exec/session/branch");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(output.join("command.log"), b"output").unwrap();
    platform
        .remove_output_directory(RemoveOutputDirectoryRequest {
            path: path_string(&output),
        })
        .await
        .unwrap();
    assert!(!output.exists());
    let bin = dir.join("runtimes/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let with_toolchain = toolchain_platform(
        &[("PATH", "/bin")],
        vec![InstalledToolchain {
            bin,
            root: dir.join("runtimes"),
        }],
    );
    let path = with_toolchain
        .child_path(ChildPathRequest {
            directories: vec!["/opt/dim".into()],
            base: "/bin".into(),
        })
        .unwrap();
    assert!(path.contains("/opt/dim"));
    assert!(path.contains("/bin"));
    let refused = platform
        .remove_output_directory(RemoveOutputDirectoryRequest {
            path: path_string(dir.join(".dim/exec")),
        })
        .await
        .unwrap_err();
    assert!(matches!(refused, HostPlatformError::Invalid(_)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_wait_timeout_leaves_the_command_running() {
    let dir = std::env::temp_dir().join(unique("dim-host-wait-timeout"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let path = dir.to_string_lossy().into_owned();
    let spawn: serde_json::Value = serde_json::to_value(
        platform
            .spawn(
                SpawnRequest {
                    task_id: "wait-timeout".into(),
                    command: "sleep 0.3".into(),
                    cwd: path_string(&dir),
                    workspace: path_string(&dir),
                    roots: vec![path_string(&dir)],
                    grants: Vec::new(),
                    output_dir: path_string(&dir),
                    timeout_ms: None,
                    confine: SpawnConfine::Settings,
                    program: None,
                    args: Vec::new(),
                    stdin: SpawnStdin::Null,
                    stdout: StdoutSink::Capture,
                    stderr: StderrSink::Merge,
                    env: Default::default(),
                    remove_env_prefixes: Vec::new(),
                    temp_scope: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(spawn["taskId"], "wait-timeout");
    let first = platform
        .wait(
            WaitRequest {
                task_id: "wait-timeout".into(),
                timeout_ms: Some(10),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(first.status, WaitStatus::Running);
    let second = platform
        .wait(
            WaitRequest {
                task_id: "wait-timeout".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(second.status, WaitStatus::Exited);
    platform
        .settle(TaskRequest {
            task_id: "wait-timeout".into(),
        })
        .await
        .unwrap();
    let _ = path;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn output_removal_refuses_traversal_and_links() {
    let dir = std::env::temp_dir().join(unique("dim-host-remove-safety"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let exec_root = dir.join(".dim/exec");
    let outside = dir.join("outside");
    std::fs::create_dir_all(exec_root.join("session/branch")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep"), b"keep").unwrap();
    let traversal = exec_root.join("session/branch/../../outside");
    let error = platform
        .remove_output_directory(RemoveOutputDirectoryRequest {
            path: path_string(traversal),
        })
        .await
        .unwrap_err();
    assert!(matches!(error, HostPlatformError::Invalid(_)));
    assert!(outside.join("keep").exists());
    let root_error = platform
        .remove_output_directory(RemoveOutputDirectoryRequest {
            path: path_string(&exec_root),
        })
        .await
        .unwrap_err();
    assert!(matches!(root_error, HostPlatformError::Invalid(_)));
    #[cfg(unix)]
    {
        let link = exec_root.join("session/link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let link_error = platform
            .remove_output_directory(RemoveOutputDirectoryRequest {
                path: path_string(link),
            })
            .await
            .unwrap_err();
        assert!(matches!(link_error, HostPlatformError::Invalid(_)));
        assert!(outside.join("keep").exists());
        let real = exec_root.join("session/real");
        std::fs::create_dir_all(real.join("child")).unwrap();
        let alias = exec_root.join("session/alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let component = platform
            .remove_output_directory(RemoveOutputDirectoryRequest {
                path: path_string(alias.join("child")),
            })
            .await
            .unwrap_err();
        assert!(matches!(component, HostPlatformError::Invalid(_)));
        assert!(real.join("child").exists());
    }
    platform
        .remove_output_directory(RemoveOutputDirectoryRequest {
            path: path_string(exec_root.join("session/absent")),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn remove_output_directory_accepts_a_symlinked_home() {
    let dir = std::env::temp_dir().join(unique("dim-host-remove-symlink"));
    let home = dir.join("real-home");
    std::fs::create_dir_all(&home).unwrap();
    let alias = dir.join("alias-home");
    std::os::unix::fs::symlink(&home, &alias).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(alias.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    let output = alias.join(".dim/exec/session/branch");
    std::fs::create_dir_all(&output).unwrap();
    platform
        .remove_output_directory(RemoveOutputDirectoryRequest {
            path: path_string(&output),
        })
        .await
        .unwrap();
    assert!(!output.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_shell_burst_completes_without_a_private_subscriber() {
    let dir = std::env::temp_dir().join(unique("dim-host-burst"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    platform
        .shell(ShellRequest {
            task_id: "burst-shell".into(),
            cwd: path_string(&dir),
            workspace: path_string(&dir),
            roots: vec![path_string(&dir)],
            grants: Vec::new(),
            output_dir: path_string(&dir),
            cols: 80,
            rows: 24,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
    let token = format!("BURST-{}", uuid::Uuid::new_v4().simple());
    std::fs::write(dir.join("burst-token"), &token).unwrap();
    const PRIVATE_EVENT_LIMIT_KIB: u64 = 1024;
    const PTY_READ_KIB: u64 = 4;
    let kib_lines = PRIVATE_EVENT_LIMIT_KIB + 3 * PTY_READ_KIB;
    let burst = format!(
        "printf '%s%s\\n' '__DIM_START_aaaabbbb_' 'ccccdddd__'; printf '%01023d\\n' $(seq 1 {kib_lines}); printf 'OUTPUT-'; cat '{}'; printf '\\n'; printf '%s%s%d\\n' '__DIM_END_eeeefaff_' '00001111__' 0",
        dir.join("burst-token").display()
    ) + "\n";
    platform
        .write(ShellWrite {
            task_id: "burst-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(burst.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "burst-command".into(),
                start_marker: "__DIM_START_aaaabbbb_ccccdddd__".into(),
                end_marker: "__DIM_END_eeeefaff_00001111__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let mut seen = false;
    let mut last = String::new();
    for _ in 0..6000 {
        let page = platform
            .output(OutputRequest {
                task_id: "burst-shell".into(),
                cursor: None,
                limit: Some(64 * 1024),
            })
            .await
            .unwrap();
        last = page.text;
        if last.contains(&token) {
            assert!(page.total_bytes > PRIVATE_EVENT_LIMIT_KIB * 1024);
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        seen,
        "the shell output never reached the public page: {last:?}"
    );
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: "burst-command".into(),
                timeout_ms: Some(30_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status, WaitStatus::Exited);
    platform
        .settle(TaskRequest {
            task_id: "burst-command".into(),
        })
        .await
        .unwrap();
    platform
        .kill(TaskRequest {
            task_id: "burst-shell".into(),
        })
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "burst-shell".into(),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_shell_command_capture_is_owned_by_the_host() {
    let dir = std::env::temp_dir().join(unique("dim-host-command-capture"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    platform
        .shell(ShellRequest {
            task_id: "capture-shell".into(),
            cwd: path_string(&dir),
            workspace: path_string(&dir),
            roots: vec![path_string(&dir)],
            grants: Vec::new(),
            output_dir: path_string(&dir),
            cols: 80,
            rows: 24,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
    platform
        .write(ShellWrite {
            task_id: "capture-shell".into(),
            data: "cHJpbnRmICclcyVzXG4nICdfX0RJTV9TVEFSVF9hYWFhYmJiYl8nICdjY2NjZGRkZF9fJzsgcHJpbnRmICclcyVzJWRcbicgJ19fRElNX0VORF8xMTExMjIyMl8nICczMzMzNDQ0NF9fJyAwOyBwcmludGYgaGk7IHByaW50ZiAnJXMlcyVkXG4nICdfX0RJTV9FTkRfZWVlZWZmZmZfJyAnMDAwMDExMTFfXycgMAo=".into(),
            command: Some(ShellCommandStart {
                task_id: "owner-command".into(),
                start_marker: "__DIM_START_aaaabbbb_ccccdddd__".into(),
                end_marker: "__DIM_END_eeeeffff_00001111__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let finished = platform
        .wait(
            WaitRequest {
                task_id: "owner-command".into(),
                timeout_ms: Some(10_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(finished.status, WaitStatus::Exited);
    let page = platform
        .output(OutputRequest {
            task_id: "owner-command".into(),
            cursor: None,
            limit: Some(4096),
        })
        .await
        .unwrap();
    assert!(page.text.contains("hi"), "{:?}", page.text);
    assert!(!page.text.contains("11112222"), "{:?}", page.text);
    let tail = platform
        .tail(TaskRequest {
            task_id: "owner-command".into(),
        })
        .await
        .unwrap();
    assert!(tail.text.contains("hi"), "{:?}", tail.text);
    let retained = platform
        .retain_output(TaskRequest {
            task_id: "owner-command".into(),
        })
        .await
        .unwrap();
    assert!(retained.output_path.ends_with(".log"));
    platform
        .settle(TaskRequest {
            task_id: "owner-command".into(),
        })
        .await
        .unwrap();
    let failing = "printf '%s%s' '__DIM_START_aaaabbbb_' 'ccccdddd__'; false; printf '%s%s%d\\n' '__DIM_END_eeeeffff_' '00001111__' 3\n";
    platform
        .write(ShellWrite {
            task_id: "capture-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(failing.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "failing-command".into(),
                start_marker: "__DIM_START_aaaabbbb_ccccdddd__".into(),
                end_marker: "__DIM_END_eeeeffff_00001111__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let failed = platform
        .wait(
            WaitRequest {
                task_id: "failing-command".into(),
                timeout_ms: Some(10_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(failed.status, WaitStatus::Failed);
    assert_eq!(failed.exit_code, Some(3));
    assert_eq!(failed.failure, Some(TaskFailure::CommandFailed));
    assert_eq!(failed.text, None);
    platform
        .settle(TaskRequest {
            task_id: "failing-command".into(),
        })
        .await
        .unwrap();
    let capped = "printf '%s%s' '__DIM_START_22223333_' '44445555__'; head -c 65533 /dev/zero | tr '\\0' a; printf '\\n\\303\\251\\n'; printf '%s%s%d\\n' '__DIM_END_66667777_' '88889999__' 0\n";
    platform
        .write(ShellWrite {
            task_id: "capture-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(capped.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "capped-command".into(),
                start_marker: "__DIM_START_22223333_44445555__".into(),
                end_marker: "__DIM_END_66667777_88889999__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let capped_end = platform
        .wait(
            WaitRequest {
                task_id: "capped-command".into(),
                timeout_ms: Some(10_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(capped_end.status, WaitStatus::Exited);
    let inside = platform
        .output(OutputRequest {
            task_id: "capped-command".into(),
            cursor: Some(65_535),
            limit: Some(16),
        })
        .await
        .unwrap();
    assert!(inside.text.is_empty(), "{:?}", inside.text);
    assert_eq!(inside.bytes, 0);
    assert_eq!(inside.total_bytes, capped_end.output_bytes);
    assert!(inside.next_cursor.is_none());
    let whole = platform
        .output(OutputRequest {
            task_id: "capped-command".into(),
            cursor: Some(65_534),
            limit: Some(16),
        })
        .await
        .unwrap();
    assert_eq!(whole.text, "é");
    assert_eq!(whole.total_bytes, capped_end.output_bytes);
    assert_eq!(whole.bytes, 2);
    platform
        .settle(TaskRequest {
            task_id: "capped-command".into(),
        })
        .await
        .unwrap();
    let long = "printf '%s%s\\n' '__DIM_START_aaaabbbb_' 'ccccdddd__'; sleep 30\n";
    platform
        .write(ShellWrite {
            task_id: "capture-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(long.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "long-command".into(),
                start_marker: "__DIM_START_aaaabbbb_ccccdddd__".into(),
                end_marker: "__DIM_END_eeeefaff_00001111__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let second = platform
        .write(ShellWrite {
            task_id: "capture-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"echo second\n"),
            command: Some(ShellCommandStart {
                task_id: "second-command".into(),
                start_marker: "__DIM_START_11112222_33334444__".into(),
                end_marker: "__DIM_END_55556666_77778888__".into(),
            }),
            job: None,
        })
        .await;
    assert!(matches!(second, Err(HostPlatformError::TaskRunning)));
    let retained = platform
        .retain_output(TaskRequest {
            task_id: "capture-shell".into(),
        })
        .await
        .unwrap();
    platform
        .kill(TaskRequest {
            task_id: "capture-shell".into(),
        })
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "capture-shell".into(),
        })
        .await
        .unwrap();
    assert!(std::path::Path::new(&retained.output_path).exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_job_write_terminalizes_and_reads_its_output() {
    let dir = std::env::temp_dir().join(unique("dim-host-job"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    platform
        .shell(ShellRequest {
            task_id: "job-shell".into(),
            cwd: path_string(&dir),
            workspace: path_string(&dir),
            roots: vec![path_string(&dir)],
            grants: Vec::new(),
            output_dir: path_string(&dir),
            cols: 80,
            rows: 24,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
    let missing_parent = dir.join("missing").join("job-2.log");
    let invalid = platform
        .write(ShellWrite {
            task_id: "job-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"printf 'x'\n"),
            command: None,
            job: Some(ShellJobStart {
                task_id: "job-2".into(),
                end_marker: "__DIM_END_aaaabbbb_ccccdddd__".into(),
                output_path: missing_parent.to_string_lossy().into_owned(),
            }),
        })
        .await;
    assert!(matches!(invalid, Err(HostPlatformError::Invalid(_))));
    let output_path = dir.join("job-1.log");
    let line = format!(
        "printf '\\033'; printf '\\033['; printf '\\033[2~'; printf '\\033]0;t\\033\\\\'; printf 'job-output\\n' > '{}'; printf '%s%s%d\\n' '__DIM_END_aaaabbbb_' 'ccccdddd__' 0\n",
        output_path.display()
    );
    platform
        .write(ShellWrite {
            task_id: "job-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(line.as_bytes()),
            command: None,
            job: Some(ShellJobStart {
                task_id: "job-1".into(),
                end_marker: "__DIM_END_aaaabbbb_ccccdddd__".into(),
                output_path: output_path.to_string_lossy().into_owned(),
            }),
        })
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "job-1".into(),
                timeout_ms: Some(5_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Exited, "job reply: {reply:?}");
    assert_eq!(reply.exit_code, Some(0));
    let page = platform
        .output(OutputRequest {
            task_id: "job-1".into(),
            cursor: None,
            limit: Some(16 * 1024),
        })
        .await
        .unwrap();
    assert!(page.text.contains("job-output"), "{}", page.text);
    platform
        .settle(TaskRequest {
            task_id: "job-1".into(),
        })
        .await
        .unwrap();
    let reused = platform
        .write(ShellWrite {
            task_id: "job-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"printf 'again'\n"),
            command: None,
            job: Some(ShellJobStart {
                task_id: "job-1".into(),
                end_marker: "__DIM_END_aaaabbbb_ccccdddd__".into(),
                output_path: output_path.to_string_lossy().into_owned(),
            }),
        })
        .await;
    assert!(matches!(reused, Err(HostPlatformError::TaskExists)));
    platform
        .kill(TaskRequest {
            task_id: "job-shell".into(),
        })
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "job-shell".into(),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_without_a_pid_stays_running_until_the_shell_sweep() {
    let dir = std::env::temp_dir().join(unique("dim-host-job-pid"));
    std::fs::create_dir_all(&dir).unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let plugin = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(dir.clone()),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    platform
        .shell(ShellRequest {
            task_id: "pid-shell".into(),
            cwd: path_string(&dir),
            workspace: path_string(&dir),
            roots: vec![path_string(&dir)],
            grants: Vec::new(),
            output_dir: path_string(&dir),
            cols: 80,
            rows: 24,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
    let output_path = dir.join("job-1.log");
    platform
        .write(ShellWrite {
            task_id: "pid-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"sleep 30\n"),
            command: None,
            job: Some(ShellJobStart {
                task_id: "job-1".into(),
                end_marker: "__DIM_END_aaaabbbb_ccccdddd__".into(),
                output_path: output_path.to_string_lossy().into_owned(),
            }),
        })
        .await
        .unwrap();

    let started = std::time::Instant::now();
    let killed = platform
        .kill(TaskRequest {
            task_id: "job-1".into(),
        })
        .await;
    assert!(
        matches!(killed, Err(HostPlatformError::TaskRunning)),
        "{killed:?}"
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(1_800),
        "the stop must be bounded by the pid wait: {:?}",
        started.elapsed()
    );
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "job-1".into(),
                timeout_ms: Some(0),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Running, "{reply:?}");

    platform
        .kill(TaskRequest {
            task_id: "pid-shell".into(),
        })
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "job-1".into(),
                timeout_ms: Some(5_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Failed, "{reply:?}");
    assert!(
        matches!(
            reply.failure,
            Some(TaskFailure::ShellExited | TaskFailure::ShellReset)
        ),
        "{reply:?}"
    );
    platform
        .settle(TaskRequest {
            task_id: "pid-shell".into(),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_program_with_piped_stdin_answers_read() {
    let base = std::env::temp_dir().join(unique("dim-piped-stdin"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "piped".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/cat".into()),
                args: Vec::new(),
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Pipe,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform
        .write(ShellWrite {
            task_id: task_id.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(b"hi\n"),
            command: None,
            job: None,
        })
        .await
        .unwrap();
    let page = tokio::time::timeout(FIXTURE_BOUND, async {
        loop {
            let page = platform
                .output(OutputRequest {
                    task_id: task_id.clone(),
                    cursor: Some(0),
                    limit: Some(1_024),
                })
                .await
                .unwrap();
            if page.text.contains('\n') {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cat echoes a line while stdin is open");
    assert_eq!(page.text, "hi\n");
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn stderr_tail_keeps_the_task_output_to_stdout() {
    let base = std::env::temp_dir().join(unique("dim-stderr-tail"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "split".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf out; printf err >&2".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Exited);
    assert_eq!(reply.exit_code, Some(0));
    assert_eq!(reply.text.as_deref(), Some("out"));
    let tail = platform
        .stderr_tail(StderrTailRequest {
            task_id: task_id.clone(),
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(tail.data)
            .unwrap(),
        b"err"
    );
    assert!(!tail.truncated);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn closing_a_piped_stdin_ends_the_command() {
    let base = std::env::temp_dir().join(unique("dim-close-stdin"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "piped-close".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/cat".into()),
                args: Vec::new(),
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Pipe,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform
        .write(ShellWrite {
            task_id: task_id.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(b"hi\n"),
            command: None,
            job: None,
        })
        .await
        .unwrap();
    platform
        .close_stdin(TaskRequest {
            task_id: task_id.clone(),
        })
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Exited);
    assert_eq!(reply.exit_code, Some(0));
    assert!(
        reply
            .text
            .as_deref()
            .is_some_and(|text| text.contains("hi"))
    );
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn env_prefix_removal_drops_every_matching_name() {
    let base = std::env::temp_dir().join(unique("dim-env-prefix"));
    std::fs::create_dir_all(&base).unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.env = vec![
        ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
        ("GIT_DIR".into(), "/spoof".into()),
        ("GIT_WORK_TREE".into(), "/spoof".into()),
        ("KEEP_ME".into(), "1".into()),
    ];
    let platform = testing::platform_with(facts);
    let task_id = "env".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "env".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: vec!["GIT_".into()],
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let text = reply.text.as_deref().unwrap_or_default();
    assert!(text.contains("KEEP_ME=1"), "{text}");
    assert!(!text.contains("GIT_DIR"), "{text}");
    assert!(!text.contains("GIT_WORK_TREE"), "{text}");
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn confine_none_starts_without_the_sandbox() {
    let base = std::env::temp_dir().join(unique("dim-confine-none"));
    std::fs::create_dir_all(&base).unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    })
    .unwrap();
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
        sandbox: true,
        network: false,
        strict: false,
        env: Vec::new(),
    })));
    let platform = testing::platform_with(facts);
    let task_id = "unconfined".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf ran".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.text.as_deref(), Some("ran"));
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn an_escaped_descendant_holding_stderr_does_not_block_the_terminal() {
    let base = std::env::temp_dir().join(unique("dim-stderr-escaped"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "escaped".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "sleep 0.2 & printf out".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        platform.wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        ),
    )
    .await
    .expect("the stderr pump ends after the grace")
    .unwrap();
    assert_eq!(reply.status, WaitStatus::Exited);
    assert!(started.elapsed() < Duration::from_secs(2));
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn an_explicit_path_keeps_the_managed_runtime_fallback() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(unique("dim-path-fallback"));
    let shadow = base.join("shadow");
    let runtime = base.join("runtimes/fallback/bin");
    for (dir, tool, text) in [
        (&shadow, "fixturetool", "shadow"),
        (&shadow, "tool", "shadow-tool"),
        (&runtime, "fixturetool", "runtime"),
        (&runtime, "fallbackonly", "runtime-only"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(tool);
        std::fs::write(&path, format!("#!/bin/sh\necho {text}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let platform = toolchain_platform(
        &[("PATH", "/usr/bin:/bin")],
        vec![InstalledToolchain {
            bin: runtime.clone(),
            root: runtime.parent().unwrap().to_path_buf(),
        }],
    );
    let task_id = "fallback".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "command -v fixturetool; command -v fallbackonly".into(),
                ],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: [(
                    "PATH".to_owned(),
                    Some(shadow.to_string_lossy().into_owned()),
                )]
                .into(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let text = reply.text.as_deref().unwrap_or_default();
    assert!(
        text.contains(&shadow.join("fixturetool").to_string_lossy().into_owned()),
        "the explicit PATH wins: {text}"
    );
    assert!(
        text.contains(&runtime.join("fallbackonly").to_string_lossy().into_owned()),
        "the managed runtime remains a fallback: {text}"
    );
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

async fn read_pipe(platform: &HostPlatform, task_id: &str) -> Vec<u8> {
    let mut output = Vec::new();
    loop {
        let reply = platform
            .read_output(
                ReadOutputRequest {
                    task_id: task_id.to_owned(),
                    wait_ms: Some(1_000),
                    limit: Some(64 * 1024),
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        output.extend(
            base64::engine::general_purpose::STANDARD
                .decode(reply.data)
                .unwrap(),
        );
        if reply.eof {
            return output;
        }
    }
}

#[tokio::test]
async fn a_piped_stdout_keeps_reading_past_the_capture_budget() {
    let base = std::env::temp_dir().join(unique("dim-pipe-long"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "long-pipe".to_owned();
    let reply = platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "dd if=/dev/zero bs=1048576 count=65 2>/dev/null; printf END".into(),
                ],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert!(reply.output_path.is_none(), "a pipe has no capture path");
    let output = read_pipe(&platform, &task_id).await;
    assert_eq!(output.len(), 65 * 1024 * 1024 + 3);
    assert!(output.ends_with(b"END"));
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status, WaitStatus::Exited);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_piped_stdout_preserves_unicode_and_reports_eof() {
    let base = std::env::temp_dir().join(unique("dim-pipe-unicode"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "unicode".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf 'héllo 世界￺'".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let output = read_pipe(&platform, &task_id).await;
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "héllo 世界\u{fffa}",
        "every Unicode scalar crosses unchanged"
    );
    let empty = platform
        .read_output(
            ReadOutputRequest {
                task_id: task_id.clone(),
                wait_ms: Some(0),
                limit: Some(1024),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert!(empty.eof);
    assert!(empty.data.is_empty());
    platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_capture_and_a_pipe_reject_each_others_reads() {
    let base = std::env::temp_dir().join(unique("dim-pipe-mismatch"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let capture = "captured".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: capture.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf hi".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert!(matches!(
        platform
            .read_output(
                ReadOutputRequest {
                    task_id: capture.clone(),
                    wait_ms: Some(0),
                    limit: Some(8),
                },
                never_cancelled(),
            )
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    assert!(matches!(
        platform
            .stderr_tail(StderrTailRequest {
                task_id: capture.clone(),
                limit: None,
            })
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    platform
        .wait(
            WaitRequest {
                task_id: capture.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform
        .settle(TaskRequest { task_id: capture })
        .await
        .unwrap();

    let piped = "piped".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: piped.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf hi".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert!(matches!(
        platform
            .output(OutputRequest {
                task_id: piped.clone(),
                cursor: None,
                limit: None,
            })
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    assert!(matches!(
        platform
            .tail(TaskRequest {
                task_id: piped.clone(),
            })
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    assert!(matches!(
        platform
            .retain_output(TaskRequest {
                task_id: piped.clone(),
            })
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: piped.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert!(terminal.text.is_none(), "a pipe has no captured text");
    assert!(matches!(
        platform
            .output(OutputRequest {
                task_id: piped.clone(),
                cursor: None,
                limit: None,
            })
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    assert!(matches!(
        platform
            .tail(TaskRequest {
                task_id: piped.clone(),
            })
            .await,
        Err(HostPlatformError::OutputUnavailable(_))
    ));
    platform
        .settle(TaskRequest { task_id: piped })
        .await
        .unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_stderr_tail_is_bounded_and_reports_truncation() {
    let base = std::env::temp_dir().join(unique("dim-stderr-bounded"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "bounded".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "i=0; while [ $i -lt 5000 ]; do printf x >&2; i=$((i+1)); done; printf END >&2"
                        .into(),
                ],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let tail = platform
        .stderr_tail(StderrTailRequest {
            task_id: task_id.clone(),
            limit: Some(1024),
        })
        .await
        .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(tail.data)
        .unwrap();
    assert_eq!(bytes.len(), 1024);
    assert!(tail.truncated);
    assert!(bytes.ends_with(b"END"));
    let short = platform
        .stderr_tail(StderrTailRequest {
            task_id: task_id.clone(),
            limit: Some(16),
        })
        .await
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(short.data)
            .unwrap()
            .len(),
        16
    );
    assert!(short.truncated);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_bad_pipe_or_tail_shape_is_invalid() {
    let base = std::env::temp_dir().join(unique("dim-pipe-invalid"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    for stderr in [
        StderrSink::Tail { bytes: 0 },
        StderrSink::Tail {
            bytes: 2 * 1024 * 1024,
        },
    ] {
        let invalid = platform
            .spawn(
                SpawnRequest {
                    task_id: "bad-tail".into(),
                    command: String::new(),
                    program: Some("/bin/true".into()),
                    args: Vec::new(),
                    cwd: path_string(&base),
                    workspace: path_string(&base),
                    roots: Vec::new(),
                    grants: Vec::new(),
                    output_dir: path_string(&base),
                    timeout_ms: None,
                    confine: SpawnConfine::None,
                    stdin: SpawnStdin::Null,
                    stdout: StdoutSink::Capture,
                    stderr,
                    env: Default::default(),
                    remove_env_prefixes: Vec::new(),
                    temp_scope: None,
                },
                never_cancelled(),
            )
            .await;
        assert!(matches!(invalid, Err(HostPlatformError::Invalid(_))));
    }
    let piped = platform
        .spawn(
            SpawnRequest {
                task_id: "merge-pipe".into(),
                command: String::new(),
                program: Some("/bin/true".into()),
                args: Vec::new(),
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await;
    assert!(matches!(piped, Err(HostPlatformError::Invalid(_))));
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_ready_cancellation_starts_no_process() {
    let base = std::env::temp_dir().join(unique("dim-spawn-cancel"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let cancelled: dim_agent_capabilities::host::CancelledFn =
        std::sync::Arc::new(|| Box::pin(async { Ok(()) }));
    let task_id = "cancelled".to_owned();
    let result = platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf ran".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            cancelled,
        )
        .await;
    assert!(matches!(result, Err(HostPlatformError::Cancelled)));
    assert!(matches!(
        platform
            .wait(
                WaitRequest {
                    task_id,
                    timeout_ms: Some(0),
                },
                never_cancelled(),
            )
            .await,
        Err(HostPlatformError::TaskUnknown)
    ));
    assert!(!base.join("cancelled.log").exists());
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_slow_reader_frees_space_and_the_pipe_resumes() {
    let base = std::env::temp_dir().join(unique("dim-pipe-slow-release"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "slow-release".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "dd if=/dev/zero bs=1048576 count=2 2>/dev/null".into(),
                ],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let output = read_pipe(&platform, &task_id).await;
    assert_eq!(output.len(), 2 * 1024 * 1024);
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status, WaitStatus::Exited);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_slow_reader_after_exit_receives_every_byte() {
    let base = std::env::temp_dir().join(unique("dim-pipe-after-exit"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "after-exit".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "dd if=/dev/zero bs=1048576 count=2 2>/dev/null".into(),
                ],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let wait = platform.wait(
        WaitRequest {
            task_id: task_id.clone(),
            timeout_ms: None,
        },
        never_cancelled(),
    );
    tokio::pin!(wait);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut wait)
            .await
            .is_err(),
        "the terminal waits for the reader to drain the pipe"
    );
    let output = read_pipe(&platform, &task_id).await;
    assert_eq!(output.len(), 2 * 1024 * 1024);
    let reply = wait.await.unwrap();
    assert_eq!(reply.status, WaitStatus::Exited);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn an_explicit_cancel_ends_a_pipe_promptly() {
    let base = std::env::temp_dir().join(unique("dim-pipe-cancel"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "cancel".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "sleep 5".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform
        .kill(TaskRequest {
            task_id: task_id.clone(),
        })
        .await
        .unwrap();
    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        platform.wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        ),
    )
    .await
    .expect("an explicit cancel ends promptly")
    .unwrap();
    assert_eq!(reply.status, WaitStatus::Cancelled);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_removed_path_stays_absent() {
    let base = std::env::temp_dir().join(unique("dim-path-removed"));
    std::fs::create_dir_all(&base).unwrap();
    let runtime = base.join("runtimes/fallback/bin");
    std::fs::create_dir_all(&runtime).unwrap();
    let platform = toolchain_platform(
        &[("PATH", "/usr/bin:/bin")],
        vec![InstalledToolchain {
            bin: runtime.clone(),
            root: runtime.parent().unwrap().to_path_buf(),
        }],
    );
    for (task_id, env, prefixes) in [
        ("unset", [("PATH".to_owned(), None)].into(), Vec::new()),
        ("prefix", Default::default(), vec!["PATH".to_owned()]),
    ] {
        let task_id = task_id.to_owned();
        platform
            .spawn(
                SpawnRequest {
                    task_id: task_id.clone(),
                    command: String::new(),
                    program: Some("/bin/sh".into()),
                    args: vec!["-c".into(), "env".into()],
                    cwd: path_string(&base),
                    workspace: path_string(&base),
                    roots: Vec::new(),
                    grants: Vec::new(),
                    output_dir: path_string(&base),
                    timeout_ms: None,
                    confine: SpawnConfine::None,
                    stdin: SpawnStdin::Null,
                    stdout: StdoutSink::Capture,
                    stderr: StderrSink::Merge,
                    env,
                    remove_env_prefixes: prefixes,
                    temp_scope: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        let reply = platform
            .wait(
                WaitRequest {
                    task_id: task_id.clone(),
                    timeout_ms: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        let text = reply.text.as_deref().unwrap_or_default();
        assert!(
            !text.lines().any(|line| line.starts_with("PATH=")),
            "an explicit removal leaves PATH absent: {text}"
        );
        platform.settle(TaskRequest { task_id }).await.unwrap();
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_capture_reads_a_large_burst() {
    let base = std::env::temp_dir().join(unique("dim-capture-burst"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "burst".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "yes line | head -c 10000000".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.output_bytes, 10_000_000, "{reply:?}");
    let mut cursor = 0;
    let mut total = 0;
    loop {
        let page = platform
            .output(OutputRequest {
                task_id: task_id.clone(),
                cursor: Some(cursor),
                limit: Some(64 * 1024),
            })
            .await
            .unwrap();
        if page.bytes == 0 {
            break;
        }
        cursor += page.bytes;
        total += page.text.len();
    }
    assert_eq!(total, 10_000_000);
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_tail_with_a_piped_stdout_does_not_wait_for_a_descendant() {
    let base = std::env::temp_dir().join(unique("dim-pipe-tail-descendant"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "pipe-tail".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec!["-c".into(), "sleep 5 >/dev/null & printf out".into()],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Pipe,
                stderr: StderrSink::Tail { bytes: 1024 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let output = read_pipe(&platform, &task_id).await;
    assert_eq!(output, b"out");
    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        platform.wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        ),
    )
    .await
    .expect("the stderr tail keeps the exit grace")
    .unwrap();
    assert_eq!(reply.status, WaitStatus::Exited);
    assert!(reply.output_path.is_none());
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn an_exactly_full_first_tail_is_not_truncated() {
    let base = std::env::temp_dir().join(unique("dim-stderr-exact"));
    std::fs::create_dir_all(&base).unwrap();
    let platform = testing::current(ShellStatus::Unavailable {
        code: "test",
        reason: String::new(),
    });
    let task_id = "exact".to_owned();
    platform
        .spawn(
            SpawnRequest {
                task_id: task_id.clone(),
                command: String::new(),
                program: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "dd if=/dev/zero bs=8192 count=1 1>&2 2>/dev/null".into(),
                ],
                cwd: path_string(&base),
                workspace: path_string(&base),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&base),
                timeout_ms: None,
                confine: SpawnConfine::None,
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Tail { bytes: 8192 },
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let tail = platform
        .stderr_tail(StderrTailRequest {
            task_id: task_id.clone(),
            limit: Some(8192),
        })
        .await
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(tail.data)
            .unwrap()
            .len(),
        8192
    );
    assert!(!tail.truncated, "nothing was dropped");
    platform.settle(TaskRequest { task_id }).await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_removed_path_skips_the_shell_prelude() {
    let base = std::env::temp_dir().join(unique("dim-path-shell-removed"));
    std::fs::create_dir_all(&base).unwrap();
    let runtime = base.join("runtimes/removed/bin");
    std::fs::create_dir_all(&runtime).unwrap();
    let platform = toolchain_platform(
        &[("PATH", "/dim-test-host-path")],
        vec![InstalledToolchain {
            bin: runtime.clone(),
            root: runtime.parent().unwrap().to_path_buf(),
        }],
    );
    for (task_id, env, prefixes) in [
        (
            "shell-unset",
            [("PATH".to_owned(), None)].into(),
            Vec::new(),
        ),
        ("shell-prefix", Default::default(), vec!["PATH".to_owned()]),
    ] {
        let task_id = task_id.to_owned();
        platform
            .spawn(
                SpawnRequest {
                    task_id: task_id.clone(),
                    command: "printf '%s' \"$PATH\"".into(),
                    program: None,
                    args: Vec::new(),
                    cwd: path_string(&base),
                    workspace: path_string(&base),
                    roots: Vec::new(),
                    grants: Vec::new(),
                    output_dir: path_string(&base),
                    timeout_ms: None,
                    confine: SpawnConfine::None,
                    stdin: SpawnStdin::Null,
                    stdout: StdoutSink::Capture,
                    stderr: StderrSink::Merge,
                    env,
                    remove_env_prefixes: prefixes,
                    temp_scope: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        let reply = platform
            .wait(
                WaitRequest {
                    task_id: task_id.clone(),
                    timeout_ms: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        let text = reply.text.as_deref().unwrap_or_default();
        assert!(
            !text.contains(runtime.to_string_lossy().as_ref()),
            "the shell prelude must not add the managed runtime after removal: {text}"
        );
        assert!(
            !text.contains("/dim-test-host-path"),
            "the captured PATH and its shell prelude must be gone: {text}"
        );
        platform.settle(TaskRequest { task_id }).await.unwrap();
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn a_started_process_reads_the_product_home_as_dimcode_home() {
    let base = std::env::temp_dir().join(unique("dim-product-home"));
    let home = base.join("home");
    let work = base.join("work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let home = home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let storage = root
        .plugin(dim_agent_capabilities::file_storage::FileStoragePlugin::new(vec![home.clone()]));
    (&storage).await.unwrap();
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Default::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let platform = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: Some((0, "exec-shell.json".into())),
                home: None,
            },
        )
        .unwrap()
        .with_product_home(Some(home.clone())),
    );
    (&platform).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    platform
        .spawn(
            SpawnRequest {
                task_id: "product-home".into(),
                command: "printf '%s' \"$DIMCODE_HOME\"".into(),
                cwd: path_string(&work),
                workspace: path_string(&work),
                roots: vec![path_string(&work)],
                grants: Vec::new(),
                output_dir: path_string(&work),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "product-home".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(
        reply.text.as_deref().unwrap_or_default(),
        home.to_string_lossy(),
        "the child reads the product home"
    );
    platform
        .settle(TaskRequest {
            task_id: "product-home".into(),
        })
        .await
        .unwrap();
    root.shutdown().await.unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn health_channel_reads_pid_and_fifo_eof_above_fd_setsize() {
    use std::io::Write;

    struct RemoveDir(PathBuf);
    impl Drop for RemoveDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid mutable `rlimit` struct for `getrlimit`.
    assert_eq!(
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
        0
    );
    let needed = (libc::FD_SETSIZE as libc::rlim_t) + 64;
    if limit.rlim_cur < needed {
        limit.rlim_cur = limit.rlim_max.min(needed);
        // SAFETY: `limit` carries valid soft/hard bounds returned by `getrlimit`.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
    }

    let dir = RemoveDir(std::env::temp_dir().join(unique("dim-health-high-fd")));
    std::fs::create_dir_all(&dir.0).unwrap();
    let fifo = dir.0.join("alive.fifo");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a valid NUL-terminated path for `mkfifo`.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

    let (reader, keep) = open_channel(&fifo).unwrap();
    let min_fd = libc::FD_SETSIZE as libc::c_int;
    // SAFETY: `reader` is an open descriptor; `F_DUPFD_CLOEXEC` returns a fresh descriptor.
    let high_fd = unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_DUPFD_CLOEXEC, min_fd) };
    assert!(
        high_fd >= min_fd,
        "expected descriptor >= {min_fd}, got {high_fd}: {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: `high_fd` is a newly duplicated open descriptor owned by this file.
    let mut high_reader = unsafe { std::fs::File::from_raw_fd(high_fd) };
    drop(reader);

    let (wrote_pid, allow_close) = std::sync::mpsc::channel();
    let writer_path = fifo.clone();
    let writer = std::thread::spawn(move || {
        let mut pipe = open_fifo(&writer_path, libc::O_WRONLY | libc::O_NONBLOCK).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        pipe.write_all(b"4242\n").unwrap();
        allow_close.recv().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        drop(pipe);
    });

    assert_eq!(read_pid(&mut high_reader, &fifo).unwrap(), 4242);
    drop(keep);
    wrote_pid.send(()).unwrap();
    read_eof(&mut high_reader, &fifo).unwrap();
    writer.join().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn agent_exec_filters_host_environment_unless_opted_in_with_sandbox_off() {
    let dir = std::env::temp_dir().join(unique("dim-agent-env-exec"));
    let cli_bin = dir.join("cli-bin");
    let plugin_bin = dir.join("plugin-bin");
    let toolchain_root = dir.join("toolchain");
    let toolchain_bin = toolchain_root.join("bin");
    std::fs::create_dir_all(&cli_bin).unwrap();
    std::fs::create_dir_all(&plugin_bin).unwrap();
    std::fs::create_dir_all(&toolchain_bin).unwrap();
    let dir = dir.canonicalize().unwrap();
    let cli_bin = dir.join("cli-bin");
    let plugin_bin = dir.join("plugin-bin");
    let toolchain_root = dir.join("toolchain");
    let toolchain_bin = toolchain_root.join("bin");

    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = dir.clone();
    facts.env = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), dir.as_os_str().to_os_string()),
        ("LANG".into(), "C.UTF-8".into()),
        ("VIRTUAL_ENV".into(), "/tmp/synthetic-venv".into()),
        ("HTTP_PROXY".into(), "http://127.0.0.1:7890".into()),
        (
            "HTTPS_PROXY".into(),
            "http://synthetic-user:synthetic-pass@127.0.0.1:7890".into(),
        ),
        ("DIM_SENTINEL_TOKEN".into(), "synthetic-value-1".into()),
        ("AWS_SECRET_ACCESS_KEY".into(), "synthetic-aws".into()),
        ("DIM_OPTIN_VAR".into(), "synthetic-optin-1".into()),
        ("FORCE_COLOR".into(), "1".into()),
        ("TERM".into(), "xterm-256color".into()),
        (
            "DIMCODE_CLI_BIN".into(),
            cli_bin.join("dim").into_os_string(),
        ),
        (
            "DIMCODE_PLUGIN_BIN_DIRS".into(),
            plugin_bin.clone().into_os_string(),
        ),
    ];
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
        sandbox: false,
        network: false,
        strict: false,
        env: vec!["DIM_OPTIN_VAR".into()],
    })));
    facts.toolchain = Some(Toolchains::fixed(vec![InstalledToolchain {
        bin: toolchain_bin.clone(),
        root: toolchain_root.clone(),
    }]));
    let platform = testing::platform_with(facts);

    platform
        .spawn(
            SpawnRequest {
                task_id: "agent-env-exec".into(),
                command: "env".into(),
                cwd: path_string(&dir),
                workspace: path_string(&dir),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&dir),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "agent-env-exec".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let output = reply.text.unwrap_or_default();
    assert!(!output.contains("DIM_SENTINEL_TOKEN"), "{output}");
    assert!(!output.contains("synthetic-value-1"), "{output}");
    assert!(!output.contains("AWS_SECRET_ACCESS_KEY"), "{output}");
    assert!(!output.contains("synthetic-aws"), "{output}");
    assert!(!output.contains("HTTPS_PROXY="), "{output}");
    assert!(!output.contains("synthetic-pass"), "{output}");
    assert!(!output.contains("DIMCODE_CLI_BIN="), "{output}");
    assert!(!output.contains("DIMCODE_PLUGIN_BIN_DIRS="), "{output}");
    assert!(!output.contains("FORCE_COLOR="), "{output}");
    assert!(
        output.contains("HTTP_PROXY=http://127.0.0.1:7890"),
        "{output}"
    );
    assert!(
        output.contains("VIRTUAL_ENV=/tmp/synthetic-venv"),
        "{output}"
    );
    assert!(
        output.contains("DIM_OPTIN_VAR=synthetic-optin-1"),
        "{output}"
    );
    assert!(output.contains("TERM=dumb"), "{output}");
    assert!(output.contains("NO_COLOR=1"), "{output}");
    assert!(output.contains("PAGER=cat"), "{output}");
    assert!(output.contains("GIT_PAGER=cat"), "{output}");
    assert!(output.contains("GH_PAGER=cat"), "{output}");
    let path_line = output
        .lines()
        .find(|line| line.starts_with("PATH="))
        .unwrap_or_default();
    assert!(
        path_line.contains(&cli_bin.to_string_lossy().into_owned()),
        "{path_line}"
    );
    assert!(
        path_line.contains(&plugin_bin.to_string_lossy().into_owned()),
        "{path_line}"
    );
    assert!(
        path_line.contains(&toolchain_bin.to_string_lossy().into_owned()),
        "{path_line}"
    );
    platform
        .settle(TaskRequest {
            task_id: "agent-env-exec".into(),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn agent_persistent_shell_filters_host_environment_with_sandbox_off() {
    let dir = std::env::temp_dir().join(unique("dim-agent-env-shell"));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = dir.clone();
    facts.env = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), dir.as_os_str().to_os_string()),
        ("DIM_SENTINEL_TOKEN".into(), "synthetic-shell-1".into()),
        (
            "HTTPS_PROXY".into(),
            "http://synthetic-user:synthetic-pass@127.0.0.1:7890".into(),
        ),
        ("DIM_OPTIN_VAR".into(), "synthetic-optin-shell".into()),
        ("FORCE_COLOR".into(), "1".into()),
        ("TERM".into(), "xterm-256color".into()),
    ];
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
        sandbox: false,
        network: false,
        strict: false,
        env: vec!["DIM_OPTIN_VAR".into()],
    })));
    let platform = testing::platform_with(facts);

    platform
        .shell(ShellRequest {
            task_id: "agent-env-shell".into(),
            cwd: path_string(&dir),
            workspace: path_string(&dir),
            roots: Vec::new(),
            grants: Vec::new(),
            output_dir: path_string(&dir),
            cols: 80,
            rows: 24,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
    let command = "printf '%s%s\\n' '__DIM_START_11112222_' '33334444__'; env; printf '%s%s%d\\n' '__DIM_END_55556666_' '77778888__' 0\n";
    platform
        .write(ShellWrite {
            task_id: "agent-env-shell".into(),
            data: base64::engine::general_purpose::STANDARD.encode(command.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: "agent-env-shell-cmd".into(),
                start_marker: "__DIM_START_11112222_33334444__".into(),
                end_marker: "__DIM_END_55556666_77778888__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: "agent-env-shell-cmd".into(),
                timeout_ms: Some(15_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status, WaitStatus::Exited);
    let page = platform
        .output(OutputRequest {
            task_id: "agent-env-shell-cmd".into(),
            cursor: None,
            limit: Some(64 * 1024),
        })
        .await
        .unwrap();
    let output = page.text;
    assert!(!output.contains("DIM_SENTINEL_TOKEN"), "{output}");
    assert!(!output.contains("synthetic-shell-1"), "{output}");
    assert!(!output.contains("HTTPS_PROXY="), "{output}");
    assert!(!output.contains("FORCE_COLOR="), "{output}");
    assert!(
        output.contains("DIM_OPTIN_VAR=synthetic-optin-shell"),
        "{output}"
    );
    assert!(output.contains("TERM=dumb"), "{output}");
    assert!(output.contains("NO_COLOR=1"), "{output}");
    assert!(output.contains("PAGER=cat"), "{output}");
    assert!(output.contains("GIT_PAGER=cat"), "{output}");
    assert!(output.contains("GH_PAGER=cat"), "{output}");

    platform
        .kill(TaskRequest {
            task_id: "agent-env-shell".into(),
        })
        .await
        .unwrap();
    platform
        .settle(TaskRequest {
            task_id: "agent-env-shell".into(),
        })
        .await
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn non_agent_spawn_confine_none_and_spawn_with_stdin_preserve_host_environment() {
    let dir = std::env::temp_dir().join(unique("dim-non-agent-env"));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = dir.clone();
    facts.env = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), dir.as_os_str().to_os_string()),
        ("DIM_SENTINEL_TOKEN".into(), "synthetic-non-agent".into()),
    ];
    facts.execution = None;
    let platform = testing::platform_with(facts);

    platform
        .spawn(
            SpawnRequest {
                task_id: "user-bang-cmd".into(),
                command: "printf '%s' \"$DIM_SENTINEL_TOKEN\"".into(),
                cwd: path_string(&dir),
                workspace: path_string(&dir),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&dir),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::None,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: "user-bang-cmd".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.text.as_deref(), Some("synthetic-non-agent"));
    platform
        .settle(TaskRequest {
            task_id: "user-bang-cmd".into(),
        })
        .await
        .unwrap();

    let stdin_reply = platform
        .spawn_with_stdin(
            SpawnWithStdinRequest {
                command: "printf '%s' \"$DIM_SENTINEL_TOKEN\"".into(),
                program: None,
                args: Vec::new(),
                cwd: path_string(&dir),
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                stdin: None,
                timeout_ms: 10_000,
                limits: OutputLimits {
                    stdout: 4096,
                    stderr: 4096,
                },
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let stdout = base64::engine::general_purpose::STANDARD
        .decode(&stdin_reply.stdout)
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&stdout), "synthetic-non-agent");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
fn proxy_platform(
    dir: &std::path::Path,
    extra_env: &[(&str, &str)],
    settings: Switches,
) -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = dir.to_path_buf();
    facts.env = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), dir.as_os_str().to_os_string()),
    ];
    facts.env.extend(
        extra_env
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v))),
    );
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(settings)));
    testing::platform_with(facts)
}

#[cfg(unix)]
fn agent_command(dir: &std::path::Path, task_id: &str, command: &str) -> SpawnRequest {
    SpawnRequest {
        task_id: task_id.into(),
        command: command.into(),
        cwd: path_string(dir),
        workspace: path_string(dir),
        roots: vec![path_string(dir)],
        grants: Vec::new(),
        output_dir: path_string(dir),
        timeout_ms: Some(10_000),
        confine: SpawnConfine::Settings,
        program: None,
        args: Vec::new(),
        stdin: SpawnStdin::Null,
        stdout: StdoutSink::Capture,
        stderr: StderrSink::Merge,
        env: Default::default(),
        remove_env_prefixes: Vec::new(),
        temp_scope: None,
    }
}

#[tokio::test]
async fn sandbox_temporary_storage_follows_the_tree_and_fails_closed() {
    const CHILD: &str = "DIM_TEST_SANDBOX_TEMP_WORKSPACE";
    let Some(workspace) = std::env::var_os(CHILD) else {
        let name = unique("dim-temp-probe");
        let workspace = PathBuf::from("/var/tmp").join(&name);
        let temporary = std::env::temp_dir().join(format!("{name}-host"));
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&temporary).unwrap();
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host_platform_flow::sandbox_temporary_storage_follows_the_tree_and_fails_closed",
                "--nocapture",
            ])
            .env(CHILD, workspace.canonicalize().unwrap())
            .env("TMPDIR", temporary.canonicalize().unwrap())
            .output()
            .await
            .unwrap();
        std::fs::remove_dir_all(workspace).unwrap();
        if temporary.exists() {
            std::fs::remove_dir_all(temporary).unwrap();
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let dir = PathBuf::from(workspace);
    let parent = std::env::temp_dir();
    let host = proxy_platform(
        &dir,
        &[("TMPDIR", parent.to_str().unwrap())],
        Switches {
            sandbox: true,
            ..switch_off()
        },
    );
    let empty = || async {
        tokio::time::timeout(FIXTURE_BOUND, async {
            while parent.read_dir().unwrap().next().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("tree cleanup left temporary files");
    };
    if matches!(host.sandbox_backend(), SandboxBackend::Available) {
        let error = host
            .spawn(agent_command(&dir, "failed", "echo \0"), never_cancelled())
            .await
            .err()
            .expect("invalid argument must prevent spawn");
        assert!(
            matches!(error, HostPlatformError::Invalid(ref message) if message.contains("Failed to spawn")),
            "{error:?}"
        );
        empty().await;

        let task_id = String::from("cancel");
        let command = || agent_command(&dir, &task_id, "sleep 30");
        host.spawn(command(), never_cancelled()).await.unwrap();
        assert!(matches!(
            host.spawn(command(), never_cancelled()).await,
            Err(HostPlatformError::TaskExists)
        ));
        host.kill(TaskRequest {
            task_id: task_id.clone(),
        })
        .await
        .unwrap();
        empty().await;
        host.settle(TaskRequest { task_id }).await.unwrap();

        let mut previous = None;
        for task_id in ["first", "second"].map(String::from) {
            host.shell(ShellRequest {
                task_id: task_id.clone(),
                cwd: path_string(&dir),
                workspace: path_string(&dir),
                roots: Vec::new(),
                grants: Vec::new(),
                output_dir: path_string(&dir),
                cols: 120,
                rows: 40,
                confine: SpawnConfine::Settings,
                temp_scope: None,
            })
            .await
            .unwrap();
            let write = async |command: &str| {
                host.write(ShellWrite {
                    task_id: task_id.clone(),
                    data: base64::engine::general_purpose::STANDARD.encode(command),
                    command: None,
                    job: None,
                })
                .await
                .unwrap();
            };
            write(&format!("test ! -w {0} || exit 1\n", quote(&parent))).await;
            write("echo retained > \"$TMPDIR/marker\"\n").await;
            write("test \"$(cat \"$TMPDIR/marker\")\" = retained && touch ready\n").await;
            tokio::time::timeout(FIXTURE_BOUND, async {
                while !dir.join("ready").exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            std::fs::remove_file(dir.join("ready")).unwrap();
            let temporary = parent
                .read_dir()
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("dim-isolated-"))
                })
                .expect("private temporary directory exists");
            assert!(temporary.join("marker").is_file());
            assert_ne!(previous.as_ref(), Some(&temporary));
            previous = Some(temporary);
            host.kill(TaskRequest {
                task_id: task_id.clone(),
            })
            .await
            .unwrap();
            empty().await;
            host.settle(TaskRequest { task_id }).await.unwrap();
        }
    }
    std::fs::remove_dir(&parent).unwrap();
    let error = host
        .spawn(
            agent_command(&dir, "unavailable", "touch ran"),
            never_cancelled(),
        )
        .await
        .err()
        .expect("missing host temp directory must prevent launch");
    assert!(
        matches!(error, HostPlatformError::IsolationUnavailable(ref message) if message.contains("temporary directory")),
        "{error:?}"
    );
    assert!(!dir.join("ran").exists());
}

#[cfg(unix)]
async fn collect_agent_exec_env(platform: &HostPlatform, dir: &std::path::Path) -> String {
    collect_agent_exec(platform, dir, "env").await
}

#[cfg(unix)]
async fn collect_agent_exec(
    platform: &HostPlatform,
    dir: &std::path::Path,
    command: &str,
) -> String {
    let task_id = unique("agent-proxy-exec");
    platform
        .spawn(agent_command(dir, &task_id, command), never_cancelled())
        .await
        .unwrap();
    let reply = platform
        .wait(
            WaitRequest {
                task_id: task_id.clone(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, WaitStatus::Exited, "{reply:?}");
    platform.settle(TaskRequest { task_id }).await.unwrap();
    reply.text.unwrap_or_default()
}

#[cfg(unix)]
async fn collect_agent_shell_env(platform: &HostPlatform, dir: &std::path::Path) -> String {
    let task_id = unique("agent-proxy-shell");
    let cmd_id = unique("agent-proxy-shell-cmd");
    platform
        .shell(ShellRequest {
            task_id: task_id.clone(),
            cwd: path_string(dir),
            workspace: path_string(dir),
            roots: Vec::new(),
            grants: Vec::new(),
            output_dir: path_string(dir),
            cols: 500,
            rows: 50,
            confine: SpawnConfine::Settings,
            temp_scope: None,
        })
        .await
        .unwrap();
    let command = "printf '%s%s\\n' '__DIM_START_11112222_' '33334444__'; env; printf '%s%s%d\\n' '__DIM_END_55556666_' '77778888__' 0\n";
    platform
        .write(ShellWrite {
            task_id: task_id.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(command.as_bytes()),
            command: Some(ShellCommandStart {
                task_id: cmd_id.clone(),
                start_marker: "__DIM_START_11112222_33334444__".into(),
                end_marker: "__DIM_END_55556666_77778888__".into(),
            }),
            job: None,
        })
        .await
        .unwrap();
    let terminal = platform
        .wait(
            WaitRequest {
                task_id: cmd_id.clone(),
                timeout_ms: Some(15_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status, WaitStatus::Exited, "{terminal:?}");
    let page = platform
        .output(OutputRequest {
            task_id: cmd_id.clone(),
            cursor: None,
            limit: Some(64 * 1024),
        })
        .await
        .unwrap();
    platform
        .kill(TaskRequest {
            task_id: task_id.clone(),
        })
        .await
        .unwrap();
    platform.settle(TaskRequest { task_id }).await.unwrap();
    platform
        .settle(TaskRequest { task_id: cmd_id })
        .await
        .unwrap();
    page.text
}

#[cfg(unix)]
fn assert_env_has_line(output: &str, key: &str, value: &str) {
    let expected = format!("{key}={value}");
    assert!(
        output.lines().any(|line| line == expected),
        "expected `{expected}` in:\n{output}"
    );
}

#[cfg(unix)]
fn assert_env_omits_key(output: &str, key: &str, secret_fragment: &str) {
    let prefix = format!("{key}=");
    assert!(
        !output.lines().any(|line| line.starts_with(&prefix)),
        "expected `{key}` to be filtered in:\n{output}"
    );
    assert!(
        !output.contains(secret_fragment),
        "expected secret `{secret_fragment}` to be absent in:\n{output}"
    );
}

#[cfg(unix)]
const PROXY_SLASH_AND_PATH_CASES: [(&str, &str); 6] = [
    ("HTTP_PROXY", "http://127.0.0.1:7890/path/@synthetic-user"),
    (
        "HTTPS_PROXY",
        "http://synthetic-std:synthetic-pass-std@127.0.0.1:7890",
    ),
    (
        "ALL_PROXY",
        "http:///synthetic-triple:synthetic-pass-triple@127.0.0.1:7891",
    ),
    (
        "http_proxy",
        "http:/synthetic-single:synthetic-pass-single@127.0.0.1:7892",
    ),
    (
        "https_proxy",
        "//synthetic-rel:synthetic-pass-rel@127.0.0.1:7893",
    ),
    ("all_proxy", "http://127.0.0.1:7894/dir/@other?q=@x#@y"),
];

#[cfg(unix)]
const PROXY_VARIANT_AND_OPTIN_CASES: [(&str, &str); 6] = [
    ("HTTP_PROXY", "http:/127.0.0.1:7895/path/@synthetic-one"),
    (
        "https_proxy",
        "http:///127.0.0.1:7896/path/@synthetic-three",
    ),
    ("all_proxy", "//127.0.0.1:7897/path/@synthetic-rel-clean"),
    (
        "ALL_PROXY",
        "http:synthetic-noslash:synthetic-pass-noslash@127.0.0.1:7898",
    ),
    (
        "http_proxy",
        "http:\\\\synthetic-bs:synthetic-pass-bs@127.0.0.1:7899",
    ),
    (
        "HTTPS_PROXY",
        "http://synthetic-optin:synthetic-optin-pass@127.0.0.1:7900",
    ),
];

#[cfg(unix)]
const PROXY_EXTRA_OBFUSCATION_CASES: [(&str, &str); 3] = [
    (
        "HTTP_PROXY",
        "http:/\t/synthetic-tab:synthetic-pass-tab@127.0.0.1:7901",
    ),
    ("HTTPS_PROXY", "//synthetic-user-only@127.0.0.1:7902"),
    ("ALL_PROXY", "http://127.0.0.1:7903?user=@synthetic-query"),
];

#[cfg(unix)]
fn assert_slash_and_path_cases(output: &str) {
    assert_env_has_line(
        output,
        "HTTP_PROXY",
        "http://127.0.0.1:7890/path/@synthetic-user",
    );
    assert_env_has_line(
        output,
        "all_proxy",
        "http://127.0.0.1:7894/dir/@other?q=@x#@y",
    );
    assert_env_omits_key(output, "HTTPS_PROXY", "synthetic-pass-std");
    assert_env_omits_key(output, "ALL_PROXY", "synthetic-pass-triple");
    assert_env_omits_key(output, "http_proxy", "synthetic-pass-single");
    assert_env_omits_key(output, "https_proxy", "synthetic-pass-rel");
}

#[cfg(unix)]
fn assert_variant_and_optin_cases(output: &str, opted_in_https: bool) {
    assert_env_has_line(
        output,
        "HTTP_PROXY",
        "http:/127.0.0.1:7895/path/@synthetic-one",
    );
    assert_env_has_line(
        output,
        "https_proxy",
        "http:///127.0.0.1:7896/path/@synthetic-three",
    );
    assert_env_has_line(
        output,
        "all_proxy",
        "//127.0.0.1:7897/path/@synthetic-rel-clean",
    );
    assert_env_omits_key(output, "ALL_PROXY", "synthetic-pass-noslash");
    assert_env_omits_key(output, "http_proxy", "synthetic-pass-bs");
    if opted_in_https {
        assert_env_has_line(
            output,
            "HTTPS_PROXY",
            "http://synthetic-optin:synthetic-optin-pass@127.0.0.1:7900",
        );
    } else {
        assert_env_omits_key(output, "HTTPS_PROXY", "synthetic-optin-pass");
    }
}

#[cfg(unix)]
fn assert_extra_obfuscation_cases(output: &str) {
    assert_env_omits_key(output, "HTTP_PROXY", "synthetic-pass-tab");
    assert_env_omits_key(output, "HTTPS_PROXY", "synthetic-user-only");
    assert_env_has_line(
        output,
        "ALL_PROXY",
        "http://127.0.0.1:7903?user=@synthetic-query",
    );
}

#[cfg(unix)]
#[tokio::test]
async fn agent_exec_filters_proxy_userinfo_variants_and_honors_explicit_optin() {
    let dir = std::env::temp_dir().join(unique("dim-agent-proxy-exec"));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();

    let default_platform = proxy_platform(&dir, &PROXY_SLASH_AND_PATH_CASES, switch_off());
    assert_slash_and_path_cases(&collect_agent_exec_env(&default_platform, &dir).await);

    let variants_default = proxy_platform(&dir, &PROXY_VARIANT_AND_OPTIN_CASES, switch_off());
    assert_variant_and_optin_cases(
        &collect_agent_exec_env(&variants_default, &dir).await,
        false,
    );

    let variants_optin = proxy_platform(
        &dir,
        &PROXY_VARIANT_AND_OPTIN_CASES,
        Switches {
            sandbox: false,
            network: false,
            strict: false,
            env: vec!["HTTPS_PROXY".into()],
        },
    );
    assert_variant_and_optin_cases(&collect_agent_exec_env(&variants_optin, &dir).await, true);

    let obfuscated = proxy_platform(&dir, &PROXY_EXTRA_OBFUSCATION_CASES, switch_off());
    assert_extra_obfuscation_cases(&collect_agent_exec_env(&obfuscated, &dir).await);

    let sandboxed = proxy_platform(
        &dir,
        &PROXY_SLASH_AND_PATH_CASES,
        Switches {
            sandbox: true,
            network: false,
            strict: false,
            env: Vec::new(),
        },
    );
    if matches!(sandboxed.sandbox_backend(), SandboxBackend::Available) {
        assert_slash_and_path_cases(&collect_agent_exec_env(&sandboxed, &dir).await);
        let sandboxed_optin = proxy_platform(
            &dir,
            &PROXY_VARIANT_AND_OPTIN_CASES,
            Switches {
                sandbox: true,
                network: false,
                strict: false,
                env: vec!["HTTPS_PROXY".into()],
            },
        );
        assert_variant_and_optin_cases(&collect_agent_exec_env(&sandboxed_optin, &dir).await, true);
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn agent_persistent_shell_filters_proxy_userinfo_variants_and_honors_explicit_optin() {
    let dir = std::env::temp_dir().join(unique("dim-agent-proxy-shell"));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();

    let default_platform = proxy_platform(&dir, &PROXY_SLASH_AND_PATH_CASES, switch_off());
    assert_slash_and_path_cases(&collect_agent_shell_env(&default_platform, &dir).await);

    let variants_default = proxy_platform(&dir, &PROXY_VARIANT_AND_OPTIN_CASES, switch_off());
    assert_variant_and_optin_cases(
        &collect_agent_shell_env(&variants_default, &dir).await,
        false,
    );

    let variants_optin = proxy_platform(
        &dir,
        &PROXY_VARIANT_AND_OPTIN_CASES,
        Switches {
            sandbox: false,
            network: false,
            strict: false,
            env: vec!["HTTPS_PROXY".into()],
        },
    );
    assert_variant_and_optin_cases(&collect_agent_shell_env(&variants_optin, &dir).await, true);

    let obfuscated = proxy_platform(&dir, &PROXY_EXTRA_OBFUSCATION_CASES, switch_off());
    assert_extra_obfuscation_cases(&collect_agent_shell_env(&obfuscated, &dir).await);

    let sandboxed = proxy_platform(
        &dir,
        &PROXY_SLASH_AND_PATH_CASES,
        Switches {
            sandbox: true,
            network: false,
            strict: false,
            env: Vec::new(),
        },
    );
    if matches!(sandboxed.sandbox_backend(), SandboxBackend::Available) {
        assert_slash_and_path_cases(&collect_agent_shell_env(&sandboxed, &dir).await);
        let sandboxed_optin = proxy_platform(
            &dir,
            &PROXY_VARIANT_AND_OPTIN_CASES,
            Switches {
                sandbox: true,
                network: false,
                strict: false,
                env: vec!["HTTPS_PROXY".into()],
            },
        );
        assert_variant_and_optin_cases(
            &collect_agent_shell_env(&sandboxed_optin, &dir).await,
            true,
        );
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn networked_macos_sandbox_reaches_system_services_except_sensitive_ones() {
    let dir = std::env::temp_dir().join(unique("dim-agent-system-services"));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let bundle = std::fs::read_to_string("/etc/ssl/cert.pem").unwrap();
    let end = "-----END CERTIFICATE-----";
    let start = bundle.find("-----BEGIN CERTIFICATE-----").unwrap();
    let length = bundle[start..].find(end).unwrap() + end.len();
    std::fs::write(dir.join("root.pem"), &bundle[start..start + length]).unwrap();
    let probe = "id -un; \
         security verify-cert -c root.pem -l -L 2>&1; \
         security list-keychains >/dev/null 2>&1 && echo keychain-open || echo keychain-denied; \
         shortcuts list >/dev/null 2>&1 && echo shortcuts-open || echo shortcuts-denied";
    let run = |network| {
        let platform = proxy_platform(
            &dir,
            &[],
            Switches {
                sandbox: true,
                network,
                strict: false,
                env: Vec::new(),
            },
        );
        let dir = dir.clone();
        async move { collect_agent_exec(&platform, &dir, probe).await }
    };
    let (networked, offline) = tokio::join!(run(true), run(false));
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() }.to_string();
    let resolved_user = |output: &str| output.lines().next().unwrap() != uid;
    let verified = "certificate verification successful";

    assert!(resolved_user(&networked), "{networked}");
    assert!(networked.contains(verified), "{networked}");
    assert!(resolved_user(&offline), "{offline}");
    assert!(!offline.contains(verified), "{offline}");
    for output in [&networked, &offline] {
        assert!(output.contains("keychain-denied"), "{output}");
        assert!(output.contains("shortcuts-denied"), "{output}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn model_a_sandbox_blocks_sensitive_reads_allows_grants_and_worktrees_inside_product_home() {
    use dim_agent_capabilities::host_platform::{
        ExecShellRuntime, HostFacts, OutputEncoding, SandboxBackend, ShellEdition, ShellSource,
        ShellStatus, SpawnConfine, SpawnRequest, SpawnStdin, StderrSink, StdoutSink, WaitRequest,
    };

    assert_eq!(
        Switches::default(),
        Switches {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        }
    );

    let visible_temp = {
        #[cfg(target_os = "linux")]
        {
            let var_tmp = std::path::Path::new("/var/tmp");
            let sys_tmp = std::env::temp_dir();
            if var_tmp.is_dir()
                && std::fs::canonicalize(var_tmp).ok() != std::fs::canonicalize(&sys_tmp).ok()
            {
                var_tmp.to_path_buf()
            } else {
                sys_tmp
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            std::env::temp_dir()
        }
    };
    let root = visible_temp.join(unique("dim-model-a"));
    let fake_home = root.join("home");
    let dimcode_home = fake_home.join(".dimcode");
    let work = root.join("work");
    let worktree = dimcode_home.join("worktrees/t1/repo");
    let outside = root.join("outside");
    let ssh_dir = fake_home.join(".ssh");
    let aws_dir = fake_home.join(".aws");
    let docker_dir = fake_home.join(".docker");
    let gcloud_dir = fake_home.join(".config/gcloud");
    let azure_dir = fake_home.join(".azure");
    let terraform_dir = fake_home.join(".terraform.d");
    for dir in [
        &dimcode_home,
        &work,
        &worktree,
        &outside,
        &ssh_dir,
        &aws_dir,
        &docker_dir,
        &gcloud_dir,
        &azure_dir,
        &terraform_dir,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let root = root.canonicalize().unwrap();
    let fake_home = fake_home.canonicalize().unwrap();
    let dimcode_home = dimcode_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let worktree = worktree.canonicalize().unwrap();
    let outside = outside.canonicalize().unwrap();
    let ssh_key = fake_home.join(".ssh/id_rsa");
    let ssh_config = fake_home.join(".ssh/config");
    let aws_creds = fake_home.join(".aws/credentials");
    let docker_config = fake_home.join(".docker/config.json");
    let gcloud_creds = fake_home.join(".config/gcloud/application_default_credentials.json");
    let azure_tokens = fake_home.join(".azure/msal_token_cache.json");
    let terraform_creds = fake_home.join(".terraform.d/credentials.tfrc.json");
    let dim_db = dimcode_home.join("session.db");
    let outside_read = outside.join("readable.txt");
    std::fs::write(&ssh_key, "ssh-secret-sentinel").unwrap();
    std::fs::write(&ssh_config, "Host example-fixture\n").unwrap();
    std::fs::write(&aws_creds, "aws-secret-sentinel").unwrap();
    std::fs::write(&docker_config, "docker-secret-sentinel").unwrap();
    std::fs::write(&gcloud_creds, "gcloud-secret-sentinel").unwrap();
    std::fs::write(&azure_tokens, "azure-secret-sentinel").unwrap();
    std::fs::write(&terraform_creds, "terraform-secret-sentinel").unwrap();
    std::fs::write(&dim_db, "dim-db-secret-sentinel").unwrap();
    std::fs::write(&outside_read, "outside-open-read").unwrap();

    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = fake_home.clone();
    facts
        .env
        .retain(|(name, _)| name != "HOME" && name != "DIMCODE_HOME");
    facts
        .env
        .push(("HOME".into(), fake_home.as_os_str().to_os_string()));
    facts.env.push((
        "DIMCODE_HOME".into(),
        dimcode_home.as_os_str().to_os_string(),
    ));
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches::default())));
    let platform = testing::platform_with(facts);
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        std::fs::remove_dir_all(&root).unwrap();
        return;
    }

    let run = |task_id: &str,
               command: String,
               roots: Vec<String>,
               grants: Vec<dim_agent_capabilities::host_platform::SandboxGrant>| {
        let task_id = task_id.to_owned();
        let platform = &platform;
        let work = &work;
        async move {
            platform
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command,
                        cwd: work.to_string_lossy().into_owned(),
                        workspace: work.to_string_lossy().into_owned(),
                        roots,
                        grants,
                        output_dir: work.to_string_lossy().into_owned(),
                        timeout_ms: Some(15_000),
                        confine: SpawnConfine::Settings,
                        program: None,
                        args: Vec::new(),
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: None,
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let reply = platform
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: Some(15_000),
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let _ = platform.settle(TaskRequest { task_id }).await;
            reply
        }
    };

    let base_roots = vec![work.to_string_lossy().into_owned()];

    let open_read = run(
        "model-a-open-read",
        format!(
            "cat '{}' && printf ok > inside.txt && printf tmp > \"$TMPDIR/t.txt\"",
            outside_read.display()
        ),
        base_roots.clone(),
        Vec::new(),
    )
    .await;
    assert_eq!(open_read.exit_code, Some(0), "{open_read:?}");
    assert!(open_read.preview.contains("outside-open-read"));
    assert_eq!(
        std::fs::read_to_string(work.join("inside.txt")).unwrap(),
        "ok"
    );

    let blocked_write = run(
        "model-a-blocked-write",
        format!("printf nope > '{}'", outside.join("blocked.txt").display()),
        base_roots.clone(),
        Vec::new(),
    )
    .await;
    assert_ne!(blocked_write.exit_code, Some(0), "{blocked_write:?}");
    assert!(!outside.join("blocked.txt").exists());
    assert_eq!(blocked_write.failure_note, None);

    for (label, secret_path) in [
        ("ssh", &ssh_key),
        ("aws", &aws_creds),
        ("docker", &docker_config),
        ("gcloud", &gcloud_creds),
        ("azure", &azure_tokens),
        ("terraform", &terraform_creds),
        ("dim-db", &dim_db),
    ] {
        let reply = run(
            &format!("model-a-deny-{label}"),
            format!("cat '{}'", secret_path.display()),
            base_roots.clone(),
            Vec::new(),
        )
        .await;
        assert_ne!(reply.exit_code, Some(0), "{label} was readable: {reply:?}");
        assert!(
            !reply.preview.contains("sentinel"),
            "{label} leaked secret: {reply:?}"
        );
    }

    let wt_roots = vec![
        work.to_string_lossy().into_owned(),
        worktree.to_string_lossy().into_owned(),
    ];
    let wt_write = run(
        "model-a-worktree-write",
        format!(
            "printf wt > '{}' && cat '{}'",
            worktree.join("wt.txt").display(),
            worktree.join("wt.txt").display()
        ),
        wt_roots.clone(),
        Vec::new(),
    )
    .await;
    assert_eq!(wt_write.exit_code, Some(0), "{wt_write:?}");
    assert!(wt_write.preview.contains("wt"));
    let wt_db_blocked = run(
        "model-a-worktree-db-blocked",
        format!("cat '{}'", dim_db.display()),
        wt_roots,
        Vec::new(),
    )
    .await;
    assert_ne!(wt_db_blocked.exit_code, Some(0), "{wt_db_blocked:?}");

    let home_overlap_roots = vec![
        fake_home.to_string_lossy().into_owned(),
        worktree.to_string_lossy().into_owned(),
    ];
    let home_regular_write = run(
        "model-a-home-regular-write",
        format!(
            "printf home-ok > '{}'",
            fake_home.join("home-ok.txt").display()
        ),
        home_overlap_roots.clone(),
        Vec::new(),
    )
    .await;
    assert_eq!(
        home_regular_write.exit_code,
        Some(0),
        "{home_regular_write:?}"
    );
    for (label, secret_path) in [
        ("ssh-write", &ssh_key),
        ("aws-write", &aws_creds),
        ("docker-write", &docker_config),
        ("gcloud-write", &gcloud_creds),
        ("azure-write", &azure_tokens),
        ("terraform-write", &terraform_creds),
        ("dim-write", &dim_db),
    ] {
        let before = std::fs::read_to_string(secret_path).unwrap();
        let read_reply = run(
            &format!("model-a-overlap-read-{label}"),
            format!("cat '{}'", secret_path.display()),
            home_overlap_roots.clone(),
            Vec::new(),
        )
        .await;
        assert_ne!(
            read_reply.exit_code,
            Some(0),
            "overlapping workspace allowed reading {label}: {read_reply:?}"
        );
        let write_reply = run(
            &format!("model-a-overlap-{label}"),
            format!("printf pwned > '{}'", secret_path.display()),
            home_overlap_roots.clone(),
            Vec::new(),
        )
        .await;
        assert_ne!(
            write_reply.exit_code,
            Some(0),
            "overlapping workspace allowed writing {label}: {write_reply:?}"
        );
        assert_eq!(std::fs::read_to_string(secret_path).unwrap(), before);
    }
    let home_overlap_wt = run(
        "model-a-overlap-wt-write",
        format!("printf wt2 > '{}'", worktree.join("wt2.txt").display()),
        home_overlap_roots,
        Vec::new(),
    )
    .await;
    assert_eq!(home_overlap_wt.exit_code, Some(0), "{home_overlap_wt:?}");

    let grant_read = run(
        "model-a-grant-read",
        format!("cat '{}'", ssh_config.display()),
        base_roots.clone(),
        vec![dim_agent_capabilities::host_platform::SandboxGrant {
            path: ssh_config.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::File,
            mode: dim_agent_types::grant::GrantMode::Read,
        }],
    )
    .await;
    assert_eq!(grant_read.exit_code, Some(0), "{grant_read:?}");
    assert!(grant_read.preview.contains("example-fixture"));
    let sibling_still_blocked = run(
        "model-a-sibling-blocked",
        format!("cat '{}'", ssh_key.display()),
        base_roots.clone(),
        vec![dim_agent_capabilities::host_platform::SandboxGrant {
            path: ssh_config.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::File,
            mode: dim_agent_types::grant::GrantMode::Read,
        }],
    )
    .await;
    assert_ne!(
        sibling_still_blocked.exit_code,
        Some(0),
        "{sibling_still_blocked:?}"
    );

    let grant_write = run(
        "model-a-grant-write",
        format!(
            "printf granted > '{}'",
            outside.join("granted.txt").display()
        ),
        base_roots.clone(),
        vec![dim_agent_capabilities::host_platform::SandboxGrant {
            path: outside.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::Dir,
            mode: dim_agent_types::grant::GrantMode::Write,
        }],
    )
    .await;
    assert_eq!(grant_write.exit_code, Some(0), "{grant_write:?}");
    assert_eq!(
        std::fs::read_to_string(outside.join("granted.txt")).unwrap(),
        "granted"
    );

    let mixed_dir = root.join("mixed-kind-dir");
    std::fs::create_dir_all(&mixed_dir).unwrap();
    let mixed_child = mixed_dir.join("child.txt");
    std::fs::write(&mixed_child, "mixed-read-ok").unwrap();
    let mixed_grants = vec![
        dim_agent_capabilities::host_platform::SandboxGrant {
            path: mixed_dir.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::File,
            mode: dim_agent_types::grant::GrantMode::Write,
        },
        dim_agent_capabilities::host_platform::SandboxGrant {
            path: mixed_dir.to_string_lossy().into_owned(),
            kind: dim_agent_types::grant::GrantKind::Dir,
            mode: dim_agent_types::grant::GrantMode::Read,
        },
    ];
    let mixed_read = run(
        "model-a-mixed-read",
        format!("cat '{}'", mixed_child.display()),
        base_roots.clone(),
        mixed_grants.clone(),
    )
    .await;
    assert_eq!(mixed_read.exit_code, Some(0), "{mixed_read:?}");
    assert!(mixed_read.preview.contains("mixed-read-ok"));
    let mixed_write = run(
        "model-a-mixed-write",
        format!(
            "printf nope > '{}'",
            mixed_dir.join("descendant.txt").display()
        ),
        base_roots.clone(),
        mixed_grants,
    )
    .await;
    assert_ne!(
        mixed_write.exit_code,
        Some(0),
        "file-write grant must never allow writes into a directory: {mixed_write:?}"
    );
    assert!(!mixed_dir.join("descendant.txt").exists());

    #[cfg(target_os = "macos")]
    {
        let missing_file = outside.join("created-later.txt");
        let missing_sibling = outside.join("sibling-nope.txt");
        let missing_dir = outside.join("created-dir");
        let create_file = run(
            "model-a-missing-file",
            format!("printf created > '{}'", missing_file.display()),
            base_roots.clone(),
            vec![dim_agent_capabilities::host_platform::SandboxGrant {
                path: missing_file.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::File,
                mode: dim_agent_types::grant::GrantMode::Write,
            }],
        )
        .await;
        assert_eq!(create_file.exit_code, Some(0), "{create_file:?}");
        assert_eq!(std::fs::read_to_string(&missing_file).unwrap(), "created");

        let sibling_blocked = run(
            "model-a-missing-file-sibling",
            format!("printf bad > '{}'", missing_sibling.display()),
            base_roots.clone(),
            vec![dim_agent_capabilities::host_platform::SandboxGrant {
                path: missing_file.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::File,
                mode: dim_agent_types::grant::GrantMode::Write,
            }],
        )
        .await;
        assert_ne!(sibling_blocked.exit_code, Some(0), "{sibling_blocked:?}");
        assert!(!missing_sibling.exists());

        let create_dir = run(
            "model-a-missing-dir",
            format!(
                "mkdir -p '{}' && printf nested > '{}'",
                missing_dir.join("sub").display(),
                missing_dir.join("sub/file.txt").display()
            ),
            base_roots.clone(),
            vec![dim_agent_capabilities::host_platform::SandboxGrant {
                path: missing_dir.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::Dir,
                mode: dim_agent_types::grant::GrantMode::Write,
            }],
        )
        .await;
        assert_eq!(create_dir.exit_code, Some(0), "{create_dir:?}");
        assert_eq!(
            std::fs::read_to_string(missing_dir.join("sub/file.txt")).unwrap(),
            "nested"
        );
    }

    let dim_write_ignored = run(
        "model-a-dimcode-write-ignored",
        format!(
            "printf pwn > '{}'",
            dimcode_home.join("pwned.json").display()
        ),
        base_roots,
        vec![
            dim_agent_capabilities::host_platform::SandboxGrant {
                path: dimcode_home.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::Dir,
                mode: dim_agent_types::grant::GrantMode::Write,
            },
            dim_agent_capabilities::host_platform::SandboxGrant {
                path: fake_home.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::Dir,
                mode: dim_agent_types::grant::GrantMode::Write,
            },
        ],
    )
    .await;
    assert_ne!(
        dim_write_ignored.exit_code,
        Some(0),
        "{dim_write_ignored:?}"
    );
    assert!(!dimcode_home.join("pwned.json").exists());

    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn protected_files_are_denied_in_sandbox_and_grant_checks() {
    use dim_agent_capabilities::host_platform::{
        SandboxBackend, SandboxGrant, SpawnConfine, SpawnRequest, SpawnStdin, StderrSink,
        StdoutSink, TaskRequest, WaitRequest,
    };

    let visible_temp = {
        #[cfg(target_os = "linux")]
        {
            let var_tmp = std::path::Path::new("/var/tmp");
            let sys_tmp = std::env::temp_dir();
            if var_tmp.is_dir()
                && std::fs::canonicalize(var_tmp).ok() != std::fs::canonicalize(&sys_tmp).ok()
            {
                var_tmp.to_path_buf()
            } else {
                sys_tmp
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            std::env::temp_dir()
        }
    };
    let base = visible_temp.join(unique("dim-protected-files"));
    let home = base.join("product-home");
    let work = base.join("work");
    let shared = base.join("shared");
    for dir in [&home, &work, &shared] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let home = home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let shared = shared.canonicalize().unwrap();
    let vault = shared.join("secrets.enc");
    let key = shared.join("secrets.enc.key");
    let sibling = shared.join("readable.txt");
    std::fs::write(&vault, "vault-ciphertext-sentinel").unwrap();
    std::fs::write(&key, "vault-key-sentinel").unwrap();
    std::fs::write(&sibling, "public-sibling").unwrap();

    let root = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let storage = root
        .plugin(dim_agent_capabilities::file_storage::FileStoragePlugin::new(vec![home.clone()]));
    (&storage).await.unwrap();
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root
        .provide(ExecutionSettings::fixed(Switches::default()))
        .unwrap();
    let _toolchain = root.provide(Toolchains::fixed(vec![])).unwrap();
    let platform = root.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: Some((0, "exec-shell.json".into())),
                home: None,
            },
        )
        .unwrap()
        .with_product_home(Some(home.clone()))
        .with_protected_files(vec![vault.clone(), key.clone()]),
    );
    (&platform).await.unwrap();
    let platform = root.get::<HostPlatform>().unwrap();
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        root.shutdown().await.unwrap();
        std::fs::remove_dir_all(&base).unwrap();
        return;
    }

    let run = |task_id: &str, command: String, grants: Vec<SandboxGrant>| {
        let platform = platform.clone();
        let work = work.clone();
        let task_id = task_id.to_owned();
        async move {
            platform
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command,
                        cwd: path_string(&work),
                        workspace: path_string(&work),
                        roots: vec![path_string(&work)],
                        grants,
                        output_dir: path_string(&work),
                        timeout_ms: Some(10_000),
                        confine: SpawnConfine::Settings,
                        program: None,
                        args: Vec::new(),
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: None,
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let reply = platform
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: None,
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            platform.settle(TaskRequest { task_id }).await.unwrap();
            reply
        }
    };

    let sibling_read = run(
        "protected-sibling-read",
        format!("cat '{}'", sibling.display()),
        Vec::new(),
    )
    .await;
    assert_eq!(sibling_read.exit_code, Some(0), "{sibling_read:?}");
    assert_eq!(sibling_read.text.as_deref(), Some("public-sibling"));

    let vault_read = run(
        "protected-vault-read",
        format!("cat '{}'", vault.display()),
        Vec::new(),
    )
    .await;
    assert_ne!(vault_read.exit_code, Some(0), "{vault_read:?}");
    assert!(
        !vault_read
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("vault-ciphertext-sentinel"),
        "{vault_read:?}"
    );

    let key_read = run(
        "protected-key-read",
        format!("cat '{}'", key.display()),
        Vec::new(),
    )
    .await;
    assert_ne!(key_read.exit_code, Some(0), "{key_read:?}");
    assert!(
        !key_read
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("vault-key-sentinel"),
        "{key_read:?}"
    );

    let key_write = run(
        "protected-key-write",
        format!("printf pwn > '{}'", key.display()),
        vec![
            SandboxGrant {
                path: key.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::File,
                mode: dim_agent_types::grant::GrantMode::Write,
            },
            SandboxGrant {
                path: shared.to_string_lossy().into_owned(),
                kind: dim_agent_types::grant::GrantKind::Dir,
                mode: dim_agent_types::grant::GrantMode::Write,
            },
        ],
    )
    .await;
    assert_ne!(key_write.exit_code, Some(0), "{key_write:?}");
    assert_eq!(std::fs::read_to_string(&key).unwrap(), "vault-key-sentinel");

    root.shutdown().await.unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn model_a_sandbox_allows_tmp_and_posix_devices_while_enforcing_boundaries() {
    use dim_agent_capabilities::host_platform::{
        ExecShellRuntime, HostFacts, OutputEncoding, SandboxBackend, ShellEdition, ShellSource,
        ShellStatus, SpawnConfine, SpawnRequest, SpawnStdin, StderrSink, StdoutSink, WaitRequest,
    };

    let visible_temp = {
        let var_tmp = std::path::Path::new("/var/tmp");
        if var_tmp.is_dir()
            && std::fs::canonicalize(var_tmp).ok() != std::fs::canonicalize("/tmp").ok()
        {
            var_tmp.to_path_buf()
        } else {
            std::env::temp_dir()
        }
    };
    let root = visible_temp.join(unique("dim-tmp-defaults"));
    let fake_home = root.join("home");
    let work = root.join("work");
    let outside = root.join("outside");
    let tmp_secret_root = PathBuf::from("/tmp").join(unique("dim-tmp-home"));
    let dimcode_home = tmp_secret_root.join(".dimcode");
    for dir in [&fake_home, &work, &outside, &dimcode_home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let root = root.canonicalize().unwrap();
    let fake_home = fake_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let outside = outside.canonicalize().unwrap();
    let tmp_secret_root = tmp_secret_root.canonicalize().unwrap();
    let dimcode_home = dimcode_home.canonicalize().unwrap();
    let outside_protected = outside.join("protected.txt");
    let dim_db = dimcode_home.join("session.db");
    std::fs::write(&outside_protected, "outside-original").unwrap();
    std::fs::write(&dim_db, "dim-tmp-secret-sentinel").unwrap();

    let build_platform = || {
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Login,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = fake_home.clone();
        facts
            .env
            .retain(|(name, _)| name != "HOME" && name != "DIMCODE_HOME");
        facts
            .env
            .push(("HOME".into(), fake_home.as_os_str().to_os_string()));
        facts.env.push((
            "DIMCODE_HOME".into(),
            dimcode_home.as_os_str().to_os_string(),
        ));
        facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches::default())));
        facts
    };

    let platform = testing::platform_with(build_platform());
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&tmp_secret_root).unwrap();
        return;
    }

    let run_on = |target: &HostPlatform, task_id: &str, command: String| {
        let task_id = task_id.to_owned();
        let target = target.clone();
        let work = work.clone();
        async move {
            target
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command,
                        cwd: path_string(&work),
                        workspace: path_string(&work),
                        roots: vec![path_string(&work)],
                        grants: Vec::new(),
                        output_dir: path_string(&work),
                        timeout_ms: Some(15_000),
                        confine: SpawnConfine::Settings,
                        program: None,
                        args: Vec::new(),
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: None,
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let reply = target
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: Some(15_000),
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let _ = target.settle(TaskRequest { task_id }).await;
            reply
        }
    };

    let tmp_marker_name = unique("dim-tmp-write");
    let tmp_marker = PathBuf::from("/tmp").join(&tmp_marker_name);
    let tmp_dir_name = unique("dim-tmp-dir");
    let tmp_ops = run_on(
        &platform,
        "tmp-and-devices",
        format!(
            "set -e; \
             printf 'tmp-ok' > '/tmp/{tmp_marker_name}'; \
             test \"$(cat '/tmp/{tmp_marker_name}')\" = 'tmp-ok'; \
             mkdir -p '/tmp/{tmp_dir_name}/sub'; \
             printf 'moved' > '/tmp/{tmp_dir_name}/a'; \
             mv '/tmp/{tmp_dir_name}/a' '/tmp/{tmp_dir_name}/sub/b'; \
             test \"$(cat '/tmp/{tmp_dir_name}/sub/b')\" = 'moved'; \
             rm -rf '/tmp/{tmp_dir_name}'; \
             mk=$(mktemp /tmp/dim-mk.XXXXXX); test -f \"$mk\"; rm -f \"$mk\"; \
             mk_def=$(mktemp); test \"${{mk_def%/*}}\" = \"$TMPDIR\"; rm -f \"$mk_def\"; \
             printf 'to-stdout\\n' > /dev/stdout; \
             printf 'to-stderr\\n' > /dev/stderr; \
             printf 'to-fd2\\n' > /dev/fd/2; \
             : > /dev/zero; \
             printf 'to-tmpdir' > \"$TMPDIR/t.txt\"; \
             test \"$(cat \"$TMPDIR/t.txt\")\" = 'to-tmpdir'"
        ),
    )
    .await;
    assert_eq!(tmp_ops.exit_code, Some(0), "{tmp_ops:?}");
    let tmp_ops_text = tmp_ops.text.as_deref().unwrap_or_default();
    assert!(tmp_ops_text.contains("to-stdout"), "{tmp_ops:?}");
    assert!(tmp_ops_text.contains("to-stderr"), "{tmp_ops:?}");
    assert!(tmp_ops_text.contains("to-fd2"), "{tmp_ops:?}");
    #[cfg(target_os = "macos")]
    {
        assert_eq!(std::fs::read_to_string(&tmp_marker).unwrap(), "tmp-ok");
        std::fs::remove_file(&tmp_marker).unwrap();
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert!(
            !tmp_marker.exists(),
            "Linux sandbox /tmp writes must stay inside the private tmpfs"
        );
    }

    let outside_write = run_on(
        &platform,
        "outside-still-blocked",
        format!("printf bad > '{}'", outside.join("blocked.txt").display()),
    )
    .await;
    assert_ne!(outside_write.exit_code, Some(0), "{outside_write:?}");
    assert!(!outside.join("blocked.txt").exists());

    let symlink_path = PathBuf::from("/tmp").join(unique("dim-sym-esc"));
    let symlink_escape = run_on(
        &platform,
        "tmp-symlink-escape",
        format!(
            "ln -s '{}' '{}' && printf pwn > '{}'",
            outside_protected.display(),
            symlink_path.display(),
            symlink_path.display()
        ),
    )
    .await;
    assert_ne!(symlink_escape.exit_code, Some(0), "{symlink_escape:?}");
    assert_eq!(
        std::fs::read_to_string(&outside_protected).unwrap(),
        "outside-original"
    );
    let _ = std::fs::remove_file(&symlink_path);

    let hardlink_path = PathBuf::from("/tmp").join(unique("dim-hl-esc"));
    let hardlink_escape = run_on(
        &platform,
        "tmp-hardlink-escape",
        format!(
            "ln '{}' '{}'",
            outside_protected.display(),
            hardlink_path.display()
        ),
    )
    .await;
    assert_ne!(hardlink_escape.exit_code, Some(0), "{hardlink_escape:?}");
    assert!(!hardlink_path.exists());

    let secret_read = run_on(
        &platform,
        "tmp-dim-db-read",
        format!("cat '{}'", dim_db.display()),
    )
    .await;
    assert_ne!(secret_read.exit_code, Some(0), "{secret_read:?}");
    assert!(
        !secret_read
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("sentinel"),
        "{secret_read:?}"
    );
    let secret_write = run_on(
        &platform,
        "tmp-dim-db-write",
        format!("printf pwn > '{}'", dim_db.display()),
    )
    .await;
    assert_ne!(secret_write.exit_code, Some(0), "{secret_write:?}");
    assert_eq!(
        std::fs::read_to_string(&dim_db).unwrap(),
        "dim-tmp-secret-sentinel"
    );

    #[cfg(target_os = "macos")]
    {
        let secret_mv = run_on(
            &platform,
            "tmp-dim-home-mv",
            format!(
                "mv '{}' '{}'",
                dimcode_home.display(),
                tmp_secret_root.join(".dimcode-moved").display()
            ),
        )
        .await;
        assert_ne!(secret_mv.exit_code, Some(0), "{secret_mv:?}");
        assert!(dim_db.is_file());

        let host_sock = PathBuf::from("/private/tmp").join(format!(
            "dim-s-{}.sock",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        let bind_sock = PathBuf::from("/private/tmp").join(format!(
            "dim-b-{}.sock",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        ));
        let listener = std::os::unix::net::UnixListener::bind(&host_sock).unwrap();
        let sock_script = format!(
            "import os, socket, sys\n\
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n\
try:\n    s.connect('{}')\n    sys.exit(10)\nexcept OSError:\n    pass\nfinally:\n    s.close()\n\
b = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n\
try:\n    b.bind('{}')\n    sys.exit(11)\nexcept OSError:\n    pass\nfinally:\n    b.close()\n\
os.chdir(os.environ['TMPDIR'])\n\
ts = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n\
ts.bind('ok.sock')\n\
ts.listen(1)\n\
tc = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n\
tc.connect('ok.sock')\n\
tc.close()\n\
ts.close()\n\
os.unlink('ok.sock')\n\
print('sock-boundary-ok')\n",
            host_sock.display(),
            bind_sock.display()
        );
        let sock_probe = run_on(
            &platform,
            "tmp-unix-socket-boundary",
            format!("python3 -c \"{}\"", sock_script),
        )
        .await;
        drop(listener);
        let _ = std::fs::remove_file(&host_sock);
        let _ = std::fs::remove_file(&bind_sock);
        assert_eq!(sock_probe.exit_code, Some(0), "{sock_probe:?}");
        assert!(
            sock_probe
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("sock-boundary-ok"),
            "{sock_probe:?}"
        );

        let tty_task = unique("dim-tty-shell");
        let tty_cmd = unique("dim-tty-cmd");
        platform
            .shell(ShellRequest {
                task_id: tty_task.clone(),
                cwd: path_string(&work),
                workspace: path_string(&work),
                roots: vec![path_string(&work)],
                grants: Vec::new(),
                output_dir: path_string(&work),
                cols: 120,
                rows: 40,
                confine: SpawnConfine::Settings,
                temp_scope: None,
            })
            .await
            .unwrap();
        let command = "printf '%s%s\\n' '__DIM_START_a1b2c3d4_' '11223344__'; printf 'tty-write-ok\\n' > /dev/tty; printf '%s%s%d\\n' '__DIM_END_a1b2c3d4_' '11223344__' $?\n";
        platform
            .write(ShellWrite {
                task_id: tty_task.clone(),
                data: base64::engine::general_purpose::STANDARD.encode(command.as_bytes()),
                command: Some(ShellCommandStart {
                    task_id: tty_cmd.clone(),
                    start_marker: "__DIM_START_a1b2c3d4_11223344__".into(),
                    end_marker: "__DIM_END_a1b2c3d4_11223344__".into(),
                }),
                job: None,
            })
            .await
            .unwrap();
        let tty_terminal = platform
            .wait(
                WaitRequest {
                    task_id: tty_cmd.clone(),
                    timeout_ms: Some(15_000),
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        assert_eq!(tty_terminal.status, WaitStatus::Exited, "{tty_terminal:?}");
        assert_eq!(tty_terminal.exit_code, Some(0), "{tty_terminal:?}");
        let tty_page = platform
            .output(OutputRequest {
                task_id: tty_cmd.clone(),
                cursor: None,
                limit: Some(64 * 1024),
            })
            .await
            .unwrap();
        assert!(tty_page.text.contains("tty-write-ok"), "{tty_page:?}");
        platform
            .kill(TaskRequest {
                task_id: tty_task.clone(),
            })
            .await
            .unwrap();
        platform
            .settle(TaskRequest { task_id: tty_task })
            .await
            .unwrap();
        platform
            .settle(TaskRequest { task_id: tty_cmd })
            .await
            .unwrap();
    }

    let strict_platform = testing::with_strict_boundary(testing::platform_with(build_platform()));
    let strict_marker = PathBuf::from("/tmp").join(unique("dim-strict-tmp"));
    let strict_denied = run_on(
        &strict_platform,
        "strict-tmp-denied",
        format!("printf nope > '{}'", strict_marker.display()),
    )
    .await;
    assert_ne!(strict_denied.exit_code, Some(0), "{strict_denied:?}");
    assert!(!strict_marker.exists());

    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_dir_all(&tmp_secret_root).unwrap();
}

#[cfg(target_os = "macos")]
struct ChildGuard(std::process::Child);

#[cfg(target_os = "macos")]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "macos")]
struct ForeignPty {
    _master: std::os::fd::OwnedFd,
    _slave: std::os::fd::OwnedFd,
    slave_path: String,
}

#[cfg(target_os = "macos")]
impl ForeignPty {
    fn open() -> Self {
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        // SAFETY: openpty writes two fresh descriptors into valid out-pointers.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0, "openpty failed: {}", std::io::Error::last_os_error());
        // SAFETY: openpty returned fresh owned master and slave descriptors.
        let master = unsafe { std::os::fd::OwnedFd::from_raw_fd(master) };
        // SAFETY: openpty returned fresh owned master and slave descriptors.
        let slave = unsafe { std::os::fd::OwnedFd::from_raw_fd(slave) };
        let mut name = [0u8; 128];
        // SAFETY: ttyname_r writes a NUL-terminated path into `name` within its length.
        let rc = unsafe {
            libc::ttyname_r(
                slave.as_raw_fd(),
                name.as_mut_ptr().cast::<libc::c_char>(),
                name.len(),
            )
        };
        assert_eq!(rc, 0, "ttyname_r failed: {rc}");
        let end = name.iter().position(|&b| b == 0).unwrap();
        let slave_path = String::from_utf8(name[..end].to_vec()).unwrap();
        Self {
            _master: master,
            _slave: slave,
            slave_path,
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_model_a_runtime_baseline_and_offline_lookup() {
    use dim_agent_capabilities::host_platform::{
        ExecShellRuntime, HostFacts, OutputEncoding, ShellEdition, ShellSource, ShellStatus,
        SpawnConfine, SpawnRequest, SpawnStdin, StderrSink, StdoutSink, WaitRequest,
    };

    let root = std::env::temp_dir().join(unique("dim-macos-baseline"));
    let fake_home = root.join("home");
    let dimcode_home = fake_home.join(".dimcode");
    let work = root.join("work");
    for dir in [&fake_home, &dimcode_home, &work] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let root = root.canonicalize().unwrap();
    let fake_home = fake_home.canonicalize().unwrap();
    let dimcode_home = dimcode_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();

    let build_platform = |network: bool| {
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Login,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = fake_home.clone();
        facts
            .env
            .retain(|(name, _)| name != "HOME" && name != "DIMCODE_HOME");
        facts
            .env
            .push(("HOME".into(), fake_home.as_os_str().to_os_string()));
        facts.env.push((
            "DIMCODE_HOME".into(),
            dimcode_home.as_os_str().to_os_string(),
        ));
        facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
            sandbox: true,
            network,
            strict: false,
            env: Vec::new(),
        })));
        testing::platform_with(facts)
    };

    let online = build_platform(true);
    let offline = build_platform(false);

    let run_on = |target: &HostPlatform, task_id: &str, command: String| {
        let task_id = task_id.to_owned();
        let target = target.clone();
        let work = work.clone();
        async move {
            target
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command,
                        cwd: path_string(&work),
                        workspace: path_string(&work),
                        roots: vec![path_string(&work)],
                        grants: Vec::new(),
                        output_dir: path_string(&work),
                        timeout_ms: Some(20_000),
                        confine: SpawnConfine::Settings,
                        program: None,
                        args: Vec::new(),
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: None,
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let reply = target
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: Some(20_000),
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let _ = target.settle(TaskRequest { task_id }).await;
            reply
        }
    };

    let mut outside_child = ChildGuard(
        std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap(),
    );
    let outside_pid = outside_child.0.id();
    let signal_py = format!(
        r#"
import errno, os, signal
try:
    os.kill({outside_pid}, signal.SIGTERM)
    raise AssertionError("outside signal allowed")
except OSError as exc:
    assert exc.errno == errno.EPERM, exc
print("signal-ok")
"#
    );
    let signal_script_path = work.join("signal_probe.py");
    std::fs::write(&signal_script_path, signal_py).unwrap();
    let signal_script = format!(
        "sleep 30 &\n\
         child=$!\n\
         kill -TERM \"$child\"\n\
         wait \"$child\" 2>/dev/null; rc=$?\n\
         test \"$rc\" -ne 0\n\
         python3 {}",
        quote(&signal_script_path)
    );
    let signal_reply = run_on(&offline, "macos-signal", signal_script).await;
    assert_eq!(signal_reply.exit_code, Some(0), "{signal_reply:?}");
    assert!(
        signal_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("signal-ok"),
        "{signal_reply:?}"
    );
    assert!(
        outside_child.0.try_wait().unwrap().is_none(),
        "outside process must survive sandboxed signal attempt"
    );
    drop(outside_child);

    let ipc_py = r#"
import ctypes, multiprocessing as mp, os, uuid
from multiprocessing import shared_memory
q = mp.Queue()
q.put("queue-ok")
assert q.get(timeout=5) == "queue-ok"
q.close()
q.join_thread()
shm = shared_memory.SharedMemory(create=True, size=64)
try:
    shm.buf[:6] = b"shm-ok"
    other = shared_memory.SharedMemory(name=shm.name)
    try:
        assert bytes(other.buf[:6]) == b"shm-ok"
    finally:
        other.close()
finally:
    shm.close()
    shm.unlink()
libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
libc.shm_open.argtypes = [ctypes.c_char_p, ctypes.c_int, ctypes.c_uint]
libc.shm_open.restype = ctypes.c_int
libc.shm_unlink.argtypes = [ctypes.c_char_p]
libc.shm_unlink.restype = ctypes.c_int
name = f"/dim_t_{uuid.uuid4().hex[:12]}".encode()
fd = libc.shm_open(name, os.O_CREAT | os.O_RDWR | os.O_EXCL, 0o600)
assert fd >= 0, f"shm_open errno={ctypes.get_errno()}"
try:
    os.ftruncate(fd, 64)
finally:
    os.close(fd)
    assert libc.shm_unlink(name) == 0
print("ipc-ok")
"#;
    let ipc_script_path = work.join("ipc_probe.py");
    std::fs::write(&ipc_script_path, ipc_py).unwrap();
    for (label, target) in [("online", &online), ("offline", &offline)] {
        let reply = run_on(
            target,
            &format!("macos-ipc-{label}"),
            format!("python3 {}", quote(&ipc_script_path)),
        )
        .await;
        assert_eq!(reply.exit_code, Some(0), "{label}: {reply:?}");
        assert!(
            reply.text.as_deref().unwrap_or_default().contains("ipc-ok"),
            "{label}: {reply:?}"
        );
    }

    let foreign_pty = ForeignPty::open();
    let pty_py = format!(
        r#"
import errno, fcntl, os, pty, select
m, s = pty.openpty()
try:
    os.write(m, b"ping\n")
    assert os.read(s, 64) == b"ping\n"
finally:
    os.close(m)
    os.close(s)
pid, master = pty.fork()
if pid == 0:
    fd = os.open("/dev/tty", os.O_RDWR)
    os.write(fd, b"child-tty-ok\n")
    os.close(fd)
    os._exit(0)
buf = b""
try:
    while b"child-tty-ok" not in buf:
        ready, _, _ = select.select([master], [], [], 5.0)
        if not ready:
            break
        chunk = os.read(master, 1024)
        if not chunk:
            break
        buf += chunk
finally:
    _, status = os.waitpid(pid, 0)
    os.close(master)
assert os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0, status
assert b"child-tty-ok" in buf, buf
foreign = {foreign:?}
try:
    fd = os.open(foreign, os.O_WRONLY | os.O_NOCTTY)
    os.close(fd)
    raise AssertionError("foreign tty O_WRONLY succeeded")
except OSError as exc:
    assert exc.errno == errno.EPERM, exc
fd_ro = os.open(foreign, os.O_RDONLY | os.O_NOCTTY)
try:
    try:
        fcntl.ioctl(fd_ro, 0x80017472, b"x")
        raise AssertionError("foreign tty TIOCSTI succeeded")
    except OSError as exc:
        assert exc.errno == errno.EPERM, exc
finally:
    os.close(fd_ro)
print("pty-ok")
"#,
        foreign = foreign_pty.slave_path
    );
    let pty_script_path = work.join("pty_probe.py");
    std::fs::write(&pty_script_path, pty_py).unwrap();
    let pty_reply = run_on(
        &offline,
        "macos-pty",
        format!("python3 {}", quote(&pty_script_path)),
    )
    .await;
    drop(foreign_pty);
    assert_eq!(pty_reply.exit_code, Some(0), "{pty_reply:?}");
    assert!(
        pty_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("pty-ok"),
        "{pty_reply:?}"
    );

    let unsandboxed_procname = std::process::Command::new("python3")
        .args([
            "-c",
            "import ctypes; libc = ctypes.CDLL('/usr/lib/libSystem.B.dylib', use_errno=True); \
             buf = ctypes.create_string_buffer(b'probe'); \
             assert libc.sysctlbyname(b'kern.procname', None, None, buf, len(b'probe') + 1) == 0",
        ])
        .status()
        .unwrap();
    assert!(unsandboxed_procname.success());

    let host_cpu_type: u32 = if cfg!(target_arch = "aarch64") {
        0x0100_000c
    } else {
        0x0100_0007
    };
    let sysctl_py = format!(
        r#"
import ctypes, errno
libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
arr = (ctypes.c_int * 2)({host_cpu_type}, 0)
out = ctypes.c_int(0)
outlen = ctypes.c_size_t(ctypes.sizeof(out))
ret = libc.sysctlbyname(
    b"kern.grade_cputype",
    ctypes.byref(out),
    ctypes.byref(outlen),
    ctypes.byref(arr),
    ctypes.sizeof(arr),
)
assert ret == 0, f"kern.grade_cputype errno={{ctypes.get_errno()}}"
val = ctypes.c_int(0)
ret = libc.sysctlbyname(b"kern.tcsm_enable", None, None, ctypes.byref(val), ctypes.sizeof(val))
assert ret == 0, f"kern.tcsm_enable errno={{ctypes.get_errno()}}"
wq = ctypes.c_int(1)
ret = libc.sysctlbyname(
    b"kern.wq_limit_cooperative_threads",
    None,
    None,
    ctypes.byref(wq),
    ctypes.sizeof(wq),
)
assert ret == 0 or ctypes.get_errno() != errno.EPERM, f"wq errno={{ctypes.get_errno()}}"
buf = ctypes.create_string_buffer(b"probe")
ret = libc.sysctlbyname(b"kern.procname", None, None, buf, len(b"probe") + 1)
assert ret == -1 and ctypes.get_errno() == errno.EPERM, f"procname={{ret}},{{ctypes.get_errno()}}"
print("sysctl-ok")
"#
    );
    let sysctl_script_path = work.join("sysctl_probe.py");
    std::fs::write(&sysctl_script_path, sysctl_py).unwrap();
    let sysctl_reply = run_on(
        &offline,
        "macos-sysctl",
        format!("python3 {}", quote(&sysctl_script_path)),
    )
    .await;
    assert_eq!(sysctl_reply.exit_code, Some(0), "{sysctl_reply:?}");
    assert!(
        sysctl_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("sysctl-ok"),
        "{sysctl_reply:?}"
    );

    let defaults_reply = run_on(
        &online,
        "macos-defaults-online",
        "defaults read NSGlobalDomain AppleLocale".into(),
    )
    .await;
    assert_eq!(defaults_reply.exit_code, Some(0), "{defaults_reply:?}");
    assert!(
        !defaults_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty(),
        "{defaults_reply:?}"
    );

    let offline_py = r#"
import os, pwd, socket
entry = pwd.getpwuid(os.getuid())
assert entry.pw_name and entry.pw_name != str(os.getuid()), entry
try:
    socket.getaddrinfo("example.com", 443)
    raise AssertionError("external DNS resolved offline")
except socket.gaierror:
    pass
print(f"pwd={entry.pw_name}")
"#;
    let offline_script_path = work.join("offline_probe.py");
    std::fs::write(&offline_script_path, offline_py).unwrap();
    let offline_cmd = format!(
        "set -e; \
         py_out=$(python3 {}); \
         printf '%s\\n' \"$py_out\"; \
         node_user=$(node -e \"console.log(require('os').userInfo().username)\"); \
         printf 'node=%s\\n' \"$node_user\"; \
         test \"$py_out\" = \"pwd=$node_user\"; \
         mk=$(mktemp); \
         test \"${{mk%/*}}\" = \"$TMPDIR\"; \
         rm -f \"$mk\"; \
         echo offline-ok",
        quote(&offline_script_path)
    );
    let offline_reply = run_on(&offline, "macos-offline-lookup", offline_cmd).await;
    assert_eq!(offline_reply.exit_code, Some(0), "{offline_reply:?}");
    assert!(
        offline_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("offline-ok"),
        "{offline_reply:?}"
    );

    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(target_os = "macos")]
fn assert_strict_macos_denials() {
    let shm_name = std::ffi::CString::new(format!("/dim_s_{}", &unique("shm")[..10])).unwrap();
    // SAFETY: shm_open reads only the NUL-terminated name.
    let fd = unsafe {
        libc::shm_open(
            shm_name.as_ptr(),
            libc::O_CREAT | libc::O_RDWR | libc::O_EXCL,
            0o600,
        )
    };
    assert_eq!(fd, -1, "strict sandbox must deny shm_open");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );

    let sem_name = std::ffi::CString::new(format!("/dim_m_{}", &unique("sem")[..10])).unwrap();
    // SAFETY: sem_open reads only the NUL-terminated name and integer creation parameters.
    let sem = unsafe {
        libc::sem_open(
            sem_name.as_ptr(),
            libc::O_CREAT | libc::O_EXCL,
            0o600 as libc::c_uint,
            1 as libc::c_uint,
        )
    };
    assert_eq!(sem, libc::SEM_FAILED, "strict sandbox must deny sem_open");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );

    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    // SAFETY: openpty writes into valid out-pointers when allowed.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(rc, -1, "strict sandbox must deny openpty");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );

    let sysctl_name = std::ffi::CString::new("kern.tcsm_enable").unwrap();
    let mut value: libc::c_int = 0;
    // SAFETY: sysctlbyname reads the NUL-terminated name and `value` within its byte size.
    let rc = unsafe {
        libc::sysctlbyname(
            sysctl_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            (&mut value as *mut libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>(),
        )
    };
    assert_eq!(rc, -1, "strict sandbox must deny sysctl-write");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );

    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id() as libc::pid_t;
    // SAFETY: pid belongs to our live child process.
    let rc = unsafe { libc::kill(pid, libc::SIGTERM) };
    let err = std::io::Error::last_os_error().raw_os_error();
    drop(child.stdin.take());
    let _ = child.wait();
    assert_eq!(rc, -1, "strict sandbox must deny child signal");
    assert_eq!(err, Some(libc::EPERM));

    // SAFETY: getuid has no preconditions and getpwuid queries the current uid.
    let pw = unsafe { libc::getpwuid(libc::getuid()) };
    assert!(
        pw.is_null(),
        "strict sandbox must keep opendirectoryd.libinfo denied"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_model_a_hardening_and_strict_isolation_invariants() {
    use dim_agent_capabilities::host_platform::{
        ExecShellRuntime, HostFacts, OutputEncoding, SandboxGrant, ShellEdition, ShellSource,
        ShellStatus, SpawnConfine, SpawnRequest, SpawnStdin, StderrSink, StdoutSink, WaitRequest,
    };

    const STRICT_PROBE_ENV: &str = "DIM_TEST_MACOS_STRICT_PROBE";
    if std::env::var_os(STRICT_PROBE_ENV).is_some() {
        assert_strict_macos_denials();
        return;
    }

    let root = std::env::temp_dir().join(unique("dim-macos-hardening"));
    let fake_home = root.join("home");
    let ssh_dir = fake_home.join(".ssh");
    let work = root.join("work");
    let tmp_grandparent = PathBuf::from("/private/tmp").join(unique("dim-anc-gp"));
    let tmp_parent = tmp_grandparent.join("parent");
    let dimcode_home = tmp_parent.join(".dimcode");
    let tmp_sibdir = tmp_parent.join("sibdir");
    for dir in [&ssh_dir, &work, &dimcode_home, &tmp_sibdir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let root = root.canonicalize().unwrap();
    let fake_home = fake_home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let tmp_grandparent = tmp_grandparent.canonicalize().unwrap();
    let tmp_parent = tmp_parent.canonicalize().unwrap();
    let dimcode_home = dimcode_home.canonicalize().unwrap();
    let tmp_sibdir = tmp_sibdir.canonicalize().unwrap();

    let dim_db = dimcode_home.join("session.db");
    let ssh_key = fake_home.join(".ssh/id_rsa");
    let tmp_sibling = tmp_parent.join("sibling.txt");
    let tmp_sibdir_file = tmp_sibdir.join("item.txt");
    let home_sibling = fake_home.join("home-sibling.txt");
    let ro_a = root.join("ro_a.txt");
    let ro_b = root.join("ro_b.txt");
    std::fs::write(&dim_db, "dim-anc-secret").unwrap();
    std::fs::write(&ssh_key, "ssh-anc-secret").unwrap();
    std::fs::write(&tmp_sibling, "tmp-sibling").unwrap();
    std::fs::write(&tmp_sibdir_file, "nested").unwrap();
    std::fs::write(&home_sibling, "home-sibling").unwrap();
    std::fs::write(&ro_a, vec![b'a'; 8192]).unwrap();
    std::fs::write(&ro_b, vec![b'b'; 8192]).unwrap();

    let current_exe = std::env::current_exe().unwrap().canonicalize().unwrap();
    let current_exe_dir = current_exe.parent().unwrap().to_path_buf();

    let build_facts = |network: bool| {
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Login,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = fake_home.clone();
        facts
            .env
            .retain(|(name, _)| name != "HOME" && name != "DIMCODE_HOME");
        facts
            .env
            .push(("HOME".into(), fake_home.as_os_str().to_os_string()));
        facts.env.push((
            "DIMCODE_HOME".into(),
            dimcode_home.as_os_str().to_os_string(),
        ));
        facts.toolchain = Some(Toolchains::fixed(vec![InstalledToolchain {
            bin: current_exe_dir.clone(),
            root: current_exe_dir.clone(),
        }]));
        facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches {
            sandbox: true,
            network,
            strict: false,
            env: vec![STRICT_PROBE_ENV.into()],
        })));
        facts
    };

    let model_a = testing::platform_with(build_facts(false));
    let strict_platform = testing::with_strict_boundary(testing::platform_with(build_facts(false)));

    let run_on = |target: &HostPlatform,
                  task_id: &str,
                  command: String,
                  roots: Vec<String>,
                  grants: Vec<SandboxGrant>,
                  program: Option<String>,
                  args: Vec<String>,
                  extra_env: std::collections::BTreeMap<String, Option<String>>| {
        let task_id = task_id.to_owned();
        let target = target.clone();
        let work = work.clone();
        async move {
            target
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command,
                        cwd: path_string(&work),
                        workspace: path_string(&work),
                        roots,
                        grants,
                        output_dir: path_string(&work),
                        timeout_ms: Some(20_000),
                        confine: SpawnConfine::Settings,
                        program,
                        args,
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: extra_env,
                        remove_env_prefixes: Vec::new(),
                        temp_scope: None,
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let reply = target
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: Some(20_000),
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let _ = target.settle(TaskRequest { task_id }).await;
            reply
        }
    };

    let hardening_py = format!(
        r#"
import ctypes, errno, os
for path, dst in [
    ({parent:?}, {parent_dst:?}),
    ({grandparent:?}, {grandparent_dst:?}),
    ({fake_home:?}, {fake_home_dst:?}),
]:
    try:
        os.rename(path, dst)
        raise AssertionError(f"ancestor rename succeeded: {{path}}")
    except OSError as exc:
        assert exc.errno == errno.EPERM, (path, exc)
for secret in [{dim_db:?}, {ssh_key:?}]:
    try:
        with open(secret, "rb") as handle:
            handle.read()
        raise AssertionError(f"secret readable: {{secret}}")
    except OSError as exc:
        assert exc.errno == errno.EPERM, (secret, exc)
os.rename({tmp_sibling:?}, {tmp_sibling_dst:?})
os.unlink({tmp_sibling_dst:?})
os.rename({tmp_sibdir:?}, {tmp_sibdir_dst:?})
os.unlink({tmp_sibdir_file_dst:?})
os.rmdir({tmp_sibdir_dst:?})
os.rename({home_sibling:?}, {home_sibling_dst:?})
os.unlink({home_sibling_dst:?})
libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
fd1 = os.open({ro_a:?}, os.O_RDONLY)
fd2 = os.open({ro_b:?}, os.O_RDONLY)
try:
    r80 = libc.fcntl(fd1, 80, 0)
    assert r80 == -1 and ctypes.get_errno() == errno.EPERM, (r80, ctypes.get_errno())
    r110 = libc.fcntl(fd1, 110, fd2)
    assert r110 == -1 and ctypes.get_errno() == errno.EPERM, (r110, ctypes.get_errno())
finally:
    os.close(fd1)
    os.close(fd2)
print("hardening-ok")
"#,
        parent = path_string(&tmp_parent),
        parent_dst = path_string(tmp_grandparent.join("parent-moved")),
        grandparent = path_string(&tmp_grandparent),
        grandparent_dst =
            path_string(PathBuf::from("/private/tmp").join(unique("dim-anc-gp-moved"))),
        fake_home = path_string(&fake_home),
        fake_home_dst = path_string(root.join("home-moved")),
        dim_db = path_string(&dim_db),
        ssh_key = path_string(&ssh_key),
        tmp_sibling = path_string(&tmp_sibling),
        tmp_sibling_dst = path_string(tmp_parent.join("sibling-renamed.txt")),
        tmp_sibdir = path_string(&tmp_sibdir),
        tmp_sibdir_dst = path_string(tmp_parent.join("sibdir-renamed")),
        tmp_sibdir_file_dst = path_string(tmp_parent.join("sibdir-renamed/item.txt")),
        home_sibling = path_string(&home_sibling),
        home_sibling_dst = path_string(fake_home.join("home-sibling-renamed.txt")),
        ro_a = path_string(&ro_a),
        ro_b = path_string(&ro_b),
    );
    let hardening_script = work.join("hardening_probe.py");
    std::fs::write(&hardening_script, hardening_py).unwrap();
    let hardening_reply = run_on(
        &model_a,
        "macos-hardening",
        format!("python3 {}", quote(&hardening_script)),
        vec![path_string(&work), path_string(&root)],
        Vec::new(),
        None,
        Vec::new(),
        Default::default(),
    )
    .await;
    assert_eq!(hardening_reply.exit_code, Some(0), "{hardening_reply:?}");
    assert!(
        hardening_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("hardening-ok"),
        "{hardening_reply:?}"
    );
    assert!(dim_db.is_file());
    assert!(ssh_key.is_file());

    let probe_args = vec![
        "--exact".to_owned(),
        "host_platform_flow::macos_model_a_hardening_and_strict_isolation_invariants".to_owned(),
        "--nocapture".to_owned(),
    ];
    let strict_reply = run_on(
        &strict_platform,
        "macos-strict-invariants",
        String::new(),
        vec![path_string(&work)],
        Vec::new(),
        Some(path_string(&current_exe)),
        probe_args.clone(),
        std::collections::BTreeMap::from([(STRICT_PROBE_ENV.to_owned(), Some("1".to_owned()))]),
    )
    .await;
    assert_eq!(strict_reply.exit_code, Some(0), "{strict_reply:?}");
    assert!(
        strict_reply
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("1 passed;"),
        "{strict_reply:?}"
    );

    let confined_output = confined_for_test(
        &model_a,
        ConfinedSpec {
            executable: current_exe,
            args: probe_args.into_iter().map(OsString::from).collect(),
            env: vec![(STRICT_PROBE_ENV.into(), "1".into())],
        },
        Confinement {
            read: vec![],
            write: vec![work.clone()],
            timeout: Duration::from_secs(20),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(confined_output.confined);
    assert!(
        confined_output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&confined_output.stdout),
        String::from_utf8_lossy(&confined_output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&confined_output.stdout).contains("1 passed;"),
        "{:?}",
        String::from_utf8_lossy(&confined_output.stdout)
    );

    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_dir_all(&tmp_grandparent).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
fn write_executable_atomically(path: &std::path::Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    let tmp = path.with_file_name(format!(".{}.tmp", unique("bwrap")));
    std::fs::write(&tmp, content).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
fn find_real_working_bwrap() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let candidate = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("bwrap"))
            .find(|path| {
                std::fs::metadata(path)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
    })?;
    let ok = std::process::Command::new(&candidate)
        .args([
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--die-with-parent",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--",
            "/bin/sh",
            "-c",
            "",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    ok.then_some(candidate)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_probe_platform(
    bin: &std::path::Path,
    home: &std::path::Path,
    switches: Switches,
) -> HostPlatform {
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = home.to_path_buf();
    facts.env = env(&[
        ("PATH", bin.to_str().unwrap()),
        ("HOME", home.to_str().unwrap()),
    ]);
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(switches)));
    testing::platform_with(facts)
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn missing_bwrap_degrades_visibly_and_refuses_under_strict() {
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(unique("dim-bwrap-missing"));
    let bin = base.join("bin");
    let home = base.join("home");
    let work = base.join("work");
    let outside = base.join("outside");
    for dir in [&bin, &home, &work, &outside] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let open_platform = linux_probe_platform(&bin, &home, Switches::default());
    assert!(matches!(
        open_platform.sandbox_backend(),
        SandboxBackend::Unavailable { reason } if reason.contains("bubblewrap")
    ));
    let marker = outside.join("open.txt");
    open_platform
        .spawn(
            SpawnRequest {
                task_id: "open-exec".into(),
                command: format!("printf open > '{}'", marker.display()),
                cwd: path_string(&work),
                workspace: path_string(&work),
                roots: vec![path_string(&work)],
                grants: Vec::new(),
                output_dir: path_string(&work),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let reply = open_platform
        .wait(
            WaitRequest {
                task_id: "open-exec".into(),
                timeout_ms: Some(10_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let _ = open_platform
        .settle(TaskRequest {
            task_id: "open-exec".into(),
        })
        .await;
    assert_eq!(reply.exit_code, Some(0), "{reply:?}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "open");

    let strict_platform = linux_probe_platform(
        &bin,
        &home,
        Switches {
            strict: true,
            ..Switches::default()
        },
    );
    let strict_err = strict_platform
        .spawn(
            SpawnRequest {
                task_id: "strict-exec".into(),
                command: "printf blocked".into(),
                cwd: path_string(&work),
                workspace: path_string(&work),
                roots: vec![path_string(&work)],
                grants: Vec::new(),
                output_dir: path_string(&work),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .err()
        .expect("strict mode must refuse missing bwrap");
    assert!(
        matches!(strict_err, HostPlatformError::IsolationUnavailable(ref reason) if reason.contains("bubblewrap")),
        "{strict_err:?}"
    );

    let rooted_platform =
        testing::with_strict_boundary(linux_probe_platform(&bin, &home, Switches::default()));
    let rooted_err = rooted_platform
        .spawn(
            SpawnRequest {
                task_id: "rooted-exec".into(),
                command: "printf blocked".into(),
                cwd: path_string(&work),
                workspace: path_string(&work),
                roots: vec![path_string(&work)],
                grants: Vec::new(),
                output_dir: path_string(&work),
                timeout_ms: Some(10_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: None,
            },
            never_cancelled(),
        )
        .await
        .err()
        .expect("strict-rooted server must refuse missing bwrap");
    assert!(
        matches!(rooted_err, HostPlatformError::IsolationUnavailable(ref reason) if reason.contains("bubblewrap")),
        "{rooted_err:?}"
    );

    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn failing_or_timed_out_bwrap_refuses_launch_and_reaps_probe_child() {
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(unique("dim-bwrap-failing"));
    let bin = base.join("bin");
    let home = base.join("home");
    let work = base.join("work");
    for dir in [&bin, &home, &work] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let bwrap = bin.join("bwrap");
    let args_log = base.join("probe-args.txt");
    write_executable_atomically(
        &bwrap,
        &format!(
            "#!/bin/sh\n: > '{}'\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\nexit 1\n",
            args_log.display(),
            args_log.display(),
        ),
    );

    let spawn_once = |platform: &HostPlatform, id: &str| {
        let platform = platform.clone();
        let id = id.to_owned();
        let work = work.clone();
        async move {
            platform
                .spawn(
                    SpawnRequest {
                        task_id: id,
                        command: "printf hi".into(),
                        cwd: path_string(&work),
                        workspace: path_string(&work),
                        roots: vec![path_string(&work)],
                        grants: Vec::new(),
                        output_dir: path_string(&work),
                        timeout_ms: Some(10_000),
                        confine: SpawnConfine::Settings,
                        program: None,
                        args: Vec::new(),
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: None,
                    },
                    never_cancelled(),
                )
                .await
        }
    };

    let failing_online = linux_probe_platform(&bin, &home, Switches::default());
    assert!(matches!(
        failing_online.sandbox_backend(),
        SandboxBackend::Failed { reason } if reason.contains("readiness probe failed")
    ));
    let recorded_args: Vec<String> = std::fs::read_to_string(&args_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        recorded_args,
        vec![
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--die-with-parent",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--",
            "/bin/sh",
            "-c",
            "",
        ]
    );
    let online_err = spawn_once(&failing_online, "fail-online")
        .await
        .err()
        .expect("installed-but-failing bwrap must not degrade to Open");
    assert!(
        matches!(online_err, HostPlatformError::IsolationUnavailable(ref reason) if reason.contains("readiness probe failed")),
        "{online_err:?}"
    );

    let failing_offline = linux_probe_platform(
        &bin,
        &home,
        Switches {
            sandbox: true,
            network: false,
            strict: false,
            env: Vec::new(),
        },
    );
    let offline_err = spawn_once(&failing_offline, "fail-offline")
        .await
        .err()
        .expect("installed-but-failing bwrap must not drop network=false");
    assert!(
        matches!(offline_err, HostPlatformError::IsolationUnavailable(ref reason) if reason.contains("readiness probe failed")),
        "{offline_err:?}"
    );

    let sandbox_off = linux_probe_platform(&bin, &home, Switches::unsandboxed());
    spawn_once(&sandbox_off, "disabled-ok").await.unwrap();
    let disabled_reply = sandbox_off
        .wait(
            WaitRequest {
                task_id: "disabled-ok".into(),
                timeout_ms: Some(10_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let _ = sandbox_off
        .settle(TaskRequest {
            task_id: "disabled-ok".into(),
        })
        .await;
    assert_eq!(disabled_reply.exit_code, Some(0), "{disabled_reply:?}");

    write_executable_atomically(
        &bwrap,
        "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--unshare-net\" ]; then\n    exit 1\n  fi\ndone\nexit 0\n",
    );
    assert_eq!(failing_online.sandbox_backend(), SandboxBackend::Available);
    let net_err = spawn_once(&failing_offline, "fail-unshare-net")
        .await
        .err()
        .expect("failing --unshare-net probe must refuse network=false launch");
    assert!(
        matches!(net_err, HostPlatformError::IsolationUnavailable(ref reason) if reason.contains("--unshare-net")),
        "{net_err:?}"
    );

    let child_pid_file = base.join("probe-child.pid");
    let grandchild_pid_file = base.join("probe-grandchild.pid");
    write_executable_atomically(
        &bwrap,
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nPATH=/usr/bin:/bin sleep 30 &\necho $! > '{}'\nwait\n",
            child_pid_file.display(),
            grandchild_pid_file.display(),
        ),
    );
    let started = std::time::Instant::now();
    let timed_out_backend = failing_online.sandbox_backend();
    let elapsed = started.elapsed();
    assert!(
        matches!(timed_out_backend, SandboxBackend::Failed { reason } if reason.contains("timed out")),
        "{timed_out_backend:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "probe timeout exceeded budget: {elapsed:?}"
    );
    let timeout_err = spawn_once(&failing_online, "fail-timeout")
        .await
        .err()
        .expect("timed-out bwrap probe must refuse launch");
    assert!(
        matches!(timeout_err, HostPlatformError::IsolationUnavailable(ref reason) if reason.contains("timed out")),
        "{timeout_err:?}"
    );

    let child_pid: i32 = std::fs::read_to_string(&child_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let proc_entry = PathBuf::from(format!("/proc/{child_pid}"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while alive(child_pid) || proc_entry.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed-out probe child must be killed and reaped");
    if let Ok(grandchild_text) = std::fs::read_to_string(&grandchild_pid_file)
        && let Ok(grandchild_pid) = grandchild_text.trim().parse::<i32>()
    {
        tokio::time::timeout(Duration::from_secs(2), async {
            while alive(grandchild_pid) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timed-out probe grandchild must be killed");
    }

    write_executable_atomically(&bwrap, "#!/bin/sh\nexit 0\n");
    assert_eq!(failing_online.sandbox_backend(), SandboxBackend::Available);

    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn confined_helper_honors_sandbox_backend_when_bwrap_fails_or_rejects_unshare_net() {
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(unique("dim-confined-probe-fail"));
    let write = base.join("write");
    let bin = base.join("bin");
    std::fs::create_dir_all(&write).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let bwrap = bin.join("bwrap");
    write_executable_atomically(&bwrap, "#!/bin/sh\nexit 1\n");

    let mut facts = confined_facts(switch_off());
    facts.env = env(&[("PATH", bin.to_str().unwrap())]);
    let platform = testing::platform_with(facts);
    assert!(matches!(
        platform.sandbox_backend(),
        SandboxBackend::Failed { .. }
    ));

    let output = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "echo artifact > artifact.txt".into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(15),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output.status.success());
    assert!(!output.confined);
    assert_eq!(
        std::fs::read_to_string(write.join("artifact.txt")).unwrap(),
        "artifact\n"
    );

    write_executable_atomically(
        &bwrap,
        "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"--unshare-net\" ]; then\n    exit 1\n  fi\ndone\nexit 0\n",
    );
    assert_eq!(platform.sandbox_backend(), SandboxBackend::Available);
    let output_net = confined_for_test(
        &platform,
        ConfinedSpec {
            executable: "/bin/sh".into(),
            args: vec!["-c".into(), "echo net-artifact > net-artifact.txt".into()],
            env: vec![],
        },
        Confinement {
            read: vec![],
            write: vec![write.clone()],
            timeout: Duration::from_secs(15),
            stdout_limit: 64 * 1024,
            stderr_limit: 64 * 1024,
            services: SystemServices::None,
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(output_net.status.success());
    assert!(!output_net.confined);
    assert_eq!(
        std::fs::read_to_string(write.join("net-artifact.txt")).unwrap(),
        "net-artifact\n"
    );

    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn dynamic_bwrap_install_resets_idle_persistent_shell_and_refreshes_execution_state() {
    use dim_agent_capabilities::agent_loop::execution_prompt::{SNAPSHOT_SOURCE, register_parts};
    use dim_agent_capabilities::defaults::adapters::{DefaultPrepareModelPlugin, EchoModel};
    use dim_agent_capabilities::defaults::{self, NoTools};
    use dim_agent_capabilities::history::HistoryRenderer;
    use dim_agent_capabilities::host::{
        CompactionStrategyHost, ContextModelHost, IdentityContext, ModelHost, PrepareContextHost,
        ToolHost,
    };
    use dim_agent_capabilities::shell::session::{
        CallContext, ShellCommandRequest, ShellSession, ShellSessionPlugin,
    };
    use dim_agent_capabilities::workspace_tools::background::BackgroundExecPlugin;
    use dim_agent_runtime::testing::{MinimalHost, chain_events};
    use dim_agent_runtime::{
        AgentBuilder, AgentConfig, Feature, PartRegistry, SessionConfig, wait_active,
    };
    use dim_agent_types::{EventKind, InputBlock, PermissionPolicy, PermissionPreset, ToolContent};
    use rutis::Ctx;
    use rutis::host::{BoxFuture, DynPlugin, Effect, Key, TypeKey};

    struct ExecutionStatePartsPlugin {
        parts: Key<PartRegistry>,
    }
    impl DynPlugin for ExecutionStatePartsPlugin {
        fn name(&self) -> &str {
            "ExecutionStateParts"
        }
        fn injects(&self) -> Vec<TypeKey> {
            vec![self.parts.erase()]
        }
        fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
            Box::pin(async move {
                let parts = ctx.require_at(&self.parts)?;
                register_parts(ctx, &parts)?;
                Ok(Effect::Done)
            })
        }
    }

    let Some(bash_exe) = bash() else {
        return;
    };
    let visible_temp = {
        let var_tmp = std::path::Path::new("/var/tmp");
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
        .join(unique("dim-dynamic-bwrap"));
    let bin = base.join("bin");
    let home = base.join("home");
    let work = base.join("work");
    let outside = base.join("outside");
    for dir in [&bin, &home, &work, &outside] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: bash_exe.to_string_lossy().into_owned(),
        edition: ShellEdition::Bash,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = home.clone();
    facts.env = env(&[
        ("PATH", bin.to_str().unwrap()),
        ("HOME", home.to_str().unwrap()),
    ]);
    let execution = Arc::new(ExecutionSettings::fixed(Switches::default()));
    facts.execution = Some(execution.clone());
    let platform = Arc::new(testing::with_bwrap_probe_timing(
        testing::platform_with(facts),
        Duration::from_millis(120),
        Duration::from_millis(80),
        Duration::from_millis(40),
    ));
    assert!(matches!(
        platform.sandbox_backend(),
        SandboxBackend::Unavailable { .. }
    ));

    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(ToolHost::new(Arc::new(NoTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    builder.plugin(|names| {
        Ok(Box::new(ExecutionStatePartsPlugin {
            parts: names.key()?,
        }))
    });
    builder.require_feature(
        Feature::new("ShellSession")
            .branch("BackgroundExec", |names| {
                Ok(Box::new(BackgroundExecPlugin::new(names)?))
            })
            .branch("ShellSession", |names| {
                Ok(Box::new(ShellSessionPlugin::session(names)?))
            }),
    );

    let provide_platform = platform.clone();
    let provide_execution = execution.clone();
    let host = MinimalHost::start_with(&builder, move |root, _| {
        root.provide_as::<HostPlatform>(provide_platform)?;
        root.provide_as::<ExecutionSettings>(provide_execution)?;
        Ok(())
    })
    .await
    .unwrap();
    let process: Vec<_> = host
        .loader()
        .entries()
        .into_iter()
        .filter(|row| row.instance.is_none())
        .filter_map(|row| row.view)
        .collect();
    wait_active(
        host.root(),
        &process,
        Duration::from_secs(5),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let session = host
        .create_session(
            SessionConfig {
                cwd: path_string(&work),
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::WorkspaceWrite,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();

    let wait_snapshot = |expected: &'static str| {
        let session = session.clone();
        async move {
            let marker = format!("<dim-state source=\"{SNAPSHOT_SOURCE}\">");
            let mut latest = None;
            for _ in 0..200 {
                latest = chain_events(&session, "main", ..)
                    .await
                    .unwrap()
                    .iter()
                    .rev()
                    .find_map(|event| match &event.kind {
                        EventKind::InputMessage(data) => data.blocks.iter().find_map(|block| {
                            matches!(block, InputBlock::Raw { text, .. } if text.starts_with(&marker))
                                .then(|| format!("{block:?}"))
                        }),
                        _ => None,
                    });
                if latest.as_ref().is_some_and(|text| text.contains(expected)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("expected {expected:?} in execution snapshot, latest={latest:?}");
        }
    };

    wait_snapshot("New local commands run without a sandbox").await;

    let shell = session
        .line("main")
        .unwrap()
        .service::<ShellSession>()
        .unwrap();
    let run_shell = |id: &str, command: String| {
        let shell = shell.clone();
        let id = id.to_owned();
        async move {
            shell
                .run_command(ShellCommandRequest {
                    command,
                    title: Some(id.clone()),
                    context: CallContext {
                        turn_id: format!("turn-{id}"),
                        request_id: format!("req-{id}"),
                        call_id: format!("call-{id}"),
                    },
                    timeout_ms: 15_000,
                    run_in_background: false,
                    env: None,
                    expected_cwd: None,
                })
                .await
        }
    };
    let text_of = |result: &dim_agent_types::ToolResult| match &result.content {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(dim_agent_types::ToolContentBlock::text)
            .collect::<Vec<_>>()
            .join("\n"),
    };
    let extract_pid = |text: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix("PID="))
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| panic!("missing PID= in output: {text}"))
    };

    let open_marker = outside.join("before-bwrap.txt");
    let first = run_shell(
        "before-bwrap",
        format!(
            "printf open > '{}' && printf 'PID=%s\\n' \"$$\"",
            open_marker.display()
        ),
    )
    .await
    .unwrap();
    assert_ne!(first.is_error, Some(true), "{first:?}");
    let first_text = text_of(&first);
    let pid1 = extract_pid(&first_text);
    assert_eq!(std::fs::read_to_string(&open_marker).unwrap(), "open");

    let real_bwrap = find_real_working_bwrap();
    let allow_policy = base.join("allow-bwrap");
    std::fs::write(&allow_policy, "1").unwrap();
    let bwrap_path = bin.join("bwrap");
    if let Some(real) = &real_bwrap {
        write_executable_atomically(
            &bwrap_path,
            &format!(
                "#!/bin/sh\nif [ ! -f '{}' ]; then\n  exit 1\nfi\nexec '{}' \"$@\"\n",
                allow_policy.display(),
                real.display(),
            ),
        );
    } else {
        write_executable_atomically(
            &bwrap_path,
            &format!(
                "#!/bin/sh\nif [ ! -f '{}' ]; then\n  exit 1\nfi\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--\" ]; then\n    shift\n    break\n  fi\n  shift\ndone\nDIM_BWRAP_WRAPPED=1 exec \"$@\"\n",
                allow_policy.display(),
            ),
        );
    }

    wait_snapshot("New local commands run in a sandbox").await;

    let blocked_marker = outside.join("after-bwrap.txt");
    let second = run_shell(
        "after-bwrap",
        format!(
            "printf blocked > '{}' 2>/dev/null && echo wrote=yes || echo wrote=no; printf 'PID=%s\\nWRAPPED=%s\\n' \"$$\" \"${{DIM_BWRAP_WRAPPED:-0}}\"",
            blocked_marker.display()
        ),
    )
    .await
    .unwrap();
    assert_ne!(second.is_error, Some(true), "{second:?}");
    let second_text = text_of(&second);
    assert!(
        second_text.contains("[shell was reset]"),
        "expected idle shell reset after bwrap install: {second_text}"
    );
    let pid2 = extract_pid(&second_text);
    assert_ne!(pid1, pid2, "persistent shell must restart: {second_text}");
    if real_bwrap.is_some() {
        assert!(second_text.contains("wrote=no"), "{second_text}");
        assert!(!blocked_marker.exists());
    } else {
        assert!(second_text.contains("WRAPPED=1"), "{second_text}");
    }

    let bwrap_before = std::fs::metadata(&bwrap_path).unwrap();
    std::fs::remove_file(&allow_policy).unwrap();
    wait_snapshot("New local commands are refused: the host sandbox failed its readiness check")
        .await;
    let bwrap_after = std::fs::metadata(&bwrap_path).unwrap();
    assert_eq!(
        (bwrap_before.len(), bwrap_before.modified().ok()),
        (bwrap_after.len(), bwrap_after.modified().ok())
    );
    let refused = run_shell("after-bwrap-break", "printf nope".into())
        .await
        .expect_err("broken bwrap must refuse shell reuse and launch");
    let refused_message = refused.to_string();
    assert!(
        refused_message.contains("isolation is unavailable")
            || refused_message.contains("readiness probe failed"),
        "{refused:?}"
    );

    std::fs::write(&allow_policy, "1").unwrap();
    wait_snapshot("New local commands run in a sandbox").await;

    host.close().await.unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn session_tmpdir_persists_files_sockets_and_shells_with_cross_session_isolation() {
    let Some(bash_exe) = bash() else {
        return;
    };
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(unique("dim-session-tmp"));
    let home = base.join("home");
    let work = base.join("work");
    let out = base.join("out");
    for dir in [&home, &work, &out] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let build_platform = |strict_boundary: bool| {
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: path_string(&bash_exe),
            edition: ShellEdition::Bash,
            source: ShellSource::Login,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = home.clone();
        facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches::default())));
        let platform = testing::platform_with(facts);
        if strict_boundary {
            testing::with_strict_boundary(platform)
        } else {
            platform
        }
    };

    let platform = build_platform(false);
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        std::fs::remove_dir_all(&base).unwrap();
        return;
    }

    assert!(matches!(
        platform
            .release_temp_scope(TempScopeRequest {
                temp_scope: String::new(),
            })
            .await,
        Err(HostPlatformError::Invalid(_))
    ));

    let run_scoped = |target: &HostPlatform, scope: &str, name: &str, command: String| {
        let target = target.clone();
        let scope = scope.to_owned();
        let task_id = unique(name);
        let work = work.clone();
        let out = out.clone();
        async move {
            target
                .spawn(
                    SpawnRequest {
                        task_id: task_id.clone(),
                        command,
                        cwd: path_string(&work),
                        workspace: path_string(&work),
                        roots: vec![path_string(&work)],
                        grants: Vec::new(),
                        output_dir: path_string(&out),
                        timeout_ms: Some(15_000),
                        confine: SpawnConfine::Settings,
                        program: None,
                        args: Vec::new(),
                        stdin: SpawnStdin::Null,
                        stdout: StdoutSink::Capture,
                        stderr: StderrSink::Merge,
                        env: Default::default(),
                        remove_env_prefixes: Vec::new(),
                        temp_scope: Some(scope),
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let reply = target
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: Some(15_000),
                    },
                    never_cancelled(),
                )
                .await
                .unwrap();
            let _ = target.settle(TaskRequest { task_id }).await;
            reply
        }
    };

    let scope_a = unique("session-a");
    let scope_b = unique("session-b");

    let first = run_scoped(
        &platform,
        &scope_a,
        "sess-a-cmd1",
        "set -e; printf 'alpha-secret' > \"$TMPDIR/shared.txt\"; printf 'ephemeral' > /tmp/dim-per-cmd-only.txt; printf 'TMPDIR=%s\\n' \"$TMPDIR\"".into(),
    )
    .await;
    assert_eq!(first.exit_code, Some(0), "{first:?}");
    let tmpdir_a = first
        .text
        .as_deref()
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .expect("TMPDIR printed")
        .trim()
        .to_owned();

    let server_task = unique("sess-a-sock-srv");
    let sock_server_script = r#"python3 -c '
import os, socket
sock_path = os.path.join(os.environ["TMPDIR"], "svc.sock")
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(sock_path)
s.listen(2)
with open(os.path.join(os.environ["TMPDIR"], "sock.ready"), "w") as f:
    f.write("ready")
conn, _ = s.accept()
conn.sendall(b"pong-from-session-a")
conn.close()
s.close()
'"#;
    platform
        .spawn(
            SpawnRequest {
                task_id: server_task.clone(),
                command: sock_server_script.into(),
                cwd: path_string(&work),
                workspace: path_string(&work),
                roots: vec![path_string(&work)],
                grants: Vec::new(),
                output_dir: path_string(&out),
                timeout_ms: Some(15_000),
                confine: SpawnConfine::Settings,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: Some(scope_a.clone()),
            },
            never_cancelled(),
        )
        .await
        .unwrap();

    let wait_ready = run_scoped(
        &platform,
        &scope_a,
        "sess-a-wait-sock",
        "for _ in $(seq 1 100); do [ -f \"$TMPDIR/sock.ready\" ] && exit 0; sleep 0.05; done; exit 1".into(),
    )
    .await;
    assert_eq!(wait_ready.exit_code, Some(0), "{wait_ready:?}");

    let probe_b = run_scoped(
        &platform,
        &scope_b,
        "sess-b-iso",
        format!(
            "printf 'TMPDIR=%s\\n' \"$TMPDIR\"; \
             cat '{0}/shared.txt' >/dev/null 2>&1 && echo read=open || echo read=blocked; \
             printf 'pwn' > '{0}/evil.txt' 2>/dev/null && echo write=open || echo write=blocked; \
             ls '{1}' >/dev/null 2>&1 && echo list=open || echo list=blocked; \
             python3 -c \"import socket, sys; s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); \
             \ntry:\n s.connect('{0}/svc.sock')\n print('sock=open')\nexcept OSError:\n print('sock=blocked')\nfinally:\n s.close()\"",
            tmpdir_a,
            PathBuf::from(&tmpdir_a).parent().unwrap().display()
        ),
    )
    .await;
    assert_eq!(probe_b.exit_code, Some(0), "{probe_b:?}");
    let probe_b_text = probe_b.text.as_deref().unwrap_or_default();
    let tmpdir_b = probe_b_text
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .expect("session B TMPDIR printed")
        .trim()
        .to_owned();
    assert_ne!(tmpdir_a, tmpdir_b, "sessions must have distinct TMPDIR");
    assert!(probe_b_text.contains("read=blocked"), "{probe_b_text}");
    assert!(probe_b_text.contains("write=blocked"), "{probe_b_text}");
    #[cfg(target_os = "macos")]
    assert!(probe_b_text.contains("list=blocked"), "{probe_b_text}");
    assert!(probe_b_text.contains("sock=blocked"), "{probe_b_text}");

    let second = run_scoped(
        &platform,
        &scope_a,
        "sess-a-cmd2",
        r#"set -e;
printf 'TMPDIR=%s\n' "$TMPDIR";
printf 'FILE=%s\n' "$(cat "$TMPDIR/shared.txt")";
python3 -c '
import os, socket
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
c.connect(os.path.join(os.environ["TMPDIR"], "svc.sock"))
print("SOCK=" + c.recv(64).decode())
c.close()
'
if [ -f /tmp/dim-per-cmd-only.txt ]; then echo PER_CMD_TMP=present; else echo PER_CMD_TMP=gone; fi"#
            .into(),
    )
    .await;
    assert_eq!(second.exit_code, Some(0), "{second:?}");
    let second_text = second.text.as_deref().unwrap_or_default();
    assert!(
        second_text.contains(&format!("TMPDIR={tmpdir_a}")),
        "{second_text}"
    );
    assert!(second_text.contains("FILE=alpha-secret"), "{second_text}");
    assert!(
        second_text.contains("SOCK=pong-from-session-a"),
        "{second_text}"
    );
    #[cfg(not(target_os = "macos"))]
    assert!(
        second_text.contains("PER_CMD_TMP=gone"),
        "Linux /tmp scratch must stay per-command: {second_text}"
    );
    let _ = platform
        .wait(
            WaitRequest {
                task_id: server_task.clone(),
                timeout_ms: Some(5_000),
            },
            never_cancelled(),
        )
        .await;
    let _ = platform
        .settle(TaskRequest {
            task_id: server_task,
        })
        .await;
    #[cfg(target_os = "macos")]
    let _ = std::fs::remove_file("/tmp/dim-per-cmd-only.txt");

    let shell_task = unique("sess-a-shell");
    platform
        .shell(ShellRequest {
            task_id: shell_task.clone(),
            cwd: path_string(&work),
            workspace: path_string(&work),
            roots: vec![path_string(&work)],
            grants: Vec::new(),
            output_dir: path_string(&out),
            cols: 120,
            rows: 40,
            confine: SpawnConfine::Settings,
            temp_scope: Some(scope_a.clone()),
        })
        .await
        .unwrap();
    let shell_marker = work.join("shell-checked.txt");
    platform
        .write(ShellWrite {
            task_id: shell_task.clone(),
            data: base64::engine::general_purpose::STANDARD.encode(format!(
                "test \"$TMPDIR\" = '{tmpdir_a}' && test \"$(cat \"$TMPDIR/shared.txt\")\" = 'alpha-secret' && printf 'from-shell' > \"$TMPDIR/shell.txt\" && printf ok > '{}' && exit\n",
                shell_marker.display()
            )),
            command: None,
            job: None,
        })
        .await
        .unwrap();
    let shell_reply = platform
        .wait(
            WaitRequest {
                task_id: shell_task.clone(),
                timeout_ms: Some(15_000),
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let _ = platform
        .settle(TaskRequest {
            task_id: shell_task,
        })
        .await;
    assert_eq!(
        std::fs::read_to_string(&shell_marker).ok().as_deref(),
        Some("ok"),
        "{shell_reply:?}"
    );

    let after_shell = run_scoped(
        &platform,
        &scope_a,
        "sess-a-after-shell",
        "set -e; printf 'TMPDIR=%s\\nSHARED=%s\\nSHELL=%s\\n' \"$TMPDIR\" \"$(cat \"$TMPDIR/shared.txt\")\" \"$(cat \"$TMPDIR/shell.txt\")\"".into(),
    )
    .await;
    assert_eq!(after_shell.exit_code, Some(0), "{after_shell:?}");
    let after_shell_text = after_shell.text.as_deref().unwrap_or_default();
    assert!(
        after_shell_text.contains(&format!("TMPDIR={tmpdir_a}")),
        "{after_shell_text}"
    );
    assert!(
        after_shell_text.contains("SHARED=alpha-secret"),
        "{after_shell_text}"
    );
    assert!(
        after_shell_text.contains("SHELL=from-shell"),
        "{after_shell_text}"
    );

    #[cfg(target_os = "macos")]
    {
        assert!(PathBuf::from(&tmpdir_a).is_dir());
        assert!(PathBuf::from(&tmpdir_b).is_dir());
    }
    platform
        .release_temp_scope(TempScopeRequest {
            temp_scope: scope_a.clone(),
        })
        .await
        .unwrap();
    #[cfg(target_os = "macos")]
    {
        assert!(
            !PathBuf::from(&tmpdir_a).exists(),
            "releasing session A must remove its TMPDIR"
        );
        assert!(
            PathBuf::from(&tmpdir_b).is_dir(),
            "releasing session A must spare session B's TMPDIR"
        );
    }
    platform
        .release_temp_scope(TempScopeRequest {
            temp_scope: scope_b.clone(),
        })
        .await
        .unwrap();
    #[cfg(target_os = "macos")]
    assert!(
        !PathBuf::from(&tmpdir_b).exists(),
        "releasing session B must remove its TMPDIR"
    );

    let strict_platform = build_platform(true);
    let strict_a = unique("strict-a");
    let strict_b = unique("strict-b");
    let sa1 = run_scoped(
        &strict_platform,
        &strict_a,
        "strict-a-1",
        "set -e; printf 'strict-ok' > \"$TMPDIR/s.txt\"; printf 'TMPDIR=%s\\n' \"$TMPDIR\"".into(),
    )
    .await;
    assert_eq!(sa1.exit_code, Some(0), "{sa1:?}");
    let strict_dir_a = sa1
        .text
        .as_deref()
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .expect("strict TMPDIR printed")
        .trim()
        .to_owned();
    let sa2 = run_scoped(
        &strict_platform,
        &strict_a,
        "strict-a-2",
        "set -e; printf 'TMPDIR=%s\\nVAL=%s\\n' \"$TMPDIR\" \"$(cat \"$TMPDIR/s.txt\")\"".into(),
    )
    .await;
    assert_eq!(sa2.exit_code, Some(0), "{sa2:?}");
    let sa2_text = sa2.text.as_deref().unwrap_or_default();
    assert!(
        sa2_text.contains(&format!("TMPDIR={strict_dir_a}")),
        "{sa2_text}"
    );
    assert!(sa2_text.contains("VAL=strict-ok"), "{sa2_text}");
    let sb = run_scoped(
        &strict_platform,
        &strict_b,
        "strict-b-iso",
        format!(
            "cat '{strict_dir_a}/s.txt' >/dev/null 2>&1 && echo read=open || echo read=blocked"
        ),
    )
    .await;
    assert_eq!(sb.exit_code, Some(0), "{sb:?}");
    assert!(
        sb.text
            .as_deref()
            .unwrap_or_default()
            .contains("read=blocked"),
        "{sb:?}"
    );
    strict_platform
        .release_temp_scope(TempScopeRequest {
            temp_scope: strict_a,
        })
        .await
        .unwrap();
    strict_platform
        .release_temp_scope(TempScopeRequest {
            temp_scope: strict_b,
        })
        .await
        .unwrap();

    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn session_close_cleans_up_session_tmpdir_across_exec_and_persistent_shell() {
    use dim_agent_capabilities::defaults;
    use dim_agent_capabilities::defaults::adapters::{DefaultPrepareModelPlugin, EchoModel};
    use dim_agent_capabilities::history::HistoryRenderer;
    use dim_agent_capabilities::host::{
        CompactionStrategyHost, ContextModelHost, IdentityContext, ModelHost, PrepareContextHost,
        ToolExecutionContext,
    };
    use dim_agent_capabilities::shell::session::{
        CallContext, ShellCommandRequest, ShellSession, ShellSessionPlugin,
    };
    use dim_agent_capabilities::tool_registry::{RunCall, ToolRegistry};
    use dim_agent_capabilities::workspace_tools::{self, WorkspaceToolsConfig};
    use dim_agent_runtime::testing::MinimalHost;
    use dim_agent_runtime::{AgentBuilder, AgentConfig, Feature, SessionConfig, wait_active};
    use dim_agent_types::{PermissionPolicy, PermissionPreset, ToolCall, ToolContent};

    let Some(bash_exe) = bash() else {
        return;
    };
    let base = tokio::fs::canonicalize(std::env::temp_dir())
        .await
        .unwrap()
        .join(unique("dim-session-lifecycle-tmp"));
    let home = base.join("home");
    let work = base.join("work");
    let exec_out = base.join("exec-out");
    for dir in [&home, &work, &exec_out] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: path_string(&bash_exe),
        edition: ShellEdition::Bash,
        source: ShellSource::Login,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = home.clone();
    let execution = Arc::new(ExecutionSettings::fixed(Switches::default()));
    facts.execution = Some(execution.clone());
    let platform = Arc::new(testing::platform_with(facts));
    if !matches!(platform.sandbox_backend(), SandboxBackend::Available) {
        std::fs::remove_dir_all(&base).unwrap();
        return;
    }

    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    workspace_tools::install(
        &mut builder,
        WorkspaceToolsConfig {
            output_root: exec_out.clone(),
            boundary: None,
        },
    );
    builder.require_feature(
        Feature::new("ShellSession").branch("ShellSession", |names| {
            Ok(Box::new(ShellSessionPlugin::session(names)?))
        }),
    );

    let provide_platform = platform.clone();
    let provide_execution = execution.clone();
    let host = MinimalHost::start_with(&builder, move |root, _| {
        root.provide_as::<HostPlatform>(provide_platform)?;
        root.provide_as::<ExecutionSettings>(provide_execution)?;
        Ok(())
    })
    .await
    .unwrap();
    let process: Vec<_> = host
        .loader()
        .entries()
        .into_iter()
        .filter(|row| row.instance.is_none())
        .filter_map(|row| row.view)
        .collect();
    wait_active(
        host.root(),
        &process,
        Duration::from_secs(5),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    let session_cfg = || SessionConfig {
        cwd: path_string(&work),
        tools: Some(vec!["exec".into()]),
        permission_policy: PermissionPolicy {
            preset: PermissionPreset::WorkspaceWrite,
            ..Default::default()
        },
        ..Default::default()
    };
    let session_a = host
        .create_session(session_cfg(), Default::default())
        .await
        .unwrap();
    let session_b = host
        .create_session(session_cfg(), Default::default())
        .await
        .unwrap();

    let text_of = |result: &dim_agent_types::ToolResult| match &result.content {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(dim_agent_types::ToolContentBlock::text)
            .collect::<Vec<_>>()
            .join("\n"),
    };

    let registry_a = session_a.session_service::<ToolRegistry>().unwrap();
    let declarations_a = registry_a.declarations();
    let adoption_a = registry_a
        .adopt(host.root(), declarations_a.tools, declarations_a.sources)
        .unwrap()
        .adoption;
    let exec_result = registry_a
        .run(
            RunCall {
                adoption: adoption_a,
                call: ToolCall {
                    id: "call-exec-1".into(),
                    name: "exec".into(),
                    input: serde_json::json!({
                        "command": "printf 'from-exec' > \"$TMPDIR/bridge.txt\" && printf 'TMPDIR=%s\\n' \"$TMPDIR\""
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                },
                caller: ToolExecutionContext {
                    branch_id: "main".into(),
                    turn_id: "turn-1".into(),
                    request_id: "req-1".into(),
                    env_cwd: None,
                },
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    let exec_text = text_of(&exec_result);
    let tmpdir_a = exec_text
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .unwrap_or_else(|| panic!("missing TMPDIR= in exec output: {exec_text}"))
        .trim()
        .to_owned();

    let shell_a = session_a
        .line("main")
        .unwrap()
        .service::<ShellSession>()
        .unwrap();
    let shell_a_result = shell_a
        .run_command(ShellCommandRequest {
            command: "printf 'TMPDIR=%s\\nVAL=%s\\n' \"$TMPDIR\" \"$(cat \"$TMPDIR/bridge.txt\")\""
                .into(),
            title: Some("check-shell-a".into()),
            context: CallContext {
                turn_id: "turn-2".into(),
                request_id: "req-2".into(),
                call_id: "call-2".into(),
            },
            timeout_ms: 15_000,
            run_in_background: false,
            env: None,
            expected_cwd: None,
        })
        .await
        .unwrap();
    let shell_a_text = text_of(&shell_a_result);
    assert!(
        shell_a_text.contains(&format!("TMPDIR={tmpdir_a}")),
        "persistent shell must share Session exec TMPDIR: {shell_a_text}"
    );
    assert!(shell_a_text.contains("VAL=from-exec"), "{shell_a_text}");

    let shell_b = session_b
        .line("main")
        .unwrap()
        .service::<ShellSession>()
        .unwrap();
    let shell_b_result = shell_b
        .run_command(ShellCommandRequest {
            command: format!(
                "echo \"TMPDIR=$TMPDIR\"; cat '{tmpdir_a}/bridge.txt' >/dev/null 2>&1 && echo read=open || echo read=blocked"
            ),
            title: Some("check-shell-b".into()),
            context: CallContext {
                turn_id: "turn-b".into(),
                request_id: "req-b".into(),
                call_id: "call-b".into(),
            },
            timeout_ms: 15_000,
            run_in_background: false,
            env: None,
            expected_cwd: None,
        })
        .await
        .unwrap();
    let shell_b_text = text_of(&shell_b_result);
    let tmpdir_b = shell_b_text
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .unwrap_or_else(|| panic!("missing TMPDIR= in shell B output: {shell_b_text}"))
        .trim()
        .to_owned();
    assert_ne!(tmpdir_a, tmpdir_b);
    assert!(shell_b_text.contains("read=blocked"), "{shell_b_text}");

    #[cfg(target_os = "macos")]
    {
        assert!(
            PathBuf::from(&tmpdir_a).is_dir(),
            "tmpdir_a={tmpdir_a:?} exec_text={exec_text:?}"
        );
        assert!(
            PathBuf::from(&tmpdir_b).is_dir(),
            "tmpdir_b={tmpdir_b:?} shell_b_text={shell_b_text:?}"
        );
    }

    session_a.close().await.unwrap();
    #[cfg(target_os = "macos")]
    {
        assert!(
            !PathBuf::from(&tmpdir_a).exists(),
            "closing Session A must delete its TMPDIR"
        );
        assert!(
            PathBuf::from(&tmpdir_b).is_dir(),
            "closing Session A must spare Session B's TMPDIR"
        );
    }

    session_b.close().await.unwrap();
    #[cfg(target_os = "macos")]
    assert!(
        !PathBuf::from(&tmpdir_b).exists(),
        "closing Session B must delete its TMPDIR"
    );

    host.close().await.unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn host_platform_startup_sweeps_crashed_session_tmpdir_while_sparing_live_instance() {
    const CHILD: &str = "DIM_TEST_SESSION_TMP_SWEEP_HOME";
    let Some(workspace) = std::env::var_os(CHILD) else {
        let name = unique("dim-sweep-plugin");
        let workspace = std::env::temp_dir().join(&name);
        let temporary = std::env::temp_dir().join(format!("{name}-host"));
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&temporary).unwrap();
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host_platform_flow::host_platform_startup_sweeps_crashed_session_tmpdir_while_sparing_live_instance",
                "--nocapture",
            ])
            .env(CHILD, workspace.canonicalize().unwrap())
            .env("TMPDIR", temporary.canonicalize().unwrap())
            .output()
            .await
            .unwrap();
        let _ = std::fs::remove_dir_all(&workspace);
        let _ = std::fs::remove_dir_all(&temporary);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };

    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let parent = tokio::fs::canonicalize(std::env::temp_dir()).await.unwrap();
    // SAFETY: geteuid is a thread-safe syscall with no preconditions.
    let euid = unsafe { libc::geteuid() };
    let root = parent.join(format!("dim-s-{euid}"));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();

    let dead_lock = root.join("dead0001.lock");
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&dead_lock)
        .unwrap();
    let dead_dir = root.join("dead0001").join("sess0001");
    std::fs::create_dir_all(&dead_dir).unwrap();
    std::fs::write(dead_dir.join("crashed.txt"), "stale").unwrap();

    let live_lock_path = root.join("live0001.lock");
    let live_lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&live_lock_path)
        .unwrap();
    live_lock.try_lock().unwrap();
    let live_dir = root.join("live0001").join("sess0002");
    std::fs::create_dir_all(&live_dir).unwrap();
    std::fs::write(live_dir.join("active.txt"), "alive").unwrap();

    let root_ctx = rutis::Ctx::root_with(tokio::runtime::Handle::current());
    let catalog = dim_agent_capabilities::catalog();
    let build = Default::default();
    let names = dim_agent_runtime::Names::copy(&catalog, &build);
    let _execution = root_ctx
        .provide(ExecutionSettings::fixed(Switches::default()))
        .unwrap();
    let _toolchain = root_ctx.provide(Toolchains::fixed(Vec::new())).unwrap();
    let plugin = root_ctx.plugin(
        HostPlatformPlugin::new(
            &names,
            HostPlatformConfig {
                execution: names.key().unwrap(),
                toolchain: names.key().unwrap(),
                exec_shell_file: None,
                home: Some(PathBuf::from(workspace)),
            },
        )
        .unwrap(),
    );
    (&plugin).await.unwrap();

    assert!(
        !dead_dir.exists(),
        "dead session dir must be swept on startup"
    );
    assert!(
        !dead_lock.exists(),
        "dead lock file must be swept on startup"
    );
    assert!(live_dir.is_dir(), "live locked session dir must be spared");
    assert!(live_lock_path.is_file(), "live lock file must be spared");

    drop(plugin);
    drop(live_lock);
}
