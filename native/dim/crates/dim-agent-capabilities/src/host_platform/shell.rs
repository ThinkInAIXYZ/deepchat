use super::output::Decoder;
use super::output::bounded_preview;
#[cfg(any(feature = "pty", test))]
use super::output::{head_bytes, tail_bytes};
use super::{ExecShellRuntime, HostPlatform, ProcessSpecError, PtyProcessTree, PtySize};
#[cfg(feature = "pty")]
use super::{ProcessSpec, ShellEdition, ShellStatus, TaskKind, TaskRecord, job_tree, kill_job};
#[cfg(all(not(feature = "pty"), test))]
use super::{ShellEdition, TaskKind, TaskRecord};
use crate::host_platform::output::{OutputPageError, PAGE_CHAR_TRAILING_BYTES, decode_page};
#[cfg(feature = "pty")]
use std::io::{Read, Write};
#[cfg(any(feature = "pty", test))]
use std::sync::LazyLock;
#[cfg(feature = "pty")]
use std::time::Duration;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{Mutex as AsyncMutex, watch};
use tokio_util::sync::CancellationToken;

#[cfg(feature = "pty")]
const RETAINED_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct Capture {
    text: String,
    total: u64,
}

pub(crate) struct ShellTask {
    pty: AsyncMutex<Option<PtyProcessTree>>,
    capture: Mutex<Capture>,
    active_command: Mutex<Option<Weak<super::TaskRecord>>>,
    children: Mutex<Vec<Weak<super::TaskRecord>>>,
    kill: CancellationToken,
    path: PathBuf,
    edition: super::ShellEdition,
}

pub(crate) struct ShellCommand {
    pub(crate) shell: Arc<ShellTask>,
    #[cfg_attr(
        not(any(feature = "pty", test)),
        allow(
            dead_code,
            reason = "shell markers are only parsed when PTY support is enabled"
        )
    )]
    start_marker: String,
    #[cfg_attr(
        not(any(feature = "pty", test)),
        allow(
            dead_code,
            reason = "shell markers are only parsed when PTY support is enabled"
        )
    )]
    end_marker: String,
    path: PathBuf,
    state: Mutex<ShellCommandState>,
}

struct ShellCommandState {
    #[cfg(any(feature = "pty", test))]
    started: bool,
    #[cfg(any(feature = "pty", test))]
    code: Option<String>,
    output: String,
    bytes: u64,
    omitted: usize,
    tail: String,
    #[cfg(any(feature = "pty", test))]
    file: Option<std::fs::File>,
}

impl ShellCommand {
    pub(crate) fn new(
        shell: Arc<ShellTask>,
        start_marker: String,
        end_marker: String,
        path: PathBuf,
    ) -> Self {
        let _ = (&start_marker, &end_marker);
        Self {
            shell,
            start_marker,
            end_marker,
            path,
            state: Mutex::new(ShellCommandState {
                #[cfg(any(feature = "pty", test))]
                started: false,
                #[cfg(any(feature = "pty", test))]
                code: None,
                output: String::new(),
                bytes: 0,
                omitted: 0,
                tail: String::new(),
                #[cfg(any(feature = "pty", test))]
                file: None,
            }),
        }
    }

    #[cfg(any(feature = "pty", test))]
    fn feed(&self, line: &str) -> Option<String> {
        let mut state = self.state.lock().unwrap();
        let mut rest = line;
        if !state.started {
            let position = rest.find(&self.start_marker)?;
            state.started = true;
            rest = &rest[position + self.start_marker.len()..];
        }
        if state.file.is_none() {
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Ok(file) = options.open(&self.path) {
                state.file = Some(file);
            }
        }
        let Some(position) = rest.find(&self.end_marker) else {
            if last_full_marker(rest).is_some() {
                return None;
            }
            append_command_output(
                &mut state,
                &crate::host_platform::output::regularize_output(rest.as_bytes()),
            );
            return None;
        };
        append_command_output(
            &mut state,
            &crate::host_platform::output::regularize_output(&rest.as_bytes()[..position]),
        );
        let code = foreground_code(&rest[position + self.end_marker.len()..]);
        state.code = Some(code.clone());
        Some(code)
    }

    pub(crate) fn output_path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn output_record(&self) -> super::OutputRecord {
        let state = self.state.lock().unwrap();
        super::OutputRecord {
            path: self.path.to_string_lossy().into_owned(),
            bytes: state.bytes,
            truncated: state.omitted > 0,
            text: None,
            preview: state.tail.clone(),
            preview_truncated: state.omitted > 0,
        }
    }

    pub(crate) fn tail(&self) -> crate::host_platform::command::OutputTail {
        let state = self.state.lock().unwrap();
        crate::host_platform::command::OutputTail {
            text: state.tail.clone(),
            total_bytes: state.bytes,
            truncated: state.omitted > 0,
        }
    }

    pub(crate) fn page(
        &self,
        cursor: u64,
        limit: usize,
    ) -> Result<super::OutputPageReply, OutputPageError> {
        let state = self.state.lock().unwrap();
        let bytes = state.output.as_bytes();
        let start = (cursor as usize).min(bytes.len());
        let end = (start + limit + PAGE_CHAR_TRAILING_BYTES).min(bytes.len());
        let page = decode_page(&bytes[start..end], cursor, limit, state.omitted > 0)?;
        Ok(super::OutputPageReply {
            text: page.text,
            bytes: page.bytes,
            total_bytes: state.bytes,
            next_cursor: page.next_cursor,
            truncated: state.omitted > 0,
            retained_from: 0,
            reset: None,
        })
    }
}

#[cfg(any(feature = "pty", test))]
fn append_command_output(state: &mut ShellCommandState, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(file) = state.file.as_mut() {
        use std::io::Write;
        let _ = file.write_all(text.as_bytes());
    }
    state.bytes += text.len() as u64;
    state.tail.push_str(text);
    if state.tail.len() > 16_000 {
        state.tail = tail_bytes(&state.tail, 16_000).to_owned();
    }
    let room = (64 * 1024usize).saturating_sub(state.output.len());
    if text.len() <= room {
        state.output.push_str(text);
    } else {
        let kept = head_bytes(text, room);
        state.output.push_str(kept);
        state.omitted += text.len() - kept.len();
    }
}

pub(crate) struct ShellJob {
    #[cfg_attr(
        not(any(feature = "pty", test)),
        allow(
            dead_code,
            reason = "shell job tracking reads shell only when PTY support is enabled"
        )
    )]
    pub(crate) shell: Weak<ShellTask>,
    pub(crate) pid: watch::Sender<Option<u32>>,
    pub(crate) end_marker: String,
    pub(crate) output_path: PathBuf,
    pub(crate) completion: Option<(PathBuf, PathBuf)>,
}

impl ShellJob {
    pub(crate) fn output_record(&self) -> (super::OutputRecord, Option<super::TaskFailure>) {
        use std::io::{Read, Seek, SeekFrom};
        let bytes = std::fs::metadata(&self.output_path)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let (text, failure) = std::fs::File::open(&self.output_path).map_or_else(
            |error| {
                (
                    String::new(),
                    Some(super::TaskFailure::JobUnavailable {
                        message: error.to_string(),
                    }),
                )
            },
            |mut file| {
                let window = 64 * 1024;
                if bytes > window {
                    let _ = file.seek(SeekFrom::End(-(window as i64)));
                }
                let mut tail = Vec::new();
                let read = file.read_to_end(&mut tail);
                let mut decoder = Decoder::default();
                let mut text = decoder.write(&tail);
                text.push_str(&decoder.end());
                let failure = read.err().map(|error| super::TaskFailure::JobUnavailable {
                    message: error.to_string(),
                });
                (text, failure)
            },
        );
        let (preview, preview_truncated) = bounded_preview(&text, bytes as usize);
        (
            super::OutputRecord {
                path: self.output_path.to_string_lossy().into_owned(),
                bytes,
                truncated: false,
                text: None,
                preview,
                preview_truncated,
            },
            failure,
        )
    }
}

#[cfg(any(feature = "pty", test))]
const VT_PAD: &str = r"(?:\s|\x1b\[[0-?]*[ -/]*[JKXhlm]|\x1b\][^\x07\x1b\r\n]*(?:\x07|\x1b\\))*";

#[cfg(any(feature = "pty", test))]
fn foreground_code(tail: &str) -> String {
    static ZERO: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(&format!(r"\A{VT_PAD}0{VT_PAD}\z")).unwrap());
    let code = tail.trim();
    if code.contains('\x1b') && ZERO.is_match(code) {
        return "0".to_owned();
    }
    code.to_owned()
}

#[cfg(any(feature = "pty", test))]
fn parse_shell_job(line: &str) -> Option<(String, u32)> {
    let (prefix, tail) = last_full_marker(line)?;
    if prefix != "__DIM_END_" {
        return None;
    }
    let mut parts = tail.split_whitespace();
    if let Ok(pid) = parts.next()?.parse()
        && let Some(task_id) = parts.next()
        && !task_id.contains(char::is_control)
    {
        return Some((task_id.to_owned(), pid));
    }
    static REPORT: LazyLock<regex::Regex> = LazyLock::new(|| {
        let end = r"(?:\z|\x1b\[[0-9;]*[A-Hdf])";
        regex::Regex::new(&format!(
            r"\A{VT_PAD}([0-9]+){VT_PAD}\s+{VT_PAD}([^\s\p{{Cc}}]+){VT_PAD}{end}"
        ))
        .unwrap()
    });
    let fields = REPORT.captures(tail)?;
    Some((fields[2].to_owned(), fields[1].parse().ok()?))
}

#[cfg(any(feature = "pty", test))]
fn last_full_marker(line: &str) -> Option<(&'static str, &str)> {
    let mut found: Option<(usize, (&'static str, &str))> = None;
    for (prefix, position) in [
        ("__DIM_START_", line.rfind("__DIM_START_")),
        ("__DIM_END_", line.rfind("__DIM_END_")),
    ] {
        let Some(position) = position else {
            continue;
        };
        if found.is_some_and(|(other, _)| other > position) {
            continue;
        }
        let rest = &line[position + prefix.len()..];
        let Some((first, rest)) = rest.split_once('_') else {
            continue;
        };
        let Some((second, tail)) = rest.split_once("__") else {
            continue;
        };
        if first.len() == 8
            && second.len() == 8
            && first.bytes().all(|byte| byte.is_ascii_hexdigit())
            && second.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            found = Some((position, (prefix, tail)));
        }
    }
    found.map(|(_, marker)| marker)
}

#[cfg(feature = "pty")]
#[derive(Default)]
struct OutputFilter {
    decoder: Decoder,
}

#[cfg(feature = "pty")]
impl OutputFilter {
    fn new() -> Self {
        Self {
            decoder: Decoder::default(),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> (String, String) {
        let raw = self.decoder.write(bytes);
        let display = crate::host_platform::output::regularize_output(raw.as_bytes());
        (raw, display)
    }

    fn finish(&mut self) -> (String, String) {
        let raw = self.decoder.end();
        let display = crate::host_platform::output::regularize_output(raw.as_bytes());
        (raw, display)
    }
}

#[cfg(feature = "pty")]
#[derive(Default)]
struct LineSplitter {
    pending: String,
    finished: bool,
}

#[cfg(feature = "pty")]
impl LineSplitter {
    fn push(&mut self, chunk: &str) -> Vec<String> {
        self.pending.push_str(chunk);
        let mut lines = Vec::new();
        while let Some(newline) = self.pending.find('\n') {
            lines.push(self.pending.drain(..=newline).collect());
        }
        if self.pending.len() > 64 * 1024 {
            lines.push(std::mem::take(&mut self.pending));
        }
        lines
    }

    fn finish(&mut self) -> Option<String> {
        if self.finished {
            return None;
        }
        self.finished = true;
        (!self.pending.is_empty()).then(|| std::mem::take(&mut self.pending))
    }
}

#[cfg(any(feature = "pty", test))]
fn classify_line(
    line: &str,
    pump: &Arc<ShellTask>,
    jobs: &Arc<Mutex<std::collections::HashMap<String, Arc<TaskRecord>>>>,
) {
    let active = pump.active_command.lock().unwrap().clone();
    if let Some(record) = active.and_then(|weak| weak.upgrade())
        && let TaskKind::ShellCommand(command) = &record.kind
        && let Some(code) = command.feed(line)
    {
        record.finish(shell_command_terminal(&record, command, code));
        pump.clear_active(&record);
    }
    if let Some((task_id, reported)) = parse_shell_job(line) {
        let pid = pump
            .pty
            .blocking_lock()
            .as_ref()
            .and_then(|pty| pty.job_pid(reported).ok());
        if let Some(pid) = pid {
            let jobs = jobs.lock().unwrap();
            if let Some(record) = jobs.get(&task_id)
                && let TaskKind::Job(job) = &record.kind
                && job
                    .shell
                    .upgrade()
                    .is_some_and(|shell| Arc::ptr_eq(&shell, pump))
            {
                job.pid.send_replace(Some(pid));
            }
        }
    }
    {
        let jobs = jobs.lock().unwrap();
        for record in jobs.values() {
            if record.is_terminal() {
                continue;
            }
            let TaskKind::Job(job) = &record.kind else {
                continue;
            };
            if !job
                .shell
                .upgrade()
                .is_some_and(|shell| Arc::ptr_eq(&shell, pump))
            {
                continue;
            }
            if line.contains(&job.end_marker) {
                let code = last_full_marker(line)
                    .map(|(_, tail)| tail.trim().to_owned())
                    .filter(|code| !code.is_empty());
                record.finish(job_terminal(record, job, code.as_deref()));
            }
        }
    }
}

impl HostPlatform {
    #[cfg(not(feature = "pty"))]
    #[allow(
        clippy::too_many_arguments,
        reason = "matches the PTY-enabled start_shell signature"
    )]
    pub(super) async fn start_shell(
        &self,
        _id: &str,
        _cwd: &Path,
        _roots: &[PathBuf],
        _grants: &[super::SandboxGrant],
        _directory: &Path,
        _confine: super::SpawnConfine,
        _temp_scope: Option<&str>,
        _size: PtySize,
    ) -> Result<(Arc<ShellTask>, ExecShellRuntime), ProcessSpecError> {
        Err(ProcessSpecError {
            code: "pty_disabled",
            reason: "interactive shell requires the `pty` feature".into(),
        })
    }

    #[cfg(feature = "pty")]
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit shell launch inputs avoid a single-use parameter struct"
    )]
    pub(super) async fn start_shell(
        &self,
        id: &str,
        cwd: &Path,
        roots: &[PathBuf],
        grants: &[super::SandboxGrant],
        directory: &Path,
        confine: super::SpawnConfine,
        temp_scope: Option<&str>,
        size: PtySize,
    ) -> Result<(Arc<ShellTask>, ExecShellRuntime), ProcessSpecError> {
        if !tokio::fs::metadata(cwd)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            return Err(ProcessSpecError {
                code: "cwd_not_found",
                reason: format!("Working directory not found: {}", cwd.display()),
            });
        }
        let runtime = match self.persistent_shell().await {
            ShellStatus::Available(shell) => shell,
            ShellStatus::Unavailable { code, reason } => {
                return Err(ProcessSpecError { code, reason });
            }
        };
        let args: &[&str] = match runtime.edition {
            ShellEdition::Pwsh | ShellEdition::WindowsPowershell => {
                &["-NoLogo", "-NoProfile", "-NoExit"]
            }
            _ => &["-i"],
        };
        let policy_storage;
        let env_policy = match confine {
            super::SpawnConfine::Settings | super::SpawnConfine::Unsandboxed => {
                policy_storage = self.execution_settings().await?;
                super::EnvPolicy::Allowlist(&policy_storage.env)
            }
            super::SpawnConfine::None => super::EnvPolicy::Inherit,
        };
        let mut env = super::build_env_with_policy(self, env_policy);
        let runtime_entries =
            super::runtime_path_entries(&self.env, runtime.edition == ShellEdition::GitBash);
        let toolchain: Vec<PathBuf> = self
            .installed_toolchains()
            .into_iter()
            .map(|toolchain| toolchain.bin)
            .collect();
        if !runtime_entries.is_empty() || !toolchain.is_empty() {
            let windows = self.os == super::Os::Windows;
            match env
                .iter_mut()
                .find(|(key, _)| super::env_name_eq(key, "PATH"))
            {
                Some((_, value)) => {
                    let additions =
                        super::new_path_entries(&runtime_entries, value, &toolchain, windows);
                    let updated = super::compose_path(&runtime_entries, value, &additions, windows);
                    *value = updated;
                }
                None => {
                    let updated = super::compose_path(
                        &runtime_entries,
                        std::ffi::OsStr::new(""),
                        &toolchain,
                        windows,
                    );
                    env.push(("PATH".into(), updated));
                }
            }
        }
        let spec = ProcessSpec {
            executable: PathBuf::from(&runtime.executable_path),
            args: args.iter().map(|s| (*s).into()).collect(),
            cwd: cwd.into(),
            env,
        };
        let prepared = match confine {
            super::SpawnConfine::Settings => {
                self.prepare_isolated_process(spec, roots, Some(directory), grants, temp_scope)
                    .await?
            }
            super::SpawnConfine::Unsandboxed | super::SpawnConfine::None => {
                super::PreparedProcess::direct(spec)
            }
        };
        let (shell, record, mut file) = {
            let mut commands = self.commands.lock().unwrap();
            if self.command_shutdown.is_cancelled() {
                return Err(ProcessSpecError {
                    code: "cancelled",
                    reason: "Execution host closed".into(),
                });
            }
            if commands.contains_key(id) {
                return Err(ProcessSpecError {
                    code: "task_exists",
                    reason: "Execution task already exists".into(),
                });
            }
            std::fs::create_dir_all(directory).map_err(|error| ProcessSpecError {
                code: "io",
                reason: error.to_string(),
            })?;
            let path = directory.join(format!("{id}.log"));
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&path).map_err(|error| ProcessSpecError {
                code: if error.kind() == io::ErrorKind::AlreadyExists {
                    "task_exists"
                } else {
                    "io"
                },
                reason: error.to_string(),
            })?;
            let shell = Arc::new(ShellTask {
                pty: AsyncMutex::new(None),
                capture: Mutex::default(),
                active_command: Mutex::new(None),
                children: Mutex::new(Vec::new()),
                kill: CancellationToken::new(),
                path,
                edition: runtime.edition,
            });
            let record = TaskRecord::new(id.to_owned(), TaskKind::Shell(shell.clone()));
            commands.insert(id.to_owned(), record.clone());
            (shell, record, file)
        };
        let had_temporary = prepared.temporary.is_some();
        let mut pty = match self.spawn_prepared_pty(prepared, size) {
            Ok(pty) => pty,
            Err(error) => {
                if had_temporary {
                    self.invalidate_bwrap_probe_cache();
                }
                let _ = std::fs::remove_file(&shell.path);
                self.commands.lock().unwrap().remove(id);
                return Err(ProcessSpecError {
                    code: "failed",
                    reason: error.to_string(),
                });
            }
        };
        let mut reader = pty.take_reader();
        *shell.pty.lock().await = Some(pty);
        record.start();
        let jobs = self.commands.clone();
        let shell_record = record.clone();
        let pump = Arc::downgrade(&shell);
        let (drained, reader_finished) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            let mut filter = OutputFilter::new();
            let mut written = 0usize;
            let mut splitter = LineSplitter::default();
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                let Some(pump) = pump.upgrade() else {
                    break;
                };
                let (raw, chunk) = filter.push(&bytes[..n]);
                for line in splitter.push(&raw) {
                    classify_line(&line, &pump, &jobs);
                }
                let mut capture = pump.capture.lock().unwrap();
                if shell_record.is_terminal() {
                    break;
                }
                capture.total += chunk.len() as u64;
                capture.text.push_str(&chunk);
                if capture.text.len() > RETAINED_BYTES {
                    let dropped =
                        capture.text.len() - tail_bytes(&capture.text, RETAINED_BYTES).len();
                    capture.text.drain(..dropped);
                }
                let room = (crate::host_platform::output::OUTPUT_FILE_BYTE_LIMIT as usize)
                    .saturating_sub(written);
                if room > 0 {
                    let take = chunk.len().min(room);
                    if file.write_all(&chunk.as_bytes()[..take]).is_ok() {
                        written += take;
                    }
                }
                drop(capture);
            }
            let (raw_tail, tail) = filter.finish();
            if !raw_tail.is_empty() {
                for line in splitter.push(&raw_tail) {
                    if let Some(pump) = pump.upgrade() {
                        classify_line(&line, &pump, &jobs);
                    }
                }
            }
            if !tail.is_empty()
                && let Some(pump) = pump.upgrade()
            {
                let mut capture = pump.capture.lock().unwrap();
                capture.total += tail.len() as u64;
                capture.text.push_str(&tail);
                if capture.text.len() > RETAINED_BYTES {
                    let dropped =
                        capture.text.len() - tail_bytes(&capture.text, RETAINED_BYTES).len();
                    capture.text.drain(..dropped);
                }
                let room = (crate::host_platform::output::OUTPUT_FILE_BYTE_LIMIT as usize)
                    .saturating_sub(written);
                if room > 0 {
                    let take = tail.len().min(room);
                    let _ = file.write_all(&tail.as_bytes()[..take]);
                }
                drop(capture);
            }
            if let Some(pump) = pump.upgrade()
                && let Some(line) = splitter.finish()
            {
                classify_line(&line, &pump, &jobs);
            }
            let _ = drained.send(());
        });
        let worker = shell.clone();
        let worker_record = record.clone();
        let shutdown = self.command_shutdown.clone();
        self.command_workers.spawn(async move {
            let mut poll = tokio::time::interval(Duration::from_millis(100));
            let (exit, status, error) = loop {
                let stop = tokio::select! {
                    biased;
                    _=poll.tick()=>None,
                    _=worker.kill.cancelled()=>Some("cancelled"),
                    _=shutdown.cancelled()=>Some("unloaded"),
                };
                let mut guard = worker.pty.lock().await;
                let tree = guard.as_mut().expect("shell worker owns the process");
                if let Some(status) = stop {
                    match tree.terminate().await {
                        Ok(()) => break (None, status, None),
                        Err(e) => break (None, "failed", Some(e.to_string())),
                    }
                }
                match tree.try_wait() {
                    Ok(Some(exit)) => {
                        let status = if exit.signal().is_some() {
                            "signaled"
                        } else {
                            "exited"
                        };
                        break (Some(exit), status, None);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = tree.terminate().await;
                        break (None, "failed", Some(e.to_string()));
                    }
                }
            };
            worker.pty.lock().await.take();
            let _ = tokio::time::timeout(
                crate::host_platform::output::EXIT_STDIO_GRACE,
                reader_finished,
            )
            .await;
            for child in worker.children_list() {
                if child.is_terminal() {
                    continue;
                }
                let pid = match &child.kind {
                    TaskKind::Job(job) => *job.pid.borrow(),
                    _ => None,
                };
                if let Some(pid) = pid {
                    let _ = kill_job(pid, job_tree(pid)).await;
                }
            }
            let terminal =
                shell_terminal(&worker_record, worker.output_record(), exit, status, error);
            worker_record.finish(terminal);
        });
        Ok((shell, runtime))
    }
}

impl ShellTask {
    pub(crate) fn output_path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn pwsh(&self) -> bool {
        matches!(
            self.edition,
            super::ShellEdition::Pwsh | super::ShellEdition::WindowsPowershell
        )
    }

    pub(crate) fn reserve_active_command(&self, command: &Arc<super::TaskRecord>) -> bool {
        let mut active = self.active_command.lock().unwrap();
        if active
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|current| !current.is_terminal())
        {
            return false;
        }
        *active = Some(Arc::downgrade(command));
        true
    }

    pub(crate) fn set_active_command(&self, command: Option<Arc<super::TaskRecord>>) {
        *self.active_command.lock().unwrap() = command.map(|command| Arc::downgrade(&command));
    }

    pub(crate) fn is_active(&self, record: &Arc<super::TaskRecord>) -> bool {
        self.active_command
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|current| Arc::ptr_eq(&current, record))
    }

    pub(crate) fn clear_active(&self, record: &super::TaskRecord) {
        let mut active = self.active_command.lock().unwrap();
        if active
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|current| std::ptr::eq(Arc::as_ptr(&current), record))
        {
            *active = None;
        }
    }

    pub(crate) fn add_child(&self, record: &Arc<super::TaskRecord>) {
        self.children.lock().unwrap().push(Arc::downgrade(record));
    }

    pub(crate) fn children_list(&self) -> Vec<Arc<super::TaskRecord>> {
        self.children
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }

    pub(crate) fn sweep(&self, shell_terminal: Option<Arc<super::Terminal>>) {
        let failure = match &shell_terminal {
            Some(terminal)
                if matches!(&terminal.failure, Some(super::TaskFailure::OwnerUnloaded)) =>
            {
                super::TaskFailure::OwnerUnloaded
            }
            Some(terminal) if terminal.status == super::TaskStatus::Cancelled => {
                super::TaskFailure::ShellReset
            }
            _ => super::TaskFailure::ShellExited,
        };
        let note = shell_terminal
            .as_ref()
            .map(
                |terminal| match (terminal.signal.as_deref(), terminal.exit_code) {
                    (Some(signal), _) => format!("[shell killed by signal: {signal}]"),
                    (_, Some(code)) => format!("[shell exited: code {code}]"),
                    _ => "[shell exited]".to_owned(),
                },
            )
            .unwrap_or_else(|| "[shell exited]".to_owned());
        for record in self.children_list() {
            if record.is_terminal() {
                continue;
            }
            let output = match &record.kind {
                super::TaskKind::ShellCommand(command) => command.output_record(),
                super::TaskKind::Job(job) => {
                    if let Some(pid) = *job.pid.borrow() {
                        super::native::kill_tree(pid);
                    }
                    job.output_record().0
                }
                _ => super::OutputRecord::default(),
            };
            record.finish(super::Terminal {
                status: super::TaskStatus::Failed,
                exit_code: None,
                signal: None,
                duration_ms: record.started.elapsed().as_millis() as u64,
                failure: Some(failure.clone()),
                output,
                note: Some(note.clone()),
            });
        }
        self.active_command.lock().unwrap().take();
    }

    pub(crate) fn terminate(&self) {
        self.kill.cancel();
    }

    pub(crate) async fn kill_foreground_group(&self) -> bool {
        let leader = {
            let pty = self.pty.lock().await;
            pty.as_ref().and_then(|pty| pty.kill_foreground_group())
        };
        #[cfg(unix)]
        if let Some(leader) = leader {
            return super::wait_group_gone(leader).await;
        }
        let _ = leader;
        true
    }

    pub(crate) fn output_record(&self) -> super::OutputRecord {
        let capture = self.capture.lock().unwrap();
        let (preview, preview_truncated) = bounded_preview(&capture.text, capture.total as usize);
        super::OutputRecord {
            path: self.path.to_string_lossy().into_owned(),
            bytes: capture.total,
            truncated: capture.total > capture.text.len() as u64,
            text: None,
            preview,
            preview_truncated,
        }
    }

    pub(crate) async fn write(&self, data: &[u8]) -> io::Result<()> {
        self.pty
            .lock()
            .await
            .as_mut()
            .ok_or_else(|| io::Error::other("Shell is not running"))?
            .write(data)
    }
    pub(crate) async fn resize(&self, size: PtySize) -> io::Result<()> {
        self.pty
            .lock()
            .await
            .as_ref()
            .ok_or_else(|| io::Error::other("Shell is not running"))?
            .resize(size)
    }
    pub(crate) fn page(
        &self,
        cursor: Option<u64>,
        limit: usize,
    ) -> Result<super::OutputPageReply, OutputPageError> {
        let capture = self.capture.lock().unwrap();
        let first = capture.total - capture.text.len() as u64;
        let cursor = cursor.unwrap_or(first);
        if cursor < first {
            return Ok(super::OutputPageReply {
                text: String::new(),
                bytes: 0,
                total_bytes: capture.total,
                next_cursor: None,
                truncated: true,
                retained_from: first,
                reset: Some(true),
            });
        }
        let start = (cursor - first).min(capture.text.len() as u64) as usize;
        let end = (start + limit + PAGE_CHAR_TRAILING_BYTES).min(capture.text.len());
        let page = decode_page(
            &capture.text.as_bytes()[start..end],
            cursor,
            limit,
            first != 0,
        )?;
        Ok(super::OutputPageReply {
            text: page.text,
            bytes: page.bytes,
            total_bytes: capture.total,
            next_cursor: page.next_cursor,
            truncated: page.truncated,
            retained_from: first,
            reset: None,
        })
    }
    pub(crate) fn tail(&self) -> crate::host_platform::command::OutputTail {
        let capture = self.capture.lock().unwrap();
        let (text, truncated) = bounded_preview(&capture.text, capture.total as usize);
        crate::host_platform::command::OutputTail {
            text,
            total_bytes: capture.total,
            truncated,
        }
    }
}

#[cfg(any(feature = "pty", test))]
fn shell_command_terminal(
    record: &super::TaskRecord,
    command: &ShellCommand,
    code: String,
) -> super::Terminal {
    let (status, failure) = match code.as_str() {
        "0" => (super::TaskStatus::Exited, None),
        "failed" => (
            super::TaskStatus::Failed,
            Some(super::TaskFailure::CommandFailed),
        ),
        other => match other.parse::<i32>() {
            Ok(_) => (
                super::TaskStatus::Failed,
                Some(super::TaskFailure::CommandFailed),
            ),
            Err(_) => (
                super::TaskStatus::Failed,
                Some(super::TaskFailure::UnknownExit),
            ),
        },
    };
    super::Terminal {
        status,
        exit_code: code.parse().ok(),
        signal: None,
        duration_ms: record.started.elapsed().as_millis() as u64,
        failure,
        output: command.output_record(),
        note: None,
    }
}

pub(crate) fn completion_code(text: &str, marker: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.split_once(marker)
            .map(|(_, rest)| rest.trim().to_owned())
            .filter(|rest| !rest.is_empty())
    })
}

pub(crate) fn job_completion_terminal(
    record: &super::TaskRecord,
    job: &ShellJob,
    code: &str,
) -> super::Terminal {
    let (output, read_failure) = job.output_record();
    let (status, exit_code, failure) = match code {
        "failed" => (
            super::TaskStatus::Failed,
            None,
            Some(super::TaskFailure::CommandFailed),
        ),
        "unknown" => (
            super::TaskStatus::Failed,
            None,
            Some(super::TaskFailure::UnknownExit),
        ),
        code => match code.parse::<i32>() {
            Ok(0) => (super::TaskStatus::Exited, Some(0), None),
            Ok(code) => (
                super::TaskStatus::Failed,
                Some(code),
                Some(super::TaskFailure::CommandFailed),
            ),
            Err(_) => (
                super::TaskStatus::Failed,
                None,
                Some(super::TaskFailure::UnknownExit),
            ),
        },
    };
    super::Terminal {
        status,
        exit_code,
        signal: None,
        duration_ms: record.started.elapsed().as_millis() as u64,
        failure: read_failure.or(failure),
        output,
        note: None,
    }
}

#[cfg(any(feature = "pty", test))]
fn job_terminal(record: &super::TaskRecord, job: &ShellJob, code: Option<&str>) -> super::Terminal {
    let (output, read_failure) = job.output_record();
    let (status, exit_code, failure) = match code {
        Some("0") => (super::TaskStatus::Exited, Some(0), None),
        Some(code) => match code.parse::<i32>() {
            Ok(code) => (
                super::TaskStatus::Failed,
                Some(code),
                Some(super::TaskFailure::CommandFailed),
            ),
            Err(_) => (
                super::TaskStatus::Failed,
                None,
                Some(super::TaskFailure::UnknownExit),
            ),
        },
        None => (super::TaskStatus::Exited, None, None),
    };
    super::Terminal {
        status,
        exit_code,
        signal: None,
        duration_ms: record.started.elapsed().as_millis() as u64,
        failure: read_failure.or(failure),
        output,
        note: None,
    }
}

#[cfg(feature = "pty")]
fn shell_terminal(
    record: &super::TaskRecord,
    output: super::OutputRecord,
    exit: Option<portable_pty::ExitStatus>,
    status: &str,
    error: Option<String>,
) -> super::Terminal {
    let status_text = status;
    let status = match status_text {
        "exited" => super::TaskStatus::Exited,
        "signaled" => super::TaskStatus::Signaled,
        "timed_out" => super::TaskStatus::TimedOut,
        "cancelled" => super::TaskStatus::Cancelled,
        "unloaded" => super::TaskStatus::Cancelled,
        _ => super::TaskStatus::Failed,
    };
    let (exit_code, signal) = match exit.as_ref() {
        Some(exit) => (
            Some(exit.exit_code() as i32),
            exit.signal().map(str::to_owned),
        ),
        None => (None, None),
    };
    let failure = match status {
        super::TaskStatus::Cancelled if status_text == "unloaded" => {
            Some(super::TaskFailure::OwnerUnloaded)
        }
        super::TaskStatus::Failed => {
            error
                .as_ref()
                .map(|message| super::TaskFailure::TerminateFailed {
                    message: message.clone(),
                })
        }
        _ => None,
    };
    super::Terminal {
        status,
        exit_code,
        signal,
        duration_ms: record.started.elapsed().as_millis() as u64,
        failure,
        output,
        note: error,
    }
}

#[cfg(test)]
mod shell_marker_tests {
    use super::*;
    use crate::host_platform::{
        TaskFailure::{CommandFailed, UnknownExit},
        TaskStatus::{Exited, Failed},
    };

    fn test_shell() -> Arc<ShellTask> {
        Arc::new(ShellTask {
            pty: AsyncMutex::new(None),
            capture: Mutex::default(),
            active_command: Mutex::default(),
            children: Mutex::default(),
            kill: CancellationToken::new(),
            path: std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()),
            edition: ShellEdition::Pwsh,
        })
    }

    #[test]
    fn only_zero_allows_surrounding_terminal_controls() {
        let start = "__DIM_START_1111aaaa_2222bbbb__";
        let end = "__DIM_END_3333cccc_4444dddd__";
        let shell = test_shell();
        for (tail, status, code, failure) in [
            ("0\x1b[K\x1b[?25h", Exited, Some(0), None),
            ("\x1b[?25l0", Exited, Some(0), None),
            ("0\x1b[5;1H", Failed, None, Some(UnknownExit)),
            ("1\x1b[?25h", Failed, None, Some(UnknownExit)),
            ("failed\x1b]0;title\x07", Failed, None, Some(UnknownExit)),
            ("1\x1b[?25h2", Failed, None, Some(UnknownExit)),
            ("0\x1b[0m7", Failed, None, Some(UnknownExit)),
            ("0\x1b[31m?", Failed, None, Some(UnknownExit)),
            ("0\x1b[", Failed, None, Some(UnknownExit)),
            ("", Failed, None, Some(UnknownExit)),
            ("1", Failed, Some(1), Some(CommandFailed)),
            ("failed", Failed, None, Some(CommandFailed)),
        ] {
            let line = format!("{start}\x1b[31mERR\x1b[0{end}{tail}\r\n");
            let command =
                ShellCommand::new(shell.clone(), start.into(), end.into(), shell.path.clone());
            let record = TaskRecord::new("cmd".into(), TaskKind::ShellCommand(Arc::new(command)));
            shell.set_active_command(Some(record.clone()));
            classify_line(&line, &shell, &Arc::default());
            let terminal = record.terminal().expect("missing end marker");
            drop(record);
            std::fs::remove_file(&shell.path).unwrap();
            assert_eq!(terminal.output.preview, "ERR");
            assert_eq!(
                (
                    terminal.status,
                    terminal.exit_code,
                    terminal.failure.clone()
                ),
                (status, code, failure),
                "{line:?}"
            );
        }
    }

    #[test]
    fn two_job_markers_on_one_line_do_not_share_a_decorated_zero() {
        let shell = test_shell();
        let first = "__DIM_END_5555eeee_6666ffff__";
        let second = "__DIM_END_3333cccc_4444dddd__";
        let jobs = Arc::new(Mutex::new(std::collections::HashMap::new()));
        std::fs::write(&shell.path, []).unwrap();
        for marker in [first, second] {
            let job = Arc::new(ShellJob {
                shell: Arc::downgrade(&shell),
                pid: watch::channel(None).0,
                end_marker: marker.into(),
                output_path: shell.path.clone(),
                completion: None,
            });
            let record = TaskRecord::new(marker.into(), TaskKind::Job(job));
            jobs.lock().unwrap().insert(marker.into(), record);
        }
        let line = format!("{first}17\x1b[5;1H{second}0\x1b[K\r\n");
        classify_line(&line, &shell, &jobs);
        std::fs::remove_file(&shell.path).unwrap();
        for record in jobs.lock().unwrap().values() {
            let terminal = record.terminal().expect("missing job completion");
            assert_eq!(terminal.status, Failed);
            assert_eq!(terminal.exit_code, None);
            assert_eq!(terminal.failure, Some(UnknownExit));
        }
    }

    #[test]
    fn job_reports_allow_controls_around_but_not_inside_fields() {
        let marker = "__DIM_END_aaaabbbb_ccccdddd__";
        for (tail, expected) in [
            (
                "\x1b[?25l42\x1b[K exec-abc\x1b[?25h",
                Some(("exec-abc".into(), 42)),
            ),
            (
                "42 exec-abc \x1b[5;1HPS C:\\> ",
                Some(("exec-abc".into(), 42)),
            ),
            ("42 exec-abc\x1b[5;1H12", Some(("exec-abc".into(), 42))),
            ("4\x1b[31m2 exec-abc", None),
            ("42 exec-\x1b[?25habc", None),
        ] {
            let line = format!("{marker}{tail}\r\n");
            assert_eq!(parse_shell_job(&line), expected, "{line:?}");
        }
    }

    #[test]
    fn an_echoed_marker_is_not_a_full_marker() {
        let echo = "printf '%s%s' '__DIM_START_aaaabbbb_' 'ccccdddd__';";
        assert!(last_full_marker(echo).is_none());
    }

    #[test]
    fn a_full_marker_is_recognized_after_the_echo() {
        let line = "__DIM_START_aaaabbbb_ccccdddd__";
        assert_eq!(last_full_marker(line), Some(("__DIM_START_", "")));
        let line = "__DIM_END_aaaabbbb_ccccdddd__7\n";
        assert_eq!(last_full_marker(line), Some(("__DIM_END_", "7\n")));
    }

    #[test]
    fn the_init_line_reports_its_last_marker() {
        let line = "__DIM_START_aaaabbbb_ccccdddd____DIM_END_eeeeffff_00001111__0\n";
        assert_eq!(last_full_marker(line), Some(("__DIM_END_", "0\n")));
    }
}
