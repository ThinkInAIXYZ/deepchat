use super::*;

#[derive(Debug, Clone, Copy)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

#[cfg(all(feature = "pty", windows))]
pub(super) enum WindowsPty {
    Native(windows_sandbox::mxc::NativeConPty),
    Sandboxed(windows_sandbox::SandboxedConPty),
}

#[cfg(feature = "pty")]
pub struct PtyProcessTree {
    #[cfg(unix)]
    pub(super) child: Box<dyn portable_pty::Child + Send>,
    #[cfg(unix)]
    pub(super) master: Box<dyn portable_pty::MasterPty + Send>,
    #[cfg(windows)]
    pub(super) pty: WindowsPty,
    pub(super) reader: Option<Box<dyn std::io::Read + Send>>,
    pub(super) writer: Box<dyn std::io::Write + Send>,
    #[cfg(unix)]
    pub(super) pid: u32,
    #[cfg(windows)]
    pub(super) job: native::Job,
    pub(super) terminating: bool,
    pub(super) terminated: bool,
    pub(super) reaped: bool,
    pub(super) temporary: Option<SandboxTemporary>,
}

#[cfg(feature = "pty")]
impl PtyProcessTree {
    #[cfg(windows)]
    pub(crate) fn from_windows_sandboxed(
        conpty: windows_sandbox::SandboxedConPty,
        reader: Box<dyn std::io::Read + Send>,
        writer: Box<dyn std::io::Write + Send>,
        job: native::Job,
    ) -> Self {
        Self {
            pty: WindowsPty::Sandboxed(conpty),
            reader: Some(reader),
            writer,
            job,
            terminating: false,
            terminated: false,
            reaped: false,
            temporary: None,
        }
    }

    #[cfg(windows)]
    pub(crate) fn from_windows_native(
        conpty: windows_sandbox::mxc::NativeConPty,
        reader: Box<dyn std::io::Read + Send>,
        writer: Box<dyn std::io::Write + Send>,
        job: native::Job,
    ) -> Self {
        Self {
            pty: WindowsPty::Native(conpty),
            reader: Some(reader),
            writer,
            job,
            terminating: false,
            terminated: false,
            reaped: false,
            temporary: None,
        }
    }

    pub(crate) fn hold(&mut self, temporary: Option<SandboxTemporary>) {
        self.temporary = temporary;
    }
    pub(crate) fn job_pid(&self, reported: u32) -> io::Result<u32> {
        if reported == 0 || (cfg!(unix) && reported > i32::MAX as u32) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid job pid",
            ));
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(reported)
        }
        #[cfg(target_os = "linux")]
        {
            let foreground = self
                .master
                .process_group_leader()
                .ok_or_else(|| io::Error::other("PTY foreground identity was not reported"))?;
            let namespace = std::fs::read_link(format!("/proc/{foreground}/ns/pid"))?;
            let owner = std::fs::read_to_string(format!("/proc/{foreground}/status"))?;
            let session = owner
                .lines()
                .find_map(|line| line.strip_prefix("NSsid:"))
                .and_then(|ids| ids.split_whitespace().next())
                .ok_or_else(|| io::Error::other("PTY session identity was not reported"))?;
            let expected = reported.to_string();
            for entry in std::fs::read_dir("/proc")?.flatten() {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|pid| pid.parse::<u32>().ok())
                else {
                    continue;
                };
                if std::fs::read_link(entry.path().join("ns/pid"))
                    .ok()
                    .as_ref()
                    != Some(&namespace)
                {
                    continue;
                }
                let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
                    continue;
                };
                if status
                    .lines()
                    .find_map(|line| line.strip_prefix("NSsid:"))
                    .and_then(|ids| ids.split_whitespace().next())
                    != Some(session)
                {
                    continue;
                }
                let Some(ids) = status.lines().find_map(|line| line.strip_prefix("NSpid:")) else {
                    continue;
                };
                let mut ids = ids.split_whitespace();
                if ids.next_back() == Some(expected.as_str()) {
                    return Ok(pid);
                }
            }
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Job is not present in this PTY session",
            ))
        }
    }

    pub fn take_reader(&mut self) -> Box<dyn std::io::Read + Send> {
        self.reader.take().expect("pty reader already taken")
    }
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)
    }
    pub fn resize(&self, size: PtySize) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.master
                .resize(portable_pty::PtySize {
                    rows: size.rows,
                    cols: size.cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(io::Error::other)
        }
        #[cfg(windows)]
        match &self.pty {
            WindowsPty::Native(conpty) => conpty.resize(size),
            WindowsPty::Sandboxed(conpty) => conpty.resize(size),
        }
    }
    pub fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
        #[cfg(unix)]
        let result = self.child.wait();
        #[cfg(windows)]
        let result = match &mut self.pty {
            WindowsPty::Native(conpty) => conpty.wait(),
            WindowsPty::Sandboxed(conpty) => conpty.wait(),
        };
        result.inspect(|_| {
            self.reaped = true;
        })
    }
    pub fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
        #[cfg(unix)]
        let result = self.child.try_wait();
        #[cfg(windows)]
        let result = match &mut self.pty {
            WindowsPty::Native(conpty) => conpty.try_wait(),
            WindowsPty::Sandboxed(conpty) => conpty.try_wait(),
        };
        result.inspect(|status| {
            if status.is_some() {
                self.reaped = true;
            }
        })
    }
    pub async fn terminate(&mut self) -> io::Result<()> {
        if !self.terminated {
            self.terminating = true;
            #[cfg(unix)]
            {
                let foreground = self.kill_foreground_group();
                native::kill_tree(self.pid);
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
                while tokio::time::Instant::now() < deadline {
                    match self.try_wait()? {
                        Some(_) => break,
                        None => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                    }
                }
                if let Some(leader) = foreground {
                    let _ = wait_group_gone(leader).await;
                }
            }
            #[cfg(windows)]
            {
                self.job.terminate(1)?;
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
                while tokio::time::Instant::now() < deadline {
                    if self.job.active_processes()? == 0 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                if let WindowsPty::Native(conpty) = &self.pty {
                    conpty.close();
                }
            }
            self.terminated = true;
        }
        Ok(())
    }
    pub(crate) fn kill_foreground_group(&self) -> Option<u32> {
        #[cfg(unix)]
        {
            let leader = self.master.process_group_leader()?;
            if leader as u32 == self.pid {
                return None;
            }
            // SAFETY: plain syscall on the addressed group.
            unsafe { libc::kill(-leader, libc::SIGKILL) };
            Some(leader as u32)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
    fn released(&self) -> bool {
        self.reaped && !self.terminating
    }
}

#[cfg(all(feature = "pty", unix))]
impl Drop for PtyProcessTree {
    fn drop(&mut self) {
        if !self.terminated && !self.released() {
            self.kill_foreground_group();
            native::kill_tree(self.pid);
        }
    }
}
#[cfg(all(feature = "pty", windows))]
impl Drop for PtyProcessTree {
    fn drop(&mut self) {
        if self.released() {
            self.job.keep_processes();
        }
    }
}

#[cfg(not(feature = "pty"))]
pub struct PtyProcessTree;

#[cfg(not(feature = "pty"))]
impl PtyProcessTree {
    pub fn write(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PTY support requires the `pty` feature",
        ))
    }
    pub fn resize(&self, _: PtySize) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PTY support requires the `pty` feature",
        ))
    }
    #[cfg(test)]
    pub(crate) fn job_pid(&self, _: u32) -> io::Result<u32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PTY support requires the `pty` feature",
        ))
    }
    pub(crate) fn kill_foreground_group(&self) -> Option<u32> {
        None
    }
}

#[cfg(unix)]
pub(super) async fn wait_group_gone(leader: u32) -> bool {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        // SAFETY: signal 0 only probes the addressed group.
        if unsafe { libc::kill(-(leader as libc::pid_t), 0) } != 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

pub(super) async fn observe_job_release(
    record: Arc<TaskRecord>,
    job: Arc<shell::ShellJob>,
    pid: u32,
    shutdown: CancellationToken,
    tree: Option<Vec<u32>>,
) {
    loop {
        if record.is_terminal() {
            return;
        }
        if job_released(pid, tree.as_deref()).await {
            record.finish(Terminal {
                status: TaskStatus::Cancelled,
                exit_code: None,
                signal: None,
                duration_ms: record.started.elapsed().as_millis() as u64,
                failure: Some(TaskFailure::TerminateFailed {
                    message: "job release was not confirmed at stop; it ended later".into(),
                }),
                output: job.output_record().0,
                note: None,
            });
            return;
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_millis(200)) => {}
        }
    }
}

pub async fn kill_job(pid: u32, tree: Option<Vec<u32>>) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = tree;
        native::kill_tree(pid);
        wait_job_exit(pid).await
    }
    #[cfg(windows)]
    {
        native::terminate_tree(pid)?;
        let Some(tree) = tree else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "job tree could not be enumerated",
            ));
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tree.iter().copied().any(native::process_alive) {
            if tokio::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "job processes are still alive",
                ));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
}

pub(crate) fn job_tree(pid: u32) -> Option<Vec<u32>> {
    #[cfg(unix)]
    {
        let _ = pid;
        None
    }
    #[cfg(windows)]
    {
        native::tree_pids(pid)
    }
}

pub(super) async fn job_released(pid: u32, tree: Option<&[u32]>) -> bool {
    #[cfg(unix)]
    {
        let _ = tree;
        wait_job_exit(pid).await.is_ok()
    }
    #[cfg(windows)]
    {
        let _ = pid;
        tree.is_some_and(|tree| tree.iter().copied().all(|pid| !native::process_alive(pid)))
    }
}

#[cfg(unix)]
pub(super) async fn wait_job_exit(pid: u32) -> io::Result<()> {
    let group = -(pid as libc::pid_t);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        // SAFETY: signal 0 only probes the addressed group.
        if unsafe { libc::kill(group, 0) } != 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "job processes are still alive",
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}
