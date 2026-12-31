use super::*;

#[cfg(unix)]
pub type ProcessStdout = ChildStdout;
#[cfg(unix)]
pub type ProcessStderr = ChildStderr;
#[cfg(unix)]
pub(crate) type ProcessStdin = ChildStdin;

#[cfg(windows)]
pub(super) enum WindowsPipeRead {
    Stdout(ChildStdout),
    Stderr(ChildStderr),
    File(tokio::fs::File),
    Duplex(tokio::io::DuplexStream),
}

#[cfg(windows)]
impl AsyncRead for WindowsPipeRead {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Stdout(pipe) => std::pin::Pin::new(pipe).poll_read(cx, buf),
            Self::Stderr(pipe) => std::pin::Pin::new(pipe).poll_read(cx, buf),
            Self::File(file) => std::pin::Pin::new(file).poll_read(cx, buf),
            Self::Duplex(stream) => std::pin::Pin::new(stream).poll_read(cx, buf),
        }
    }
}

#[cfg(windows)]
pub struct ProcessStdout(WindowsPipeRead);

#[cfg(windows)]
impl ProcessStdout {
    pub(crate) fn from_duplex(stream: tokio::io::DuplexStream) -> Self {
        Self(WindowsPipeRead::Duplex(stream))
    }
}

#[cfg(windows)]
impl AsyncRead for ProcessStdout {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

#[cfg(windows)]
pub struct ProcessStderr(WindowsPipeRead);

#[cfg(windows)]
impl ProcessStderr {
    pub(crate) fn from_duplex(stream: tokio::io::DuplexStream) -> Self {
        Self(WindowsPipeRead::Duplex(stream))
    }
}

#[cfg(windows)]
impl AsyncRead for ProcessStderr {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

#[cfg(windows)]
pub(crate) enum ProcessStdin {
    Tokio(ChildStdin),
    File(tokio::fs::File),
    Duplex(tokio::io::DuplexStream),
}

#[cfg(windows)]
impl tokio::io::AsyncWrite for ProcessStdin {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tokio(pipe) => std::pin::Pin::new(pipe).poll_write(cx, buf),
            Self::File(file) => std::pin::Pin::new(file).poll_write(cx, buf),
            Self::Duplex(stream) => std::pin::Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tokio(pipe) => std::pin::Pin::new(pipe).poll_flush(cx),
            Self::File(file) => std::pin::Pin::new(file).poll_flush(cx),
            Self::Duplex(stream) => std::pin::Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tokio(pipe) => std::pin::Pin::new(pipe).poll_shutdown(cx),
            Self::File(file) => std::pin::Pin::new(file).poll_shutdown(cx),
            Self::Duplex(stream) => std::pin::Pin::new(stream).poll_shutdown(cx),
        }
    }
}

#[cfg(windows)]
pub(super) enum WindowsProcess {
    Tokio {
        child: Child,
        job: native::Job,
    },
    Sandboxed {
        process: windows_sandbox::SandboxedProcess,
        job: native::Job,
    },
    Mxc(windows_sandbox::mxc::MxcPipeChild),
}

pub struct ProcessTree {
    #[cfg(unix)]
    pub(super) child: Child,
    #[cfg(windows)]
    pub(super) child: WindowsProcess,
    #[cfg(unix)]
    pub(super) pid: u32,
    pub(super) reaped: bool,
    pub(super) terminating: bool,
    pub(super) terminated: bool,
    pub(super) temporary: Option<SandboxTemporary>,
}
impl ProcessTree {
    pub fn spawn(mut command: tokio::process::Command) -> io::Result<Self> {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        native::spawn(command)
    }

    #[cfg(windows)]
    pub(crate) fn from_windows_sandboxed(
        sandboxed: windows_sandbox::SandboxedProcess,
        job: native::Job,
    ) -> Self {
        Self {
            child: WindowsProcess::Sandboxed {
                process: sandboxed,
                job,
            },
            reaped: false,
            terminating: false,
            terminated: false,
            temporary: None,
        }
    }

    #[cfg(windows)]
    pub(crate) fn from_windows_mxc(child: windows_sandbox::mxc::MxcPipeChild) -> Self {
        Self {
            child: WindowsProcess::Mxc(child),
            reaped: false,
            terminating: false,
            terminated: false,
            temporary: None,
        }
    }

    pub(crate) fn hold(&mut self, temporary: Option<SandboxTemporary>) {
        self.temporary = temporary;
    }
    pub fn stdout(&mut self) -> ProcessStdout {
        #[cfg(unix)]
        {
            self.child.stdout.take().expect("stdout is taken once")
        }
        #[cfg(windows)]
        match &mut self.child {
            WindowsProcess::Tokio { child, .. } => ProcessStdout(WindowsPipeRead::Stdout(
                child.stdout.take().expect("stdout is taken once"),
            )),
            WindowsProcess::Sandboxed { process, .. } => {
                ProcessStdout(WindowsPipeRead::File(process.take_stdout()))
            }
            WindowsProcess::Mxc(child) => child.stdout(),
        }
    }
    pub fn stderr(&mut self) -> ProcessStderr {
        #[cfg(unix)]
        {
            self.child.stderr.take().expect("stderr is taken once")
        }
        #[cfg(windows)]
        match &mut self.child {
            WindowsProcess::Tokio { child, .. } => ProcessStderr(WindowsPipeRead::Stderr(
                child.stderr.take().expect("stderr is taken once"),
            )),
            WindowsProcess::Sandboxed { process, .. } => {
                ProcessStderr(WindowsPipeRead::File(process.take_stderr()))
            }
            WindowsProcess::Mxc(child) => child.stderr(),
        }
    }
    pub(crate) fn stdin(&mut self) -> Option<ProcessStdin> {
        #[cfg(unix)]
        {
            self.child.stdin.take()
        }
        #[cfg(windows)]
        match &mut self.child {
            WindowsProcess::Tokio { child, .. } => child.stdin.take().map(ProcessStdin::Tokio),
            WindowsProcess::Sandboxed { process, .. } => {
                process.take_stdin().map(ProcessStdin::File)
            }
            WindowsProcess::Mxc(child) => child.stdin(),
        }
    }
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        let status = self.child.wait().await?;
        #[cfg(windows)]
        let status = match &mut self.child {
            WindowsProcess::Tokio { child, .. } => child.wait().await?,
            WindowsProcess::Sandboxed { process, .. } => process.wait().await?,
            WindowsProcess::Mxc(child) => child.wait().await?,
        };
        self.reaped = true;
        Ok(status)
    }
    pub async fn terminate(&mut self) -> io::Result<()> {
        if !self.terminated {
            self.terminating = true;
            native::terminate(self).await?;
            self.terminated = true;
        }
        Ok(())
    }
    fn released(&self) -> bool {
        self.reaped && !self.terminating
    }
}

#[cfg(unix)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        if !self.terminated && !self.released() {
            native::kill_tree(self.pid);
        }
    }
}
#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        if self.released() {
            match &self.child {
                WindowsProcess::Tokio { job, .. } | WindowsProcess::Sandboxed { job, .. } => {
                    job.keep_processes();
                }
                WindowsProcess::Mxc(_) => {}
            }
        }
    }
}
