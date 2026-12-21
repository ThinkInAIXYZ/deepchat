use dim_agent_capabilities::{
    host_platform::{
        ExecShellRuntime, HostPlatform, Os, OutputEncoding, ShellEdition, ShellKind, ShellSource,
        ShellStatus,
    },
    prompt_sources::shell_guidance,
};
use std::{fs, path::PathBuf};

const WSL: &str = r"C:\Windows\System32\wsl.exe";

fn platform() -> HostPlatform {
    let mut host = HostPlatform::current(ShellStatus::Available(ExecShellRuntime {
        executable_path: WSL.into(),
        edition: ShellEdition::Wsl,
        source: ShellSource::Wsl("Ubuntu".into()),
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    host.os = Os::Windows;
    host.env = vec![
        ("PATH".into(), "original".into()),
        ("DIMCODE_NODE_BIN".into(), "/runtime/node".into()),
    ];
    host
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("dim wsl 中文 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn keeps_the_workspace_and_command_as_separate_arguments() {
    let root = TempDir::new();
    let command = r#"printf '%s' "a \$b" && pwd"#;
    let (spec, shell) = platform()
        .build_process_spec(command, &root.0)
        .await
        .unwrap();
    assert_eq!(shell.edition.name(), "wsl");
    assert_eq!(shell.edition.kind(), ShellKind::Posix);
    assert_eq!(spec.executable, PathBuf::from(WSL));
    assert_eq!(spec.cwd, root.0);
    assert_eq!(spec.args.len(), 9);
    assert_eq!(
        &spec.args[..5],
        ["--distribution", "Ubuntu", "--exec", "bash", "-lc"]
    );
    assert_eq!(spec.args[6], "bash");
    assert_eq!(spec.args[7], root.0.as_os_str());
    assert_eq!(spec.args[8], command);
}

#[tokio::test]
async fn forwards_only_terminal_overrides_in_addition_to_existing_wslenv() {
    let root = TempDir::new();
    for existing in [None, Some("CUSTOM/p:OTHER")] {
        let mut host = platform();
        if let Some(value) = existing {
            host.env.push(("WSLENV".into(), value.into()));
        }
        host.env.push(("WSL_UTF8".into(), "0".into()));
        let (spec, _) = host.build_process_spec("pwd", &root.0).await.unwrap();
        let forwarded = format!(
            "{}TERM/u:NO_COLOR/u:PAGER/u:GIT_PAGER/u:GH_PAGER/u",
            existing.map_or(String::new(), |s| format!("{s}:"))
        );
        for (key, value) in [
            ("PATH", "original"),
            ("WSL_UTF8", "1"),
            ("WSLENV", forwarded.as_str()),
            ("TERM", "dumb"),
            ("NO_COLOR", "1"),
            ("PAGER", "cat"),
            ("GIT_PAGER", "cat"),
            ("GH_PAGER", "cat"),
        ] {
            let values: Vec<_> = spec.env.iter().filter(|(k, _)| k == key).collect();
            assert_eq!(values.len(), 1, "{key}");
            assert_eq!(values[0].1, value, "{key}");
        }
    }
}

#[tokio::test]
async fn rejects_a_missing_host_directory_before_starting_wsl() {
    let root = TempDir::new();
    let error = platform()
        .build_process_spec("pwd", &root.0.join("missing"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, "cwd_not_found");
}

#[test]
fn guidance_distinguishes_shell_and_file_tool_paths() {
    let (name, guidance) = shell_guidance(ShellEdition::Wsl);
    assert_eq!(name, "wsl");
    for phrase in [
        "default WSL distribution",
        "bash",
        "translated workspace",
        "Linux paths",
        "/mnt/c/",
        "Windows paths",
        "read, write, and edit",
        ".exe",
    ] {
        assert!(guidance.contains(phrase), "missing {phrase} in {guidance}");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use dim_agent_capabilities::host_platform::{
        EXEC_SHELL_UNAVAILABLE, resolve_shell, resolve_wsl,
    };
    use std::{
        ffi::OsString,
        os::unix::fs::PermissionsExt,
        path::Path,
        process::{Command, Output},
    };

    fn executable(path: &Path, script: &str) {
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[tokio::test]
    async fn probes_only_the_explicit_system_executable() {
        let root = TempDir::new();
        let env = [("SystemRoot".into(), OsString::from(&root.0))];
        let path = root.0.join("System32/wsl.exe");
        fs::create_dir(path.parent().unwrap()).unwrap();
        executable(
            &path,
            r#"#!/bin/sh
set -eu
printf x >> "$0.calls"
[ "$WSL_UTF8" = 1 ] && [ "$#" = 4 ] && [ "$1" = --exec ] && [ "$2" = bash ] && [ "$3" = -pc ] || exit 1
WSL_DISTRO_NAME=Ubuntu exec /bin/bash --noprofile "$3" "$4"
"#,
        );
        let calls = path.with_extension("exe.calls");
        // Real Unix resolution must ignore even an explicit Windows preference.
        let config = serde_json::json!({"version": 1, "executablePath": path});
        assert!(matches!(
            resolve_shell(Ok(Some(config.to_string().into_bytes())), &env).await,
            ShellStatus::Unavailable { .. }
        ));
        assert_eq!(resolve_wsl(None, &env).await, None);
        assert_eq!(resolve_wsl(Some("/other/wsl.exe"), &env).await, None);
        assert!(!calls.exists());
        let result = resolve_wsl(path.to_str(), &env).await;
        assert_eq!(fs::read_to_string(calls).unwrap(), "x");
        assert_eq!(
            result,
            Some(ShellStatus::Available(ExecShellRuntime {
                executable_path: path,
                edition: ShellEdition::Wsl,
                source: ShellSource::Wsl("Ubuntu".into()),
                output_encoding: OutputEncoding::Utf8,
            }))
        );
    }

    #[tokio::test]
    async fn requires_a_successful_probe_and_a_nonempty_distribution_name() {
        for (output, code) in [
            ("DEEPCHAT_WSL:", 0),
            ("DEEPCHAT_WSL:   ", 0),
            ("DEEPCHAT_WSL:\nunrelated output", 0),
            ("Ubuntu", 0),
            ("error DEEPCHAT_WSL:Ubuntu", 0),
            ("DEEPCHAT_WSL:Ubuntu", 1),
        ] {
            let root = TempDir::new();
            let env = [("SystemRoot".into(), OsString::from(&root.0))];
            let path = root.0.join("System32/wsl.exe");
            fs::create_dir(path.parent().unwrap()).unwrap();
            executable(
                &path,
                &format!("#!/bin/sh\nprintf '%s' '{output}'\nexit {code}\n"),
            );
            let Some(ShellStatus::Unavailable { code, reason }) =
                resolve_wsl(path.to_str(), &env).await
            else {
                panic!("unexpectedly accepted {output:?}");
            };
            assert_eq!(code, EXEC_SHELL_UNAVAILABLE);
            assert!(reason.contains("wsl --install") && reason.contains("bash"));
            assert!(reason.contains("choose a Windows shell"));
        }
    }

    async fn run_bash(root: &Path, target: Option<&Path>, command: &str) -> Output {
        executable(
            &root.join("wslpath"),
            r#"#!/bin/sh
[ "$#" = 3 ] && [ "$1" = -u ] && [ "$2" = -- ] && [ "$3" = "$SOURCE" ] && [ -n "$TARGET" ] || exit 1
printf '%s\n' "$TARGET"
"#,
        );
        let (mut spec, _) = platform().build_process_spec(command, root).await.unwrap();
        // Unix CI has no WSL. Map only the system executable to the fixture.
        spec.args[5] = spec.args[5]
            .to_str()
            .unwrap()
            .replace("/bin/wslpath", r#""$HOME/wslpath""#)
            .into();
        Command::new("/bin/bash")
            .args(&spec.args[4..])
            .current_dir(&spec.cwd)
            .env_clear()
            .env(
                "PATH",
                std::env::join_paths([root, Path::new("/usr/bin"), Path::new("/bin")]).unwrap(),
            )
            .env("SOURCE", root)
            .env("HOME", root)
            .env("TARGET", target.unwrap_or(Path::new("")))
            .env("MARKER", root.join("ran"))
            .output()
            .unwrap()
    }

    async fn assert_refused(root: &Path, target: Option<&Path>) {
        let output = run_bash(root, target, r#": > "$MARKER""#).await;
        assert!(!root.join("ran").exists());
        assert_eq!(output.status.code(), Some(125));
        assert!(String::from_utf8_lossy(&output.stderr).contains(
            "DeepChat: WSL cannot enter this workspace. The command was not run. Open a local workspace or choose a Windows shell."
        ));
    }

    #[tokio::test]
    async fn leaves_network_share_translation_to_the_wrapper() {
        let root = TempDir::new();
        // A double slash hits the Windows share check but resolves locally on Linux.
        let share = PathBuf::from(format!("/{}", root.0.display()));
        let (spec, _) = platform().build_process_spec("pwd", &share).await.unwrap();
        assert_eq!(spec.args[7], share.as_os_str());
    }

    #[tokio::test]
    async fn never_runs_the_command_when_translation_fails() {
        let root = TempDir::new();
        assert_refused(&root.0, None).await;
    }

    #[tokio::test]
    async fn never_runs_the_command_when_cd_fails() {
        let root = TempDir::new();
        assert_refused(&root.0, Some(&root.0.join("missing"))).await;
    }

    #[tokio::test]
    async fn a_profile_cd_function_cannot_redirect_workspace_entry() {
        let root = TempDir::new();
        let target = root.0.join("workspace");
        fs::create_dir(&target).unwrap();
        fs::write(root.0.join(".bash_profile"), r#"cd() { builtin cd "$1"; }"#).unwrap();
        let output = run_bash(&root.0, Some(&target), "type -t cd && pwd").await;
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("function\n{}\n", target.display())
        );
        assert_refused(&root.0, Some(&root.0.join("missing"))).await;
    }

    #[tokio::test]
    async fn a_login_profile_cannot_redirect_wslpath() {
        let root = TempDir::new();
        let target = root.0.join("workspace");
        fs::create_dir(&target).unwrap();
        let bin = root.0.join("bin");
        fs::create_dir(&bin).unwrap();
        executable(&bin.join("wslpath"), "#!/bin/sh\necho \"$HOME\"\n");
        fs::write(
            root.0.join(".bash_profile"),
            r#"export PATH="$HOME/bin:$PATH"
wslpath() { echo "$HOME"; }"#,
        )
        .unwrap();
        let output = run_bash(
            &root.0,
            Some(&target),
            "type -t wslpath && type -P wslpath && pwd",
        )
        .await;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "function\n{}/wslpath\n{}\n",
                bin.display(),
                target.display()
            )
        );
        assert_refused(&root.0, None).await;
    }

    #[tokio::test]
    async fn works_in_the_translated_directory_with_spaces_and_unicode() {
        let root = TempDir::new();
        let target = root.0.join("Linux 工作区");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("known.txt"), "found").unwrap();
        let output = run_bash(&root.0, Some(&target), "pwd && cat known.txt").await;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\nfound", target.display())
        );
    }

    #[tokio::test]
    async fn preserves_shell_text_and_exit_status_without_wrapper_variables() {
        let root = TempDir::new();
        let command = r#"printf '<%s><%s><%s>\n' "${1+set}" "${2+set}" "${__d+set}"
printf '%s\n' 'a "$b" \c' "d 'e' \$f"
cat <<'END'
$literal "quotes" 'single' \path
END
exit 37"#;
        let output = run_bash(&root.0, Some(&root.0), command).await;
        assert_eq!(output.status.code(), Some(37), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "<><><>\na \"$b\" \\c\nd 'e' $f\n$literal \"quotes\" 'single' \\path\n"
        );
    }
}
