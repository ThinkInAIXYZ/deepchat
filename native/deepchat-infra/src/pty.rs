use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const TERMINAL_REPLAY_LIMIT: usize = 256 * 1024;
pub const TERMINAL_OUTPUT_CHUNK_MAX: usize = 65_536;
pub const TERMINAL_MAX_LIVE: usize = 8;
pub const TERMINAL_MAX_EXITED: usize = 8;
const OUTPUT_FLUSH_MS: u64 = 8;
const KILL_GRACE_MS: u64 = 2_000;
const REPLAY_RESET: &str = "\x1b[0m";
const REPLAY_BOUNDARY_SEARCH: usize = 4_096;

const STRIPPED_ENV_KEYS: &[&str] = &[
    "ELECTRON_RUN_AS_NODE",
    "ELECTRON_RENDERER_URL",
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ELECTRON_ENABLE_LOGGING",
    "ELECTRON_ENABLE_STACK_DUMPING",
    "NODE_OPTIONS",
    "DEEPCHAT_CORE_AUTH_TOKEN",
    "DEEPCHAT_HOST_SECRET_KEY",
    "DEEPCHAT_HOST_SECRET_BACKEND",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSnapshot {
    pub terminal_id: String,
    pub cwd: String,
    pub shell: String,
    pub replay: String,
    pub output_end: usize,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Output {
        window_id: i32,
        terminal_id: String,
        offset: usize,
        data: String,
    },
    Exit {
        window_id: i32,
        terminal_id: String,
        exit_code: i32,
        signal: Option<i32>,
    },
}

pub type TerminalEventSink = Arc<dyn Fn(TerminalEvent) + Send + Sync + 'static>;

/// UTF-8 safe replay ring buffer with ANSI reset after trim.
#[derive(Debug)]
pub struct ReplayBuffer {
    chunks: VecDeque<String>,
    char_len: usize,
    limit: usize,
    trimmed: bool,
}

impl ReplayBuffer {
    pub fn new(limit: usize) -> Self {
        Self {
            chunks: VecDeque::new(),
            char_len: 0,
            limit,
            trimmed: false,
        }
    }

    pub fn append(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        let utf16_len = data.encode_utf16().count();
        self.chunks.push_back(data.to_string());
        self.char_len += utf16_len;
        while self.chunks.len() > 1 {
            let front_len = self.chunks[0].encode_utf16().count();
            if self.char_len - front_len >= self.limit {
                self.chunks.pop_front();
                self.char_len -= front_len;
                self.trimmed = true;
            } else {
                break;
            }
        }
    }

    pub fn read(&mut self) -> String {
        let mut text = String::new();
        for chunk in &self.chunks {
            text.push_str(chunk);
        }
        if text.encode_utf16().count() > self.limit {
            text = retain_tail_utf16(&text, self.limit);
            self.trimmed = true;
        }
        self.chunks.clear();
        if !text.is_empty() {
            self.char_len = text.encode_utf16().count();
            self.chunks.push_back(text.clone());
        } else {
            self.char_len = 0;
        }
        if !self.trimmed {
            return text;
        }
        let mut start = 0usize;
        if let Some(nl) = text.find('\n')
            && nl < REPLAY_BOUNDARY_SEARCH
        {
            start = nl + 1;
        }
        format!("{REPLAY_RESET}{}", &text[start..])
    }
}

fn retain_tail_utf16(input: &str, max_utf16_units: usize) -> String {
    let total = input.encode_utf16().count();
    if total <= max_utf16_units {
        return input.to_string();
    }
    let drop_units = total - max_utf16_units;
    let mut dropped = 0usize;
    let mut byte_offset = 0usize;
    for (idx, ch) in input.char_indices() {
        if dropped >= drop_units {
            byte_offset = idx;
            break;
        }
        dropped += ch.len_utf16();
        byte_offset = idx + ch.len_utf8();
    }
    input[byte_offset..].to_string()
}

pub fn retain_tail_at_char_boundary(input: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut start = input.len() - max_bytes;
    while start < input.len() && !input.is_char_boundary(start) {
        start += 1;
    }
    input[start..].to_string()
}

/// Decodes arbitrary byte chunks from a PTY stream into valid UTF-8 strings,
/// preserving trailing incomplete multi-byte sequences across read boundaries.
#[derive(Default)]
struct Utf8StreamDecoder {
    carry: Vec<u8>,
}

impl Utf8StreamDecoder {
    fn push(&mut self, incoming: &[u8]) -> String {
        if incoming.is_empty() {
            return String::new();
        }
        let mut buf = Vec::with_capacity(self.carry.len() + incoming.len());
        buf.extend_from_slice(&self.carry);
        buf.extend_from_slice(incoming);
        self.carry.clear();

        let mut out = String::new();
        let mut slice: &[u8] = &buf;
        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        out.push_str(
                            std::str::from_utf8(&slice[..valid_up_to]).unwrap_or_default(),
                        );
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push('\u{FFFD}');
                            slice = &slice[valid_up_to + invalid_len..];
                        }
                        None => {
                            // Incomplete UTF-8 sequence at the end of buffer: hold for next read.
                            self.carry.extend_from_slice(&slice[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        if self.carry.is_empty() {
            return String::new();
        }
        let remaining = std::mem::take(&mut self.carry);
        String::from_utf8_lossy(&remaining).into_owned()
    }
}

pub fn resolve_interactive_shell() -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        if std::env::var_os("PSModulePath").is_some() {
            return ("powershell.exe".to_string(), vec!["-NoLogo".to_string()]);
        }
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        (comspec, Vec::new())
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty() && Path::new(s).exists())
            .unwrap_or_else(|| {
                if Path::new("/bin/zsh").exists() {
                    "/bin/zsh".to_string()
                } else if Path::new("/bin/bash").exists() {
                    "/bin/bash".to_string()
                } else {
                    "/bin/sh".to_string()
                }
            });
        let base = Path::new(&shell)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        let login_capable = ["zsh", "bash", "fish", "sh", "ksh"]
            .iter()
            .any(|cand| base.contains(cand));
        let args = if login_capable {
            vec!["-l".to_string()]
        } else {
            Vec::new()
        };
        (shell, args)
    }
}

pub fn sanitize_environment(extra: Option<&HashMap<String, String>>) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    if let Some(overrides) = extra {
        for (k, v) in overrides {
            env.insert(k.clone(), v.clone());
        }
    }
    for key in STRIPPED_ENV_KEYS {
        env.remove(*key);
    }
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    env.insert("TERM_PROGRAM".into(), "DeepChat".into());
    env
}

struct LivePtyHandle {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    exited: AtomicBool,
}

impl LivePtyHandle {
    fn write_all(&self, data: &str) -> Result<(), String> {
        let mut writer = self.writer.lock().map_err(|_| "pty writer lock poisoned")?;
        writer
            .write_all(data.as_bytes())
            .and_then(|_| writer.flush())
            .map_err(|e| format!("failed to write to terminal: {e}"))
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        let master = self.master.lock().map_err(|_| "pty master lock poisoned")?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("failed to resize terminal: {e}"))
    }

    fn terminate(&self) {
        if self.exited.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut killer) = self.killer.lock() {
            let _ = killer.kill();
        }
    }
}

struct SessionRecord {
    terminal_id: String,
    session_id: String,
    owner_window_id: i32,
    cwd: String,
    shell: String,
    pty: Option<Arc<LivePtyHandle>>,
    replay: ReplayBuffer,
    output_end: usize,
    exit_code: Option<i32>,
}

impl SessionRecord {
    fn snapshot(&mut self) -> TerminalSnapshot {
        TerminalSnapshot {
            terminal_id: self.terminal_id.clone(),
            cwd: self.cwd.clone(),
            shell: self.shell.clone(),
            replay: self.replay.read(),
            output_end: self.output_end,
            status: if self.pty.is_some() {
                "running".into()
            } else {
                "exited".into()
            },
            exit_code: if self.pty.is_some() {
                None
            } else {
                self.exit_code
            },
        }
    }
}

struct ManagerState {
    by_session: HashMap<String, String>,
    by_id: HashMap<String, SessionRecord>,
    shutting_down: bool,
}

pub struct SessionTerminalManager {
    state: Arc<Mutex<ManagerState>>,
    sink: TerminalEventSink,
}

impl SessionTerminalManager {
    pub fn new(sink: TerminalEventSink) -> Self {
        Self {
            state: Arc::new(Mutex::new(ManagerState {
                by_session: HashMap::new(),
                by_id: HashMap::new(),
                shutting_down: false,
            })),
            sink,
        }
    }

    pub fn attach(
        &self,
        session_id: &str,
        owner_window_id: i32,
        cwd: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSnapshot, String> {
        {
            let mut guard = self.state.lock().map_err(|_| "terminal state poisoned")?;
            if let Some(existing_id) = guard.by_session.get(session_id).cloned()
                && let Some(rec) = guard.by_id.get_mut(&existing_id)
            {
                if rec.owner_window_id != owner_window_id {
                    return Err("[terminal:forbidden] Terminal belongs to another window".into());
                }
                if let Some(pty) = rec.pty.as_ref() {
                    let _ = pty.resize(cols, rows);
                }
                return Ok(rec.snapshot());
            }
        }
        self.spawn_terminal(session_id, owner_window_id, cwd, cols, rows, false)
    }

    pub fn restart(
        &self,
        session_id: &str,
        owner_window_id: i32,
        cwd: &str,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSnapshot, String> {
        self.spawn_terminal(session_id, owner_window_id, cwd, cols, rows, true)
    }

    pub fn write(&self, terminal_id: &str, owner_window_id: i32, data: &str) -> Result<(), String> {
        let pty = {
            let guard = self.state.lock().map_err(|_| "terminal state poisoned")?;
            let rec = guard
                .by_id
                .get(terminal_id)
                .ok_or_else(|| "[terminal:not_found] Terminal does not exist".to_string())?;
            if rec.owner_window_id != owner_window_id {
                return Err("[terminal:forbidden] Terminal belongs to another window".into());
            }
            rec.pty
                .clone()
                .ok_or_else(|| "[terminal:not_found] Terminal is not running".to_string())?
        };
        pty.write_all(data)
    }

    pub fn resize(
        &self,
        terminal_id: &str,
        owner_window_id: i32,
        cols: u16,
        rows: u16,
    ) -> Result<bool, String> {
        let pty = {
            let guard = self.state.lock().map_err(|_| "terminal state poisoned")?;
            let rec = guard
                .by_id
                .get(terminal_id)
                .ok_or_else(|| "[terminal:not_found] Terminal does not exist".to_string())?;
            if rec.owner_window_id != owner_window_id {
                return Err("[terminal:forbidden] Terminal belongs to another window".into());
            }
            rec.pty.clone()
        };
        let Some(pty) = pty else {
            return Ok(false);
        };
        let _ = pty.resize(cols, rows);
        Ok(true)
    }

    pub fn kill(&self, terminal_id: &str, owner_window_id: i32) -> Result<bool, String> {
        let pty = {
            let guard = self.state.lock().map_err(|_| "terminal state poisoned")?;
            let rec = guard
                .by_id
                .get(terminal_id)
                .ok_or_else(|| "[terminal:not_found] Terminal does not exist".to_string())?;
            if rec.owner_window_id != owner_window_id {
                return Err("[terminal:forbidden] Terminal belongs to another window".into());
            }
            rec.pty.clone()
        };
        let Some(pty) = pty else {
            return Ok(false);
        };
        pty.terminate();
        Ok(true)
    }

    pub fn dispose_session(&self, session_id: &str) {
        let old_pty = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard
                .by_session
                .remove(session_id)
                .and_then(|id| guard.by_id.remove(&id))
                .and_then(|rec| rec.pty)
        };
        if let Some(pty) = old_pty {
            pty.terminate();
        }
    }

    pub fn shutdown(&self) {
        let ptys: Vec<Arc<LivePtyHandle>> = {
            let Ok(mut guard) = self.state.lock() else {
                return;
            };
            guard.shutting_down = true;
            guard.by_session.clear();
            guard.by_id.drain().filter_map(|(_, rec)| rec.pty).collect()
        };
        for pty in ptys {
            pty.terminate();
        }
    }

    fn spawn_terminal(
        &self,
        session_id: &str,
        owner_window_id: i32,
        cwd: &str,
        cols: u16,
        rows: u16,
        replace_existing: bool,
    ) -> Result<TerminalSnapshot, String> {
        let trimmed_cwd = cwd.trim();
        if trimmed_cwd.is_empty() {
            return Err("[terminal:no_workdir] Session has no working directory".into());
        }
        let cwd_path = Path::new(trimmed_cwd);
        if !cwd_path.is_dir() {
            return Err("[terminal:workdir_missing] Working directory does not exist".into());
        }

        let old_pty = {
            let mut guard = self.state.lock().map_err(|_| "terminal state poisoned")?;
            if guard.shutting_down {
                return Err("[terminal:not_found] Terminals are shut down".into());
            }
            let existing = if replace_existing {
                if let Some(existing_id) = guard.by_session.get(session_id).cloned() {
                    if let Some(rec) = guard.by_id.get(&existing_id)
                        && rec.owner_window_id != owner_window_id
                    {
                        return Err(
                            "[terminal:forbidden] Terminal belongs to another window".into()
                        );
                    }
                    guard.by_session.remove(session_id);
                    guard.by_id.remove(&existing_id).and_then(|r| r.pty)
                } else {
                    None
                }
            } else {
                None
            };

            let live_count = guard.by_id.values().filter(|r| r.pty.is_some()).count();
            if live_count >= TERMINAL_MAX_LIVE {
                return Err("[terminal:capacity] Too many terminals are running".into());
            }
            existing
        };

        if let Some(pty) = old_pty {
            pty.terminate();
        }

        let (shell, args) = resolve_interactive_shell();
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(2),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("failed to allocate PTY: {e}"))?;

        let mut cmd = CommandBuilder::new(&shell);
        for arg in &args {
            cmd.arg(arg);
        }
        cmd.cwd(trimmed_cwd);
        cmd.env_clear();
        for (k, v) in sanitize_environment(None) {
            cmd.env(k, v);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("failed to spawn shell {shell}: {e}"))?;
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("failed to clone PTY reader: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("failed to take PTY writer: {e}"))?;
        let killer = child.clone_killer();

        let pty_handle = Arc::new(LivePtyHandle {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            exited: AtomicBool::new(false),
        });

        let terminal_id = Uuid::new_v4().to_string();
        let mut record = SessionRecord {
            terminal_id: terminal_id.clone(),
            session_id: session_id.to_string(),
            owner_window_id,
            cwd: trimmed_cwd.to_string(),
            shell: shell.clone(),
            pty: Some(Arc::clone(&pty_handle)),
            replay: ReplayBuffer::new(TERMINAL_REPLAY_LIMIT),
            output_end: 0,
            exit_code: None,
        };
        let snapshot = record.snapshot();

        {
            let mut guard = self.state.lock().map_err(|_| "terminal state poisoned")?;
            guard
                .by_session
                .insert(session_id.to_string(), terminal_id.clone());
            guard.by_id.insert(terminal_id.clone(), record);
        }

        // Decode complete UTF-8 characters, update replay and emit terminal.output chunks.
        let state_for_reader = Arc::clone(&self.state);
        let sink_for_reader = Arc::clone(&self.sink);
        let tid_for_reader = terminal_id.clone();
        // The reader must not keep the ConPTY master alive while waiting for EOF.
        // The session and waiter own it until the shell exits.
        thread::Builder::new()
            .name(format!("deepchat-pty-read-{}", &terminal_id[..8]))
            .spawn(move || {
                run_pty_reader_loop(
                    reader,
                    tid_for_reader,
                    owner_window_id,
                    state_for_reader,
                    sink_for_reader,
                );
            })
            .ok();

        // Waiter thread: waits for child exit and emits terminal.exit.
        let state_for_wait = Arc::clone(&self.state);
        let sink_for_wait = Arc::clone(&self.sink);
        let tid_for_wait = terminal_id.clone();
        let pty_for_wait = Arc::clone(&pty_handle);
        thread::Builder::new()
            .name(format!("deepchat-pty-wait-{}", &terminal_id[..8]))
            .spawn(move || {
                let exit_code = match child.wait() {
                    Ok(status) => status.exit_code() as i32,
                    Err(_) => -1,
                };
                pty_for_wait.exited.store(true, Ordering::SeqCst);
                let should_emit = {
                    let Ok(mut guard) = state_for_wait.lock() else {
                        return;
                    };
                    if let Some(rec) = guard.by_id.get_mut(&tid_for_wait) {
                        rec.pty = None;
                        rec.exit_code = Some(exit_code);
                        evict_exited_locked(&mut guard);
                        true
                    } else {
                        false
                    }
                };
                if should_emit {
                    (sink_for_wait)(TerminalEvent::Exit {
                        window_id: owner_window_id,
                        terminal_id: tid_for_wait,
                        exit_code,
                        signal: None,
                    });
                }
            })
            .ok();

        Ok(snapshot)
    }
}

fn run_pty_reader_loop(
    mut reader: Box<dyn Read + Send>,
    terminal_id: String,
    window_id: i32,
    state: Arc<Mutex<ManagerState>>,
    sink: TerminalEventSink,
) {
    let mut decoder = Utf8StreamDecoder::default();
    let mut buf = [0u8; 8192];
    let mut pending = String::new();
    let mut pending_offset = 0usize;
    let mut last_flush = Instant::now();

    let flush_pending = |pending: &mut String, pending_offset: usize| {
        if pending.is_empty() {
            return;
        }
        let text = std::mem::take(pending);
        let mut cur_offset = pending_offset;
        let mut slice: &str = &text;
        while !slice.is_empty() {
            let split_at = find_chunk_split(slice, TERMINAL_OUTPUT_CHUNK_MAX);
            let chunk = &slice[..split_at];
            let chunk_utf16 = chunk.encode_utf16().count();
            (sink)(TerminalEvent::Output {
                window_id,
                terminal_id: terminal_id.clone(),
                offset: cur_offset,
                data: chunk.to_string(),
            });
            cur_offset += chunk_utf16;
            slice = &slice[split_at..];
        }
    };

    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let text = decoder.push(&buf[..n]);
                if text.is_empty() {
                    continue;
                }
                let text_utf16 = text.encode_utf16().count();
                let current_offset = {
                    let Ok(mut guard) = state.lock() else {
                        break;
                    };
                    let Some(rec) = guard.by_id.get_mut(&terminal_id) else {
                        break;
                    };
                    let start_offset = rec.output_end;
                    rec.replay.append(&text);
                    rec.output_end += text_utf16;
                    start_offset
                };
                if pending.is_empty() {
                    pending_offset = current_offset;
                }
                pending.push_str(&text);

                // ConPTY requests the cursor position at startup and waits for a reply.
                // A blocking read cannot drive the coalescing timer while it waits.
                if cfg!(windows)
                    || pending.len() >= TERMINAL_OUTPUT_CHUNK_MAX
                    || last_flush.elapsed() >= Duration::from_millis(OUTPUT_FLUSH_MS)
                {
                    flush_pending(&mut pending, pending_offset);
                    last_flush = Instant::now();
                }
            }
            Err(_) => break,
        }
    }

    let tail = decoder.finish();
    if !tail.is_empty() {
        let tail_utf16 = tail.encode_utf16().count();
        if let Ok(mut guard) = state.lock()
            && let Some(rec) = guard.by_id.get_mut(&terminal_id)
        {
            if pending.is_empty() {
                pending_offset = rec.output_end;
            }
            rec.replay.append(&tail);
            rec.output_end += tail_utf16;
            pending.push_str(&tail);
        }
    }
    flush_pending(&mut pending, pending_offset);
}

fn find_chunk_split(s: &str, max_utf16_units: usize) -> usize {
    let mut units = 0usize;
    let mut last_byte = 0usize;
    for (idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_utf16_units && idx > 0 {
            return idx;
        }
        units += ch_units;
        last_byte = idx + ch.len_utf8();
    }
    last_byte
}

fn evict_exited_locked(guard: &mut ManagerState) {
    let exited_ids: Vec<String> = guard
        .by_id
        .iter()
        .filter(|(_, rec)| rec.pty.is_none())
        .map(|(id, _)| id.clone())
        .collect();
    if exited_ids.len() <= TERMINAL_MAX_EXITED {
        return;
    }
    let to_remove = exited_ids.len() - TERMINAL_MAX_EXITED;
    for id in exited_ids.into_iter().take(to_remove) {
        if let Some(rec) = guard.by_id.remove(&id)
            && guard.by_session.get(&rec.session_id).map(String::as_str) == Some(&id)
        {
            guard.by_session.remove(&rec.session_id);
        }
    }
}

/// Raw PTY pool exposed via reverse `host_req` (`pty.*`) for ACP terminals & terminal auth runners.
struct RawPtyRecord {
    pty: Arc<LivePtyHandle>,
    output_chunks: VecDeque<String>,
    tail_buffer: String,
    max_output_bytes: usize,
    truncated: bool,
    exit_code: Option<i32>,
    exited: bool,
}

pub struct RawPtyPool {
    records: Arc<Mutex<HashMap<String, RawPtyRecord>>>,
    exit_notify: Arc<Condvar>,
}

impl Default for RawPtyPool {
    fn default() -> Self {
        Self::new()
    }
}

impl RawPtyPool {
    pub fn new() -> Self {
        Self {
            records: Arc::new(Mutex::new(HashMap::new())),
            exit_notify: Arc::new(Condvar::new()),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "public PTY spawn signature kept backwards-compatible"
    )]
    pub fn spawn(
        &self,
        command: &str,
        args: &[String],
        cwd: &str,
        cols: u16,
        rows: u16,
        env: Option<HashMap<String, String>>,
        max_output_bytes: usize,
    ) -> Result<String, String> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(2),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("failed to allocate raw PTY: {e}"))?;

        let mut cmd = CommandBuilder::new(command);
        for arg in args {
            cmd.arg(arg);
        }
        if !cwd.trim().is_empty() {
            cmd.cwd(cwd);
        }
        cmd.env_clear();
        for (k, v) in sanitize_environment(env.as_ref()) {
            cmd.env(k, v);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("failed to spawn raw PTY command {command}: {e}"))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("failed to clone raw PTY reader: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("failed to take raw PTY writer: {e}"))?;
        let killer = child.clone_killer();

        let pty = Arc::new(LivePtyHandle {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            exited: AtomicBool::new(false),
        });

        let id = format!("rpty_{}", Uuid::new_v4().simple());
        {
            let mut guard = self.records.lock().map_err(|_| "raw pty lock poisoned")?;
            guard.insert(
                id.clone(),
                RawPtyRecord {
                    pty: Arc::clone(&pty),
                    output_chunks: VecDeque::new(),
                    tail_buffer: String::new(),
                    max_output_bytes: max_output_bytes.max(1024),
                    truncated: false,
                    exit_code: None,
                    exited: false,
                },
            );
        }

        let records_reader = Arc::clone(&self.records);
        let id_reader = id.clone();
        thread::Builder::new()
            .name(format!("deepchat-raw-pty-read-{}", &id[..10]))
            .spawn(move || {
                let mut decoder = Utf8StreamDecoder::default();
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let text = decoder.push(&buf[..n]);
                            if text.is_empty() {
                                continue;
                            }
                            if let Ok(mut guard) = records_reader.lock() {
                                if let Some(rec) = guard.get_mut(&id_reader) {
                                    rec.output_chunks.push_back(text.clone());
                                    rec.tail_buffer.push_str(&text);
                                    if rec.tail_buffer.len() > rec.max_output_bytes {
                                        rec.truncated = true;
                                        rec.tail_buffer = retain_tail_at_char_boundary(
                                            &rec.tail_buffer,
                                            rec.max_output_bytes,
                                        );
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                let tail = decoder.finish();
                if !tail.is_empty()
                    && let Ok(mut guard) = records_reader.lock()
                    && let Some(rec) = guard.get_mut(&id_reader)
                {
                    rec.output_chunks.push_back(tail.clone());
                    rec.tail_buffer.push_str(&tail);
                    if rec.tail_buffer.len() > rec.max_output_bytes {
                        rec.truncated = true;
                        rec.tail_buffer =
                            retain_tail_at_char_boundary(&rec.tail_buffer, rec.max_output_bytes);
                    }
                }
            })
            .ok();

        let records_wait = Arc::clone(&self.records);
        let notify_wait = Arc::clone(&self.exit_notify);
        let id_wait = id.clone();
        let pty_wait = Arc::clone(&pty);
        thread::Builder::new()
            .name(format!("deepchat-raw-pty-wait-{}", &id[..10]))
            .spawn(move || {
                let code = match child.wait() {
                    Ok(status) => status.exit_code() as i32,
                    Err(_) => -1,
                };
                pty_wait.exited.store(true, Ordering::SeqCst);
                if let Ok(mut guard) = records_wait.lock()
                    && let Some(rec) = guard.get_mut(&id_wait)
                {
                    rec.exit_code = Some(code);
                    rec.exited = true;
                }
                notify_wait.notify_all();
            })
            .ok();

        Ok(id)
    }

    pub fn write(&self, id: &str, data: &str) -> Result<(), String> {
        let pty = {
            let guard = self.records.lock().map_err(|_| "raw pty lock poisoned")?;
            guard
                .get(id)
                .map(|r| Arc::clone(&r.pty))
                .ok_or_else(|| format!("raw PTY {id} not found"))?
        };
        pty.write_all(data)
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let pty = {
            let guard = self.records.lock().map_err(|_| "raw pty lock poisoned")?;
            guard
                .get(id)
                .map(|r| Arc::clone(&r.pty))
                .ok_or_else(|| format!("raw PTY {id} not found"))?
        };
        pty.resize(cols, rows)
    }

    pub fn kill(&self, id: &str) -> Result<(), String> {
        let pty = {
            let guard = self.records.lock().map_err(|_| "raw pty lock poisoned")?;
            guard.get(id).map(|r| Arc::clone(&r.pty))
        };
        if let Some(pty) = pty {
            pty.terminate();
            // Best-effort grace yield
            let _ = Duration::from_millis(KILL_GRACE_MS);
        }
        Ok(())
    }

    pub fn poll(&self, id: &str) -> Result<Value, String> {
        let mut guard = self.records.lock().map_err(|_| "raw pty lock poisoned")?;
        let rec = guard
            .get_mut(id)
            .ok_or_else(|| format!("raw PTY {id} not found"))?;
        let mut drained = String::new();
        while let Some(chunk) = rec.output_chunks.pop_front() {
            drained.push_str(&chunk);
        }
        Ok(json!({
            "delta": drained,
            "output": rec.tail_buffer,
            "truncated": rec.truncated,
            "exited": rec.exited,
            "exitCode": rec.exit_code,
        }))
    }

    pub fn release(&self, id: &str) -> Result<(), String> {
        let removed = {
            let mut guard = self.records.lock().map_err(|_| "raw pty lock poisoned")?;
            guard.remove(id)
        };
        if let Some(rec) = removed {
            rec.pty.terminate();
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let ptys: Vec<Arc<LivePtyHandle>> = {
            let Ok(mut guard) = self.records.lock() else {
                return;
            };
            guard.drain().map(|(_, r)| r.pty).collect()
        };
        for pty in ptys {
            pty.terminate();
        }
    }

    pub fn handle_rpc(&self, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            "pty.spawn" => {
                let command = params
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "pty.spawn requires command".to_string())?;
                let args: Vec<String> = params
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or("");
                let cols = params.get("cols").and_then(Value::as_u64).unwrap_or(100) as u16;
                let rows = params.get("rows").and_then(Value::as_u64).unwrap_or(30) as u16;
                let max_output_bytes = params
                    .get("maxOutputBytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(1024 * 1024) as usize;
                let env: Option<HashMap<String, String>> =
                    params.get("env").and_then(Value::as_object).map(|obj| {
                        obj.iter()
                            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                            .collect()
                    });
                let id = self.spawn(command, &args, cwd, cols, rows, env, max_output_bytes)?;
                Ok(json!({ "id": id }))
            }
            "pty.write" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "pty.write requires id".to_string())?;
                let data = params.get("data").and_then(Value::as_str).unwrap_or("");
                self.write(id, data)?;
                Ok(json!({ "ok": true }))
            }
            "pty.resize" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "pty.resize requires id".to_string())?;
                let cols = params.get("cols").and_then(Value::as_u64).unwrap_or(100) as u16;
                let rows = params.get("rows").and_then(Value::as_u64).unwrap_or(30) as u16;
                self.resize(id, cols, rows)?;
                Ok(json!({ "ok": true }))
            }
            "pty.kill" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "pty.kill requires id".to_string())?;
                self.kill(id)?;
                Ok(json!({ "ok": true }))
            }
            "pty.poll" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "pty.poll requires id".to_string())?;
                self.poll(id)
            }
            "pty.release" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "pty.release requires id".to_string())?;
                self.release(id)?;
                Ok(json!({ "ok": true }))
            }
            _ => Err(format!("unsupported pty method: {method}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_stream_decoder_preserves_multibyte_chinese_across_splits() {
        let mut decoder = Utf8StreamDecoder::default();
        let bytes = "你好世界🚀DeepChat".as_bytes();
        // Split right inside the 3-byte UTF-8 sequence for '你' and 4-byte emoji
        let part1 = decoder.push(&bytes[..2]);
        let part2 = decoder.push(&bytes[2..14]);
        let part3 = decoder.push(&bytes[14..]);
        let combined = format!("{part1}{part2}{part3}{}", decoder.finish());
        assert_eq!(combined, "你好世界🚀DeepChat");
        assert!(!combined.contains('\u{FFFD}'));
    }

    #[test]
    fn replay_buffer_truncates_with_ansi_reset() {
        let mut buf = ReplayBuffer::new(32);
        buf.append("line-1\nline-2\nline-3\nline-4\nline-5\nline-6\n");
        let text = buf.read();
        assert!(text.starts_with(REPLAY_RESET));
        assert!(text.contains("line-6"));
    }

    #[test]
    fn session_terminal_runs_chinese_input_resize_and_exit() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, events) = std::sync::mpsc::channel();
        let mgr = SessionTerminalManager::new(Arc::new(move |ev| {
            let _ = tx.send(ev);
        }));

        let snap = mgr
            .attach("sess-1", 1, dir.path().to_str().unwrap(), 80, 24)
            .unwrap();
        assert_eq!(snap.status, "running");

        // Resize and send UTF-8 Chinese echo + exit
        assert!(mgr.resize(&snap.terminal_id, 1, 100, 30).unwrap());
        #[cfg(windows)]
        {
            // Answer ConPTY's inherited-cursor query as the NSH terminal would.
            let ready = Instant::now() + Duration::from_secs(15);
            let mut replied = false;
            let mut output = String::new();
            while !output.contains('>') {
                match events.recv_timeout(ready.saturating_duration_since(Instant::now())) {
                    Ok(TerminalEvent::Output { data, .. }) => output.push_str(&data),
                    Ok(TerminalEvent::Exit { exit_code, .. }) => {
                        panic!("{} exited before prompt with {exit_code}", snap.shell)
                    }
                    Err(_) => panic!(
                        "no prompt from {} ({} bytes, cursor replied: {replied})",
                        snap.shell,
                        output.len()
                    ),
                }
                if !replied && output.contains("\x1b[6n") {
                    mgr.write(&snap.terminal_id, 1, "\x1b[1;1R").unwrap();
                    replied = true;
                }
            }
        }
        #[cfg(windows)]
        let command = if snap.shell.eq_ignore_ascii_case("powershell.exe") {
            "Write-Output ('DEEPCHAT_' + '中文_OK'); exit 0\r"
        } else {
            "set \"dc=中文\"\recho DEEPCHAT_%dc%_OK & exit 0\r"
        };
        #[cfg(not(windows))]
        let command = "printf 'DEEPCHAT_%s_OK\\n' '中文'; exit 0\n";
        const MARKER: &str = "DEEPCHAT_中文_OK";
        assert!(!command.contains(MARKER), "PTY input echo must not match");
        mgr.write(&snap.terminal_id, 1, command).unwrap();

        let deadline = Instant::now() + Duration::from_secs(6);
        let mut output = String::new();
        let mut saw_exit = false;
        while !saw_exit || !output.contains(MARKER) {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(TerminalEvent::Output { data, .. }) => output.push_str(&data),
                Ok(TerminalEvent::Exit { exit_code, .. }) => {
                    assert_eq!(exit_code, 0, "expected clean PTY exit");
                    saw_exit = true;
                }
                Err(_) => break,
            }
        }
        assert!(
            output.contains(MARKER),
            "expected UTF-8 Chinese output from {} (clean exit: {saw_exit})",
            snap.shell
        );
        assert!(saw_exit, "expected clean PTY exit event");
        mgr.shutdown();
    }
}
