use crate::methods::RpcError;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum WorkspaceChanges {
    NotRepository,
    Repository { files: Vec<ChangedFile> },
}

#[derive(Serialize)]
pub(super) struct ChangedFile {
    path: String,
    status: ChangeStatus,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ChangeStatus {
    Added,
    Modified,
}

pub(super) async fn workspace_changes(
    cwd: &Path,
    cancel: &CancellationToken,
) -> Result<WorkspaceChanges, RpcError> {
    let failed = || RpcError::service("git_status_failed", "Could not read Git status");
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(RpcError::service("git_status_interrupted", "Git status was interrupted")),
        result = tokio::time::timeout(Duration::from_secs(5), async {
            let Some(prefix) = git_output(cwd, &["rev-parse", "--show-prefix"]).await else {
                return Ok(WorkspaceChanges::NotRepository);
            };
            let prefix = prefix.strip_suffix(b"\n").ok_or_else(failed)?;
            #[cfg(windows)]
            let prefix = prefix.strip_suffix(b"\r").unwrap_or(prefix);
            let config = git_output(cwd, &["config", "--list", "--name-only", "-z"])
                .await.ok_or_else(failed)?;
            let config = std::str::from_utf8(&config).map_err(|_| failed())?;
            let drivers = config.split('\0').filter_map(|key| {
                let (driver, setting) = key.strip_prefix("filter.")?.rsplit_once('.')?;
                matches!(setting, "clean" | "process").then_some(driver)
            }).collect::<std::collections::BTreeSet<_>>();
            let mut command = git_command(cwd);
            command.env("GIT_CONFIG_COUNT", (drivers.len() * 3).to_string());
            for (index, (driver, setting, value)) in drivers.into_iter().flat_map(|driver| [
                (driver, "clean", ""), (driver, "process", ""), (driver, "required", "false"),
            ]).enumerate() {
                command.env(format!("GIT_CONFIG_KEY_{index}"), format!("filter.{driver}.{setting}"));
                command.env(format!("GIT_CONFIG_VALUE_{index}"), value);
            }
            let output = command.args([
                "--no-optional-locks", "-c", "core.fsmonitor=false", "status",
                "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all",
                "--ignore-submodules=all", "--", ".",
            ]).output().await.map_err(|_| failed())?;
            if !output.status.success() {
                return Err(failed());
            }
            let files = output.stdout.split(|byte| *byte == 0).filter_map(|entry| {
                let [index, worktree, b' ', path @ ..] = entry else { return None };
                let state = [*index, *worktree];
                let status = if state.contains(&b'D') || state.contains(&b'U') {
                    return None;
                } else if state == *b"??" || state.contains(&b'A') {
                    ChangeStatus::Added
                } else if state.contains(&b'M') || state.contains(&b'T') {
                    ChangeStatus::Modified
                } else {
                    return None;
                };
                let path = std::str::from_utf8(path.strip_prefix(prefix)?).ok()?.to_owned();
                Some(ChangedFile { path, status })
            }).collect();
            Ok(WorkspaceChanges::Repository { files })
        }) => result.map_err(|_| failed())?,
    }
}

pub async fn repository_workspaces(workspace: &str) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(2), async {
        let cwd = tokio::fs::canonicalize(workspace).await.ok()?;
        let top = git_output(&cwd, &["rev-parse", "--show-toplevel"]).await?;
        let top = std::str::from_utf8(&top).ok()?.strip_suffix('\n')?;
        #[cfg(windows)]
        let top = top.strip_suffix('\r').unwrap_or(top);
        let top = tokio::fs::canonicalize(top).await.ok()?;
        let relative = cwd.strip_prefix(&top).ok()?;
        let list = git_output(&cwd, &["worktree", "list", "--porcelain", "-z"]).await?;
        let mut workspaces = vec![workspace.to_owned()];
        let mut entry = None;
        for field in list.split(|byte| *byte == 0) {
            if let Some(path) = field.strip_prefix(b"worktree ") {
                entry = std::str::from_utf8(path).ok().map(PathBuf::from);
            } else if field == b"bare" {
                entry = None;
            } else if field.is_empty()
                && let Some(path) = entry.take()
            {
                let root = tokio::fs::canonicalize(&path).await.unwrap_or(path);
                if root == top {
                    continue;
                }
                let path = if relative.as_os_str().is_empty() {
                    root
                } else {
                    root.join(relative)
                };
                if let Ok(path) = path.into_os_string().into_string()
                    && !workspaces.contains(&path)
                {
                    workspaces.push(path);
                }
            }
        }
        Some(workspaces)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

async fn git_output(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = git_command(cwd).args(args).output().await.ok()?;
    output.status.success().then_some(output.stdout)
}

fn git_command(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    command.current_dir(cwd).kill_on_drop(true);
    command
}
