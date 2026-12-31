use super::output::{
    EXIT_STDIO_GRACE, OUTPUT_FILE_BYTE_LIMIT, OutputSink, bounded_preview, capture_preview,
    head_bytes, pump, truncate_preview,
};
use super::{
    HostPlatform, HostPlatformError, OutputRecord, PreparedProcess, ProcessSpec, ProcessSpecError,
    ProcessStdin, ProcessTree, SandboxGrant, SpawnConfine, SpawnStdin, StderrSink, StdoutSink,
    TaskFailure, TaskKind, TaskRecord, TaskStatus, Terminal, signal_name,
};
use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex, Notify},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

const INLINE_OUTPUT_CHAR_LIMIT: usize = 30_000;

struct Capture {
    path: PathBuf,
    inline: String,
    inline_units: usize,
    preview: String,
    file: Option<tokio::fs::File>,
    file_bytes: u64,
    output_bytes: u64,
    truncated: bool,
    failure: Option<TaskFailure>,
}
impl Capture {
    async fn process(&mut self, text: &str) -> io::Result<()> {
        self.output_bytes += text.len() as u64;
        if self.file.is_none() {
            self.inline.push_str(text);
            self.inline_units += text.encode_utf16().count();
            if self.inline_units > INLINE_OUTPUT_CHAR_LIMIT {
                self.create_file().await?;
            }
            return Ok(());
        }
        self.append(text).await
    }
    async fn create_file(&mut self) -> io::Result<()> {
        if self.file.is_some() {
            return Ok(());
        }
        let initial = head_bytes(&self.inline, OUTPUT_FILE_BYTE_LIMIT as usize);
        let mut directory = tokio::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        directory.mode(0o700);
        directory
            .create(self.path.parent().expect("output file has a directory"))
            .await?;
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&self.path).await?;
        tokio::io::AsyncWriteExt::write_all(&mut file, initial.as_bytes()).await?;
        file.sync_all().await?;
        self.file_bytes = initial.len() as u64;
        if initial.len() < self.inline.len() {
            self.truncated = true;
        }
        self.file = Some(file);
        self.inline = String::new();
        self.inline_units = 0;
        Ok(())
    }
    async fn append(&mut self, text: &str) -> io::Result<()> {
        if self.truncated {
            return Ok(());
        }
        let remaining = OUTPUT_FILE_BYTE_LIMIT.saturating_sub(self.file_bytes);
        if remaining == 0 {
            self.truncated = true;
            return Ok(());
        }
        let writable = head_bytes(text, remaining as usize);
        if !writable.is_empty() {
            let file = self.file.as_mut().expect("appending needs the file");
            tokio::io::AsyncWriteExt::write_all(file, writable.as_bytes()).await?;
            self.file_bytes += writable.len() as u64;
        }
        if writable.len() < text.len() {
            self.truncated = true;
        }
        Ok(())
    }
    fn output_path(&self) -> Option<String> {
        self.file
            .as_ref()
            .map(|_| self.path.to_string_lossy().into_owned())
    }
}

pub(crate) struct Output {
    capture: Mutex<Capture>,
    failed: CancellationToken,
}
impl Output {
    async fn ensure_file(&self) -> Result<String, String> {
        let mut capture = self.capture.lock().await;
        if let Some(failure) = &capture.failure {
            return Err(failure.to_string());
        }
        match capture.create_file().await {
            Ok(()) => Ok(capture.path.to_string_lossy().into_owned()),
            Err(error) => {
                let error = error.to_string();
                capture.failure = Some(TaskFailure::OutputWriteFailed {
                    message: error.clone(),
                });
                Err(error)
            }
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputTail {
    pub text: String,
    pub total_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("Unknown execution task")]
    Unknown,
    #[error("{0}")]
    Unavailable(String),
}

pub(super) struct StartCommand<'a> {
    pub task_id: &'a str,
    pub spec: ProcessSpec,
    pub roots: &'a [PathBuf],
    pub grants: &'a [SandboxGrant],
    pub output_dir: &'a Path,
    pub timeout: Option<u64>,
    pub confine: SpawnConfine,
    pub temp_scope: Option<&'a str>,
    pub stdin: SpawnStdin,
    pub stdout: StdoutSink,
    pub stderr: StderrSink,
    pub cancelled: crate::host::CancelledFn,
}

impl HostPlatform {
    pub(super) async fn start_command(
        &self,
        request: StartCommand<'_>,
    ) -> Result<(), ProcessSpecError> {
        let StartCommand {
            task_id,
            spec,
            roots,
            grants,
            output_dir,
            timeout,
            confine,
            temp_scope,
            stdin,
            stdout,
            stderr,
            cancelled,
        } = request;
        if matches!(stdout, StdoutSink::Pipe) && matches!(stderr, StderrSink::Merge) {
            return Err(ProcessSpecError {
                code: "invalid_request",
                reason: "a piped stdout needs its stderr kept separately".into(),
            });
        }
        if let StderrSink::Tail { bytes } = stderr
            && (bytes == 0 || bytes > MAX_STDERR_TAIL_BYTES)
        {
            return Err(ProcessSpecError {
                code: "invalid_request",
                reason: format!("stderr tail bytes must be between 1 and {MAX_STDERR_TAIL_BYTES}"),
            });
        }
        if matches!(stdout, StdoutSink::Capture) {
            if tokio::fs::create_dir_all(output_dir).await.is_err() {
                return Err(ProcessSpecError {
                    code: "invalid_request",
                    reason: "output directory is not usable".into(),
                });
            }
            if std::fs::symlink_metadata(output_dir.join(format!("{task_id}.log"))).is_ok() {
                return Err(ProcessSpecError {
                    code: "task_exists",
                    reason: "Execution task already exists".into(),
                });
            }
        }
        let prepared = match confine {
            SpawnConfine::Settings => {
                self.prepare_isolated_process(
                    spec,
                    roots,
                    matches!(stdout, StdoutSink::Capture).then_some(output_dir),
                    grants,
                    temp_scope,
                )
                .await?
            }
            SpawnConfine::Unsandboxed | SpawnConfine::None => PreparedProcess::direct(spec),
        };
        tokio::select! {
            biased;
            _ = cancelled() => {
                return Err(ProcessSpecError {
                    code: "cancelled",
                    reason: "start cancelled before launch".into(),
                });
            }
            _ = std::future::ready(()) => {}
        }
        let path = output_dir.join(format!("{task_id}.log"));
        let pipe = matches!(stdout, StdoutSink::Pipe).then(PipeBuffer::new);
        let stderr_tail = match stderr {
            StderrSink::Tail { bytes } => Some(StderrTailRing::new(bytes)),
            StderrSink::Merge => None,
        };
        let output = Arc::new(Output {
            capture: Mutex::new(Capture {
                path: path.clone(),
                inline: String::new(),
                inline_units: 0,
                preview: String::new(),
                file: None,
                file_bytes: 0,
                output_bytes: 0,
                truncated: false,
                failure: None,
            }),
            failed: CancellationToken::new(),
        });
        let task = Arc::new(CommandTask {
            output: output.clone(),
            path,
            kill: CancellationToken::new(),
            stdin: Mutex::new(None),
            pipe: pipe.clone(),
            stderr_tail: stderr_tail.clone(),
        });
        let record = TaskRecord::new(task_id.to_owned(), TaskKind::Command(task.clone()));
        {
            let mut commands = self.commands.lock().unwrap();
            if self.command_shutdown.is_cancelled() {
                return Err(ProcessSpecError {
                    code: "cancelled",
                    reason: "Execution host closed".into(),
                });
            }
            if commands.contains_key(task_id) {
                return Err(ProcessSpecError {
                    code: "task_exists",
                    reason: "Execution task already exists".into(),
                });
            }
            commands.insert(task_id.to_owned(), record.clone());
        }
        let had_temporary = prepared.temporary.is_some();
        let spawned = self.spawn_prepared_tree(prepared, stdin);
        let mut tree = match spawned {
            Ok(tree) => tree,
            Err(error) => {
                if had_temporary {
                    self.invalidate_bwrap_probe_cache();
                }
                let output = task.output_record().await;
                record.finish(crate::host_platform::Terminal {
                    status: crate::host_platform::TaskStatus::Failed,
                    exit_code: None,
                    signal: None,
                    duration_ms: record.started.elapsed().as_millis() as u64,
                    failure: Some(crate::host_platform::TaskFailure::CommandFailed),
                    output,
                    note: None,
                });
                self.commands.lock().unwrap().remove(task_id);
                return Err(ProcessSpecError {
                    code: "exec_invalid_request",
                    reason: format!("Failed to spawn process: {error}"),
                });
            }
        };
        if matches!(stdin, SpawnStdin::Pipe) {
            *task.stdin.lock().await = tree.stdin();
        }
        let stop_pumps = CancellationToken::new();
        let stdout = tree.stdout();
        let stderr_pipe = tree.stderr();
        let stdout_pump = match &pipe {
            Some(pipe) => tokio::spawn(pump_pipe(stdout, pipe.clone(), stop_pumps.clone())),
            None => tokio::spawn(pump(stdout, output.clone(), stop_pumps.clone())),
        };
        let stderr_pump = match stderr_tail {
            Some(tail) => tokio::spawn(pump_tail(stderr_pipe, tail, stop_pumps.clone())),
            None => tokio::spawn(pump(stderr_pipe, output.clone(), stop_pumps.clone())),
        };
        let running = RunningCommand {
            tree,
            stop_pumps,
            stdout_pump: Some(stdout_pump),
            stderr_pump: Some(stderr_pump),
            output: output.clone(),
            pipe,
        };
        let worker = task.clone();
        let supervised = record.clone();
        let shutdown = self.command_shutdown.clone();
        record.start();
        self.command_workers.spawn(async move {
            running
                .supervise(supervised, &worker, timeout, shutdown)
                .await;
        });
        Ok(())
    }

    pub(super) fn command_task(&self, task_id: &str) -> Result<Arc<CommandTask>, CaptureError> {
        match &self.task(task_id).ok_or(CaptureError::Unknown)?.kind {
            TaskKind::Command(task) => Ok(task.clone()),
            _ => Err(CaptureError::Unknown),
        }
    }

    pub(super) async fn retain_output_by_id(&self, task_id: &str) -> Result<String, CaptureError> {
        let task = self.command_task(task_id)?;
        if task.pipe.is_some() {
            return Err(CaptureError::Unavailable(
                "task stdout is a pipe, not a capture".into(),
            ));
        }
        task.output
            .ensure_file()
            .await
            .map_err(CaptureError::Unavailable)
    }
    pub(super) async fn tail_by_id(&self, task_id: &str) -> Result<OutputTail, CaptureError> {
        let task = self.command_task(task_id)?;
        if task.pipe.is_some() {
            return Err(CaptureError::Unavailable(
                "task stdout is a pipe, not a capture".into(),
            ));
        }
        let output = &task.output;
        let capture = output.capture.lock().await;
        Ok(OutputTail {
            text: truncate_preview(&capture.preview),
            total_bytes: capture.output_bytes,
            truncated: capture.truncated,
        })
    }
}

impl OutputSink for Output {
    async fn push(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut capture = self.capture.lock().await;
        capture_preview(&mut capture.preview, text);
        if capture.failure.is_some() {
            return;
        }
        if let Err(error) = capture.process(text).await {
            capture.failure = Some(TaskFailure::OutputWriteFailed {
                message: error.to_string(),
            });
            self.failed.cancel();
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CommandExit {
    pub(crate) code: Option<i32>,
    pub(crate) signal: Option<String>,
}
impl CommandExit {
    pub(crate) fn success(&self) -> bool {
        self.signal.is_none() && self.code == Some(0)
    }
}

#[derive(Clone)]
enum Observed {
    Cancelled,
    OwnerUnloaded,
    Exited(CommandExit),
    TimedOut,
    OutputFailed,
}

#[derive(Clone)]
pub(crate) struct Settled {
    pub(crate) output_path: Option<String>,
    pub(crate) output_bytes: u64,
    pub(crate) truncated: bool,
    pub(crate) preview: String,
    pub(crate) preview_truncated: bool,
    pub(crate) inline: String,
    pub(crate) failure: Option<TaskFailure>,
}
pub(crate) struct CommandTask {
    pub(crate) output: Arc<Output>,
    pub(crate) path: PathBuf,
    pub(crate) kill: CancellationToken,
    stdin: Mutex<Option<ProcessStdin>>,
    pipe: Option<Arc<PipeBuffer>>,
    stderr_tail: Option<Arc<StderrTailRing>>,
}

impl CommandTask {
    pub(crate) fn pipe(&self) -> Option<Arc<PipeBuffer>> {
        self.pipe.clone()
    }

    pub(crate) fn stderr_tail(&self) -> Option<Arc<StderrTailRing>> {
        self.stderr_tail.clone()
    }

    pub(crate) fn output_path(&self) -> Option<&Path> {
        self.pipe.is_none().then_some(self.path.as_path())
    }
}

struct RunningCommand {
    tree: ProcessTree,
    output: Arc<Output>,
    stdout_pump: Option<JoinHandle<()>>,
    stderr_pump: Option<JoinHandle<()>>,
    stop_pumps: CancellationToken,
    pipe: Option<Arc<PipeBuffer>>,
}

impl RunningCommand {
    async fn supervise(
        mut self,
        record: Arc<TaskRecord>,
        task: &CommandTask,
        timeout: Option<u64>,
        shutdown: CancellationToken,
    ) {
        let deadline = timeout.map(|ms| record.started + Duration::from_millis(ms));
        let observed = tokio::select! {
            biased;
            status = self.tree.wait() => status
                .map(|status| {
                    let code = status.code();
                    Observed::Exited(CommandExit { code, signal: signal_name(status) })
                })
                .map_err(|error| error.to_string()),
            _ = async { tokio::time::sleep_until(deadline.expect("guarded").into()).await }, if deadline.is_some() => Ok(Observed::TimedOut),
            _ = self.output.failed.cancelled() => Ok(Observed::OutputFailed),
            _ = task.kill.cancelled() => Ok(Observed::Cancelled),
            _ = shutdown.cancelled() => Ok(Observed::OwnerUnloaded),
        };
        let termination_error = if matches!(observed, Ok(Observed::Exited(_))) {
            None
        } else {
            self.tree
                .terminate()
                .await
                .err()
                .map(|error| error.to_string())
        };
        let drain_stdout = matches!(observed, Ok(Observed::Exited(_)));
        let output = self.close(drain_stdout, &task.kill, &shutdown).await;
        drop(self);
        record.finish(command_terminal(
            &record,
            observed,
            termination_error,
            output,
            task,
        ));
    }

    async fn close(
        &mut self,
        drain_stdout: bool,
        kill: &CancellationToken,
        shutdown: &CancellationToken,
    ) -> Settled {
        let stdout = self.stdout_pump.take();
        let stderr = self.stderr_pump.take();
        if self.pipe.is_some() && drain_stdout {
            if let Some(pump) = stdout {
                self.drain_stdout(pump, kill, shutdown).await;
            }
            if let Some(pump) = stderr {
                self.drain_stderr(pump, kill, shutdown).await;
            }
        } else {
            let pumps: Vec<JoinHandle<()>> = [stdout, stderr].into_iter().flatten().collect();
            let mut drained = Box::pin(futures_util::future::join_all(pumps));
            tokio::select! {
                biased;
                _ = &mut drained => {}
                _ = kill.cancelled() => {
                    self.stop_pumps.cancel();
                    drained.await;
                }
                _ = shutdown.cancelled() => {
                    self.stop_pumps.cancel();
                    drained.await;
                }
                _ = tokio::time::sleep(EXIT_STDIO_GRACE) => {
                    self.stop_pumps.cancel();
                    drained.await;
                }
            }
        }
        if let Some(pipe) = &self.pipe {
            pipe.finish().await;
        }
        let mut capture = self.output.capture.lock().await;
        if let Some(file) = capture.file.as_mut()
            && let Err(error) = tokio::io::AsyncWriteExt::flush(file).await
            && capture.failure.is_none()
        {
            capture.failure = Some(TaskFailure::OutputWriteFailed {
                message: error.to_string(),
            });
        }
        let (preview, preview_truncated) = bounded_preview(
            &capture.preview,
            usize::try_from(capture.output_bytes).unwrap_or(usize::MAX),
        );
        Settled {
            output_path: capture.output_path(),
            output_bytes: capture.output_bytes,
            truncated: capture.truncated,
            preview,
            preview_truncated,
            inline: capture.inline.clone(),
            failure: capture.failure.clone(),
        }
    }

    async fn drain_stdout(
        &self,
        pump: JoinHandle<()>,
        kill: &CancellationToken,
        shutdown: &CancellationToken,
    ) {
        let mut pump = Box::pin(pump);
        tokio::select! {
            biased;
            _ = &mut pump => {}
            _ = kill.cancelled() => {
                self.stop_pumps.cancel();
                let _ = pump.await;
            }
            _ = shutdown.cancelled() => {
                self.stop_pumps.cancel();
                let _ = pump.await;
            }
        }
    }

    async fn drain_stderr(
        &self,
        pump: JoinHandle<()>,
        kill: &CancellationToken,
        shutdown: &CancellationToken,
    ) {
        let mut pump = Box::pin(pump);
        tokio::select! {
            biased;
            _ = &mut pump => {}
            _ = kill.cancelled() => {
                self.stop_pumps.cancel();
                let _ = pump.await;
            }
            _ = shutdown.cancelled() => {
                self.stop_pumps.cancel();
                let _ = pump.await;
            }
            _ = tokio::time::sleep(EXIT_STDIO_GRACE) => {
                self.stop_pumps.cancel();
                let _ = pump.await;
            }
        }
    }
}

fn command_terminal(
    record: &TaskRecord,
    observed: Result<Observed, String>,
    termination_error: Option<String>,
    output: Settled,
    task: &CommandTask,
) -> Terminal {
    let (mut status, exit_code, signal) = match &observed {
        Ok(Observed::Exited(exit)) => (
            if exit.signal.is_some() {
                TaskStatus::Signaled
            } else {
                TaskStatus::Exited
            },
            exit.code,
            exit.signal.clone(),
        ),
        Ok(Observed::TimedOut) => (TaskStatus::TimedOut, None, None),
        Ok(Observed::Cancelled) => (TaskStatus::Cancelled, None, None),
        Ok(Observed::OwnerUnloaded) => (TaskStatus::Cancelled, None, None),
        Ok(Observed::OutputFailed) | Err(_) => (TaskStatus::Failed, None, None),
    };
    if termination_error.is_some() || output.failure.is_some() {
        status = TaskStatus::Failed;
    }
    let failure = if matches!(observed, Ok(Observed::OwnerUnloaded)) {
        Some(TaskFailure::OwnerUnloaded)
    } else {
        match &observed {
            Err(message) if termination_error.is_none() && output.failure.is_none() => {
                Some(TaskFailure::TerminateFailed {
                    message: message.clone(),
                })
            }
            _ => termination_error
                .map(|message| TaskFailure::TerminateFailed { message })
                .or_else(|| output.failure.clone()),
        }
    };
    let output = OutputRecord {
        path: task
            .output_path()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned()),
        bytes: output.output_bytes,
        truncated: output.truncated,
        text: (task.output_path().is_some() && output.output_path.is_none())
            .then(|| output.inline.clone()),
        preview: output.preview.clone(),
        preview_truncated: output.preview_truncated,
    };
    Terminal {
        status,
        exit_code,
        signal,
        duration_ms: record.started.elapsed().as_millis() as u64,
        failure,
        output,
        note: None,
    }
}

impl CommandTask {
    pub(crate) async fn write_stdin(&self, bytes: &[u8]) -> Result<(), super::HostPlatformError> {
        let mut stdin = self.stdin.lock().await;
        let stdin = stdin.as_mut().ok_or_else(|| {
            super::HostPlatformError::Invalid("this task's stdin is not piped".into())
        })?;
        stdin
            .write_all(bytes)
            .await
            .map_err(|error| super::HostPlatformError::Io(error.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|error| super::HostPlatformError::Io(error.to_string()))
    }

    pub(crate) async fn close_stdin(&self) {
        self.stdin.lock().await.take();
    }

    pub(crate) async fn output_record(&self) -> OutputRecord {
        if self.pipe.is_some() {
            return OutputRecord::default();
        }
        let capture = self.output.capture.lock().await;
        let preview = truncate_preview(&capture.preview);
        OutputRecord {
            path: self.path.to_string_lossy().into_owned(),
            bytes: capture.output_bytes,
            truncated: capture.truncated,
            text: capture.file.is_none().then(|| capture.inline.clone()),
            preview: preview.clone(),
            preview_truncated: preview.len() < capture.preview.len(),
        }
    }

    pub(crate) async fn page(
        &self,
        cursor: u64,
        limit: usize,
    ) -> Result<super::output::OutputPage, super::output::OutputPageError> {
        use super::output::{OutputPageError, PAGE_CHAR_TRAILING_BYTES, decode_page};
        use tokio::io::AsyncSeekExt;
        if self.pipe.is_some() {
            return Err(OutputPageError::Unavailable);
        }
        let capture = self.output.capture.lock().await;
        let truncated = capture.truncated;
        let total_bytes = capture.output_bytes;
        let budget = limit + PAGE_CHAR_TRAILING_BYTES;
        if capture.file.is_none() {
            let bytes = capture.inline.as_bytes();
            let start = usize::try_from(cursor)
                .unwrap_or(usize::MAX)
                .min(bytes.len());
            let end = start.saturating_add(budget).min(bytes.len());
            let mut page = decode_page(&bytes[start..end], cursor, limit, truncated)?;
            page.total_bytes = total_bytes;
            return Ok(page);
        }
        drop(capture);
        let mut file = tokio::fs::File::open(&self.path)
            .await
            .map_err(|_| OutputPageError::Unavailable)?;
        file.seek(io::SeekFrom::Start(cursor))
            .await
            .map_err(|_| OutputPageError::Unavailable)?;
        let mut bytes = Vec::new();
        file.take(budget as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| OutputPageError::Unavailable)?;
        let mut page = decode_page(&bytes, cursor, limit, truncated)?;
        page.total_bytes = total_bytes;
        Ok(page)
    }
}

pub(crate) struct PipeBuffer {
    state: Mutex<PipeState>,
    readable: Notify,
    writable: Notify,
}

struct PipeState {
    bytes: VecDeque<u8>,
    eof: bool,
}

const PIPE_BUFFER_BYTES: usize = 1024 * 1024;

impl PipeBuffer {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PipeState {
                bytes: VecDeque::new(),
                eof: false,
            }),
            readable: Notify::new(),
            writable: Notify::new(),
        })
    }

    async fn push(&self, data: &[u8], stop: &CancellationToken) -> bool {
        let mut offset = 0;
        while offset < data.len() {
            if stop.is_cancelled() {
                return false;
            }
            let mut state = self.state.lock().await;
            let room = PIPE_BUFFER_BYTES.saturating_sub(state.bytes.len());
            if room == 0 {
                drop(state);
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return false,
                    _ = self.writable.notified() => {}
                }
                continue;
            }
            let take = room.min(data.len() - offset);
            state.bytes.extend(&data[offset..offset + take]);
            offset += take;
            drop(state);
            self.readable.notify_one();
        }
        true
    }

    async fn finish(&self) {
        self.state.lock().await.eof = true;
        self.readable.notify_one();
    }

    pub(crate) async fn read(
        &self,
        limit: usize,
        wait_ms: u64,
        cancelled: &crate::host::CancelledFn,
    ) -> Result<(Vec<u8>, bool), HostPlatformError> {
        let deadline = std::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            {
                let mut state = self.state.lock().await;
                if !state.bytes.is_empty() {
                    let take = state.bytes.len().min(limit);
                    let bytes: Vec<u8> = state.bytes.drain(..take).collect();
                    let eof = state.eof && state.bytes.is_empty();
                    drop(state);
                    self.writable.notify_one();
                    return Ok((bytes, eof));
                }
                if state.eof {
                    return Ok((Vec::new(), true));
                }
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Ok((Vec::new(), false));
            }
            tokio::select! {
                biased;
                _ = cancelled() => return Err(HostPlatformError::Cancelled),
                _ = self.readable.notified() => {}
                _ = tokio::time::sleep(remaining) => return Ok((Vec::new(), false)),
            }
        }
    }
}

pub(crate) struct StderrTailRing {
    state: Mutex<StderrTailState>,
    bytes: usize,
}

struct StderrTailState {
    data: VecDeque<u8>,
    truncated: bool,
}

const MAX_STDERR_TAIL_BYTES: usize = 1024 * 1024;

impl StderrTailRing {
    fn new(bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(StderrTailState {
                data: VecDeque::with_capacity(bytes),
                truncated: false,
            }),
            bytes,
        })
    }

    async fn push(&self, data: &[u8]) {
        let mut state = self.state.lock().await;
        if data.len() > self.bytes {
            state.data.clear();
            state.data.extend(&data[data.len() - self.bytes..]);
            state.truncated = true;
            return;
        }
        let overflow = (state.data.len() + data.len()).saturating_sub(self.bytes);
        if overflow > 0 {
            state.truncated = true;
            for _ in 0..overflow.min(state.data.len()) {
                state.data.pop_front();
            }
        }
        state.data.extend(data);
    }

    pub(crate) async fn read(&self, limit: usize) -> (Vec<u8>, bool) {
        let state = self.state.lock().await;
        let start = state.data.len().saturating_sub(limit);
        (
            state.data.iter().skip(start).copied().collect(),
            state.truncated || start > 0,
        )
    }
}

async fn pump_pipe<R: AsyncReadExt + Unpin>(
    mut pipe: R,
    buffer: Arc<PipeBuffer>,
    stop: CancellationToken,
) {
    let mut chunk = [0u8; 8192];
    loop {
        let read = tokio::select! {
            read = pipe.read(&mut chunk) => read,
            _ = stop.cancelled() => break,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                if !buffer.push(&chunk[..count], &stop).await {
                    break;
                }
            }
        }
    }
    buffer.finish().await;
}

async fn pump_tail<R: AsyncReadExt + Unpin>(
    mut pipe: R,
    tail: Arc<StderrTailRing>,
    stop: CancellationToken,
) {
    let mut chunk = [0u8; 8192];
    loop {
        let read = tokio::select! {
            read = pipe.read(&mut chunk) => read,
            _ = stop.cancelled() => break,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(count) => tail.push(&chunk[..count]).await,
        }
    }
}
