#![cfg(windows)]

use dim_agent_capabilities::host_platform::{
    ShellEdition, ShellSource, ShellStatus, resolve_shell,
};
use std::{path::Path, process::Command};

#[tokio::test]
async fn explicit_git_bash_does_not_require_discovery() {
    // Use Git for Windows itself, but give discovery no PATH or installation roots.
    let output = Command::new("git").arg("--exec-path").output().unwrap();
    assert!(output.status.success());
    let exec_path = String::from_utf8(output.stdout).unwrap();
    let root = Path::new(exec_path.trim())
        .ancestors()
        .find(|path| path.join("cmd/git.exe").is_file())
        .expect("Git for Windows root");
    assert!(matches!(
        resolve_shell(Ok(None), &[]).await,
        ShellStatus::Unavailable { .. }
    ));
    for relative in ["bin/bash.exe", "usr/bin/bash.exe"] {
        let path = root.join(relative);
        let config = serde_json::json!({"version": 1, "executablePath": path});
        let status = resolve_shell(Ok(Some(config.to_string().into_bytes())), &[]).await;
        let ShellStatus::Available(shell) = status else {
            panic!("{status:?}");
        };
        assert_eq!(shell.edition, ShellEdition::GitBash);
        assert_eq!(shell.source, ShellSource::Explicit);
        assert_eq!(shell.executable_path, path);
    }
    for relative in ["bin/sh.exe", "missing/bash.exe", "cmd/git.exe"] {
        let config = serde_json::json!({"version": 1, "executablePath": root.join(relative)});
        assert!(matches!(
            resolve_shell(Ok(Some(config.to_string().into_bytes())), &[]).await,
            ShellStatus::Unavailable { .. }
        ));
    }
}
