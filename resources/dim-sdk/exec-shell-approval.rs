// Approval and the exec handler run in one future. Scope the chosen runtime to
// that invocation, including when an approval waits or a sibling call runs.
tokio::task_local! {
    pub(crate) static EXEC_CALL_SHELL: std::cell::OnceCell<ExecShellRuntime>;
}

/// Bind the runtime identified by the permission advisor to this exec call.
pub fn bind_exec_shell(shell: ExecShellRuntime) {
    let _ = EXEC_CALL_SHELL.try_with(|slot| slot.set(shell));
}

impl HostPlatform {
    async fn process_shell(&self) -> ShellStatus {
        if let Ok(Some(shell)) = EXEC_CALL_SHELL.try_with(|slot| slot.get().cloned()) {
            return ShellStatus::Available(shell);
        }
        self.exec_shell().await
    }
}
