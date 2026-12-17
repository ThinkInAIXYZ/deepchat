// WSL can silently fall back to the Linux home directory with --cd. Convert
// and enter the workspace in the same bash that evaluates the command.
// WSL init always links /bin/wslpath. Call it directly so login profile
// functions and PATH cannot redirect workspace translation.
const WSL_SCRIPT: &str = r#"__d=$(builtin command /bin/wslpath -u -- "$1") && builtin cd -- "$__d" || { printf 'DeepChat: WSL cannot enter this workspace. The command was not run. Open a local workspace or choose a Windows shell.\n' >&2; exit 125; }
unset __d
eval "set --
$2""#;

fn wsl_executable(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    let root = Path::new(env_var(env, "SystemRoot")?);
    root.is_absolute()
        .then(|| root.join("System32").join("wsl.exe"))
}

/// Only an explicit selection may start the default distribution. Listing
/// shells needs just the system executable, even when WSL is already selected.
pub async fn resolve_wsl(
    explicit: Option<&str>,
    env: &[(OsString, OsString)],
) -> Option<ShellStatus> {
    let selected = Path::new(explicit?);
    let executable_path = wsl_executable(env)?;
    if !paths_equal(selected, &executable_path) {
        return None;
    }
    let mut probe = tokio::process::Command::new(&executable_path);
    probe
        .args([
            "--exec",
            "bash",
            // Read WSL_DISTRO_NAME before login profiles or BASH_ENV can override it.
            "-pc",
            r#"printf 'DEEPCHAT_WSL:%s' "$WSL_DISTRO_NAME""#,
        ])
        .env("WSL_UTF8", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    probe.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    // Starting a stopped VM can exceed the usual 1.5 second shell probe.
    let result = tokio::time::timeout(std::time::Duration::from_secs(20), probe.output()).await;
    if let Ok(Ok(output)) = result
        && output.status.success()
        && let Ok(stdout) = std::str::from_utf8(&output.stdout)
        && let Some(distro) = stdout.trim_end().strip_prefix("DEEPCHAT_WSL:")
        && !distro.is_empty()
        && !distro.contains(['\r', '\n'])
    {
        return Some(ShellStatus::Available(ExecShellRuntime {
            executable_path,
            edition: ShellEdition::Wsl,
            source: ShellSource::Wsl(distro.into()),
            output_encoding: OutputEncoding::Utf8,
        }));
    }
    Some(ShellStatus::Unavailable {
        code: EXEC_SHELL_UNAVAILABLE,
        reason: "The default WSL distribution is unavailable or has no bash. Install one with `wsl --install`, or choose a Windows shell.".into(),
    })
}

fn wsl_process_spec(
    shell: &ExecShellRuntime,
    cwd: &Path,
    command: &str,
    mut env: Vec<(OsString, OsString)>,
) -> Result<ProcessSpec, ProcessSpecError> {
    let ShellSource::Wsl(distribution) = &shell.source else {
        return Err(ProcessSpecError {
            code: EXEC_SHELL_UNAVAILABLE,
            reason: "Missing WSL distribution".into(),
        });
    };
    let mut forwarded = env_var(&env, "WSLENV").unwrap_or_default().to_owned();
    if !forwarded.is_empty() {
        forwarded.push(":");
    }
    forwarded.push("TERM/u:NO_COLOR/u:PAGER/u:GIT_PAGER/u:GH_PAGER/u");
    env.retain(|(key, _)| {
        !key.eq_ignore_ascii_case("WSLENV") && !key.eq_ignore_ascii_case("WSL_UTF8")
    });
    env.push(("WSLENV".into(), forwarded));
    env.push(("WSL_UTF8".into(), "1".into()));
    Ok(ProcessSpec {
        executable: shell.executable_path.clone(),
        args: vec![
            "--distribution".into(),
            distribution.into(),
            "--exec".into(),
            "bash".into(),
            "-lc".into(),
            WSL_SCRIPT.into(),
            "bash".into(),
            cwd.into(),
            command.into(),
        ],
        cwd: cwd.to_owned(),
        env,
    })
}
