use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};
#[cfg(target_os = "macos")]
use tokio::process::{ChildStdin, ChildStdout};

const MAX_FRAME: usize = 256 * 1024;
const MAX_REPLY: usize = 256 * 1024;
const MAX_RECEIVED: usize = 4 * 1024 * 1024;
const MAX_FRAMES: usize = 4096;

#[cfg(target_os = "macos")]
const SPEC_MAX_FRAME: usize = 4 * 1024 * 1024;
#[cfg(target_os = "macos")]
const SPEC_MAX_REPLY: usize = 1024 * 1024;
#[cfg(target_os = "macos")]
const SPEC_MAX_RECEIVED: usize = 64 * 1024 * 1024;
#[cfg(target_os = "macos")]
const SPEC_MAX_FRAMES: usize = 65_536;

const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const INITIALIZE: u64 = 1;
const NEW: u64 = 2;
pub(super) const FIRST_PROMPT: u64 = 3;

async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    bytes: &mut Vec<u8>,
    limit: usize,
) -> Result<(), ()> {
    // `read_until` retains bytes already read in `bytes` on cancellation. Cap
    // the remaining read *before* scanning, including an unterminated frame.
    let n = reader
        .take((limit - bytes.len()) as u64)
        .read_until(b'\n', bytes)
        .await
        .map_err(|_| ())?;
    if n == 0 {
        return Err(());
    }
    if bytes.last() == Some(&b'\n') {
        Ok(())
    } else {
        Err(())
    }
}

pub(super) async fn read_json_line<T: DeserializeOwned>(
    reader: &mut (impl AsyncBufRead + Unpin),
    limit: usize,
) -> Result<T, ()> {
    let mut bytes = Vec::new();
    read_line(reader, &mut bytes, limit).await?;
    serde_json::from_slice(&bytes).map_err(|_| ())
}

pub(super) async fn write_json_line(
    writer: &mut (impl AsyncWrite + Unpin),
    data: &impl Serialize,
) -> Result<(), ()> {
    let mut bytes = serde_json::to_vec(data).map_err(|_| ())?;
    bytes.push(b'\n');
    // Includes JSON escaping of up to 1 MiB of accumulated ACP reply text.
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(());
    }
    timeout(WRITE_TIMEOUT, writer.write_all(&bytes))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

#[derive(Deserialize)]
pub(super) enum RpcVersion {
    #[serde(rename = "2.0")]
    Two,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    String(String),
}

#[derive(Deserialize)]
pub(super) struct RpcError {
    #[serde(default)]
    pub(super) code: i64,
    #[serde(default)]
    pub(super) message: String,
}

// Reject ambiguous method/result/error combinations, batches, duplicate known
// fields and non-2.0 envelopes. Permit extension fields inside ACP payloads.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Frame {
    Request {
        #[serde(rename = "jsonrpc")]
        _version: RpcVersion,
        method: String,
        id: Id,
        #[serde(default)]
        params: Option<Value>,
    },
    Notification {
        #[serde(rename = "jsonrpc")]
        _version: RpcVersion,
        method: String,
        params: Option<Value>,
    },
    Result {
        #[serde(rename = "jsonrpc")]
        _version: RpcVersion,
        id: u64,
        result: Value,
    },
    Error {
        #[serde(rename = "jsonrpc")]
        _version: RpcVersion,
        id: Option<Id>,
        error: RpcError,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentInfo {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ProtocolVersionValue {
    Number(u16),
    String(String),
}

impl ProtocolVersionValue {
    fn is_v1(&self) -> bool {
        match self {
            Self::Number(n) => *n == 1,
            Self::String(s) => s.trim() == "1" || s.trim().starts_with("1."),
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Number(n) => n.to_string(),
            Self::String(s) => s.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialized {
    protocol_version: ProtocolVersionValue,
    #[serde(default)]
    agent_info: Option<AgentInfo>,
}

pub(super) struct InitInfo {
    pub(super) agent_name: Option<String>,
    pub(super) agent_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptResult {
    stop_reason: StopReason,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StrictUpdate {
    session_id: String,
    update: StrictSessionUpdate,
}

#[derive(Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
enum StrictSessionUpdate {
    AgentMessageChunk {
        content: StrictContent,
    },
    AgentThoughtChunk {
        content: StrictContent,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StrictContent {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PermissionOptionInfo {
    pub(super) option_id: String,
    pub(super) name: String,
    pub(super) kind: String,
}

#[cfg(target_os = "macos")]
pub(super) struct PermissionPrompt {
    pub(super) rpc_id: Id,
    pub(super) tool_call_id: String,
    pub(super) title: String,
    pub(super) kind: String,
    pub(super) detail: Option<String>,
    pub(super) options: Vec<PermissionOptionInfo>,
}

#[cfg(target_os = "macos")]
pub(super) struct ToolUpdate {
    pub(super) call_id: String,
    pub(super) title: Option<String>,
    pub(super) kind: String,
    pub(super) status: String,
    pub(super) detail: Option<String>,
}

enum PeerIo {
    Socket(BufReader<UnixStream>),
    #[cfg(target_os = "macos")]
    Pipes {
        reader: BufReader<ChildStdout>,
        writer: ChildStdin,
    },
}

pub(super) struct Peer {
    io: PeerIo,
    line: Vec<u8>,
    max_frame: usize,
    max_reply: usize,
    max_received: usize,
    max_frames: usize,
    remaining_bytes: usize,
    remaining_frames: usize,
    lenient: bool,
    project_thought: bool,
    in_thought: bool,
    last_non_json_line: Option<String>,
}

pub(super) fn sanitize_error_text(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > 240 {
        let mut out: String = collapsed.chars().take(239).collect();
        out.push('…');
        out
    } else {
        collapsed
    }
}

fn id_matches_u64(id: &Option<Id>, expected: u64) -> bool {
    matches!(id, Some(Id::Number(n)) if *n >= 0 && (*n as u64) == expected)
}

#[cfg(target_os = "macos")]
pub(super) enum ProcessOutcome {
    Continue,
    ToolActivity(ToolUpdate),
    PermissionRequest(PermissionPrompt),
    Completed(StopReason),
    RpcError(String),
}

impl Peer {
    pub(super) fn new(stream: UnixStream) -> Self {
        Self {
            io: PeerIo::Socket(BufReader::new(stream)),
            line: Vec::new(),
            max_frame: MAX_FRAME,
            max_reply: MAX_REPLY,
            max_received: MAX_RECEIVED,
            max_frames: MAX_FRAMES,
            remaining_bytes: MAX_RECEIVED,
            remaining_frames: MAX_FRAMES,
            lenient: false,
            project_thought: false,
            in_thought: false,
            last_non_json_line: None,
        }
    }

    /// Creates a spec-mode peer over standard unidirectional stdio pipes, with
    /// resilient NDJSON framing and limits sized for real coding agents (Codex,
    /// Claude Code, Gemini CLI, OpenCode, etc.).
    #[cfg(target_os = "macos")]
    pub(super) fn from_pipes(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        Self {
            io: PeerIo::Pipes {
                reader: BufReader::new(stdout),
                writer: stdin,
            },
            line: Vec::new(),
            max_frame: SPEC_MAX_FRAME,
            max_reply: SPEC_MAX_REPLY,
            max_received: SPEC_MAX_RECEIVED,
            max_frames: SPEC_MAX_FRAMES,
            remaining_bytes: SPEC_MAX_RECEIVED,
            remaining_frames: SPEC_MAX_FRAMES,
            lenient: true,
            project_thought: true,
            in_thought: false,
            last_non_json_line: None,
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn last_stdout_note(&self) -> Option<String> {
        self.last_non_json_line.clone()
    }

    async fn read_raw_line(&mut self) -> Result<(), ()> {
        let limit = self.remaining_bytes.min(self.max_frame);
        if limit <= self.line.len() {
            return Err(());
        }
        match &mut self.io {
            PeerIo::Socket(reader) => read_line(reader, &mut self.line, limit).await,
            #[cfg(target_os = "macos")]
            PeerIo::Pipes { reader, .. } => read_line(reader, &mut self.line, limit).await,
        }
    }

    pub(super) async fn next(&mut self) -> Result<Frame, ()> {
        let mut skipped_non_json = 0usize;
        loop {
            if self.remaining_frames == 0 {
                return Err(());
            }
            // Do NOT clear `self.line` before reading: a cancelled `read_until`
            // retains the partial line prefix in `self.line` across `select!`.
            self.read_raw_line().await?;
            let line_len = self.line.len();
            self.remaining_frames -= 1;
            self.remaining_bytes = self.remaining_bytes.saturating_sub(line_len);

            if self.lenient {
                let trimmed = std::str::from_utf8(&self.line).ok().map(str::trim);
                if trimmed.is_some_and(str::is_empty) {
                    self.line.clear();
                    continue;
                }
            }

            match serde_json::from_slice::<Frame>(&self.line) {
                Ok(frame) => {
                    self.line.clear();
                    return Ok(frame);
                }
                Err(_) if self.lenient => {
                    // Real ACP CLIs launched via npx/uvx/node often emit startup
                    // banners, warnings, or log lines to stdout. Record the last
                    // diagnostic line and skip up to 256 non-JSON lines cleanly.
                    let note = sanitize_error_text(&String::from_utf8_lossy(&self.line));
                    if !note.is_empty() {
                        self.last_non_json_line = Some(note);
                    }
                    self.line.clear();
                    skipped_non_json += 1;
                    if skipped_non_json >= 256 {
                        return Err(());
                    }
                }
                Err(_) => {
                    self.line.clear();
                    return Err(());
                }
            }
        }
    }

    async fn send(&mut self, frame: Value) -> Result<(), ()> {
        match &mut self.io {
            PeerIo::Socket(reader) => write_json_line(reader.get_mut(), &frame).await,
            #[cfg(target_os = "macos")]
            PeerIo::Pipes { writer, .. } => write_json_line(writer, &frame).await,
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn respond_permission(
        &mut self,
        rpc_id: Id,
        option_id: Option<&str>,
    ) -> Result<(), ()> {
        if matches!(&rpc_id, Id::String(s) if s.len() > 256) {
            return Err(());
        }
        let outcome = match option_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(opt) => json!({ "outcome": "selected", "optionId": opt }),
            None => json!({ "outcome": "cancelled" }),
        };
        self.send(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": { "outcome": outcome }
        }))
        .await
    }

    async fn deny(&mut self, method: &str, id: Id) -> Result<(), ()> {
        if matches!(&id, Id::String(s) if s.len() > 256) {
            return Err(());
        }
        let frame = if method == "session/request_permission" {
            json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
        } else {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not available"}})
        };
        self.send(frame).await
    }

    #[cfg(target_os = "macos")]
    pub(super) fn reset_budget(&mut self) {
        self.remaining_bytes = self.max_received;
        self.remaining_frames = self.max_frames;
        self.in_thought = false;
    }

    pub(super) async fn idle_frame(&mut self, frame: Frame) -> Result<(), ()> {
        match frame {
            Frame::Request { method, id, .. } => self.deny(&method, id).await,
            Frame::Notification { .. } => Ok(()),
            Frame::Result { .. } | Frame::Error { .. } => Err(()),
        }
    }

    async fn result_with_error<T: DeserializeOwned>(
        &mut self,
        expected: u64,
    ) -> Result<T, Option<String>> {
        loop {
            match self.next().await.map_err(|()| None)? {
                Frame::Result { id, result, .. } if id == expected => {
                    return serde_json::from_value(result).map_err(|_| None);
                }
                Frame::Error { id, error, .. } if id_matches_u64(&id, expected) => {
                    let msg = sanitize_error_text(&error.message);
                    let formatted = if msg.is_empty() {
                        format!("ACP error (code {})", error.code)
                    } else {
                        msg
                    };
                    return Err(Some(formatted));
                }
                frame => self.idle_frame(frame).await.map_err(|()| None)?,
            }
        }
    }

    pub(super) async fn initialize(&mut self) -> Result<(), ()> {
        let _ = self.initialize_with_info().await.map_err(|_| ())?;
        Ok(())
    }

    pub(super) async fn initialize_with_info(&mut self) -> Result<InitInfo, Option<String>> {
        self.send(json!({"jsonrpc":"2.0","id":INITIALIZE,"method":"initialize","params":{
            "protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}
        }}))
        .await
        .map_err(|()| None)?;
        let initialized = self.result_with_error::<Initialized>(INITIALIZE).await?;
        if !initialized.protocol_version.is_v1() {
            return Err(Some(format!(
                "Unsupported ACP protocol version: {}",
                initialized.protocol_version.display()
            )));
        }
        Ok(InitInfo {
            agent_name: initialized.agent_info.as_ref().and_then(|i| i.name.clone()),
            agent_version: initialized
                .agent_info
                .as_ref()
                .and_then(|i| i.version.clone()),
        })
    }

    pub(super) async fn open(&mut self, cwd: &str) -> Result<String, ()> {
        self.open_with_info(cwd)
            .await
            .map(|(session, _)| session)
            .map_err(|_| ())
    }

    pub(super) async fn open_with_info(
        &mut self,
        cwd: &str,
    ) -> Result<(String, InitInfo), Option<String>> {
        let info = self.initialize_with_info().await?;
        self.send(json!({"jsonrpc":"2.0","id":NEW,"method":"session/new","params":{"cwd":cwd,"mcpServers":[]}}))
            .await
            .map_err(|()| None)?;
        let session = self.result_with_error::<Session>(NEW).await?.session_id;
        if session.is_empty() || session.len() > 256 || session.chars().any(char::is_control) {
            return Err(Some("ACP agent returned an invalid session ID.".to_owned()));
        }
        Ok((session, info))
    }

    pub(super) async fn prompt(&mut self, id: u64, session: &str, text: &str) -> Result<(), ()> {
        self.send(
            json!({"jsonrpc":"2.0","id":id,"method":"session/prompt","params":{
                "sessionId":session,"prompt":[{"type":"text","text":text}]
            }}),
        )
        .await
    }

    pub(super) async fn cancel(&mut self, session: &str) -> Result<(), ()> {
        self.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}))
            .await
    }

    fn append_visible_text(&mut self, reply: &mut String, text: &str) -> Result<(), ()> {
        if text.is_empty() {
            return Ok(());
        }
        let closing = if self.in_thought { "</think>\n" } else { "" };
        if closing.len() + text.len() > self.max_reply.saturating_sub(reply.len()) {
            return Err(());
        }
        if self.in_thought {
            reply.push_str(closing);
            self.in_thought = false;
        }
        reply.push_str(text);
        Ok(())
    }

    fn append_thought_text(&mut self, reply: &mut String, text: &str) {
        if !self.project_thought || text.is_empty() {
            return;
        }
        let opening = if !self.in_thought { "<think>" } else { "" };
        if opening.len() + text.len() <= self.max_reply.saturating_sub(reply.len()) {
            if !self.in_thought {
                reply.push_str(opening);
                self.in_thought = true;
            }
            reply.push_str(text);
        }
    }

    fn close_thought_if_open(&mut self, reply: &mut String) {
        if self.in_thought {
            if "</think>".len() <= self.max_reply.saturating_sub(reply.len()) {
                reply.push_str("</think>");
            }
            self.in_thought = false;
        }
    }

    pub(super) async fn process(
        &mut self,
        frame: Frame,
        prompt_id: u64,
        session: &str,
        reply: &mut String,
    ) -> Result<Option<StopReason>, ()> {
        match frame {
            Frame::Request { method, id, .. } => self.deny(&method, id).await?,
            Frame::Notification { method, params, .. } if method == "session/update" => {
                let update: StrictUpdate =
                    serde_json::from_value(params.ok_or(())?).map_err(|_| ())?;
                if update.session_id == session {
                    match update.update {
                        StrictSessionUpdate::AgentMessageChunk {
                            content: StrictContent::Text { text },
                        } => {
                            self.append_visible_text(reply, &text)?;
                        }
                        StrictSessionUpdate::AgentThoughtChunk {
                            content: StrictContent::Text { text },
                        } => {
                            self.append_thought_text(reply, &text);
                        }
                        _ => (),
                    }
                }
            }
            Frame::Notification { .. } => (),
            Frame::Result { id, result, .. } if id == prompt_id => {
                self.close_thought_if_open(reply);
                let response: PromptResult = serde_json::from_value(result).map_err(|_| ())?;
                return Ok(Some(response.stop_reason));
            }
            _ => return Err(()),
        }
        Ok(None)
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn process_session_frame(
        &mut self,
        frame: Frame,
        prompt_id: u64,
        session: &str,
        reply: &mut String,
    ) -> Result<ProcessOutcome, ()> {
        if !self.lenient {
            if let Frame::Error { id, error, .. } = &frame
                && id_matches_u64(id, prompt_id)
            {
                let msg = sanitize_error_text(&error.message);
                let formatted = if msg.is_empty() {
                    format!("ACP error (code {})", error.code)
                } else {
                    msg
                };
                return Ok(ProcessOutcome::RpcError(formatted));
            }
            return match self.process(frame, prompt_id, session, reply).await? {
                Some(reason) => Ok(ProcessOutcome::Completed(reason)),
                None => Ok(ProcessOutcome::Continue),
            };
        }

        // Spec-mode: defensive ACP v1 frame handling matching Electron's AcpContentMapper & AcpPermissionBridge.
        match frame {
            Frame::Request { method, id, params, .. } => {
                if method == "session/request_permission" {
                    if let Some(prompt) = parse_permission_prompt(id.clone(), params.as_ref()) {
                        return Ok(ProcessOutcome::PermissionRequest(prompt));
                    }
                }
                self.deny(&method, id).await?;
                Ok(ProcessOutcome::Continue)
            }
            Frame::Notification { method, params, .. } if method == "session/update" => {
                let Some(params) = params else {
                    return Ok(ProcessOutcome::Continue);
                };
                let Some(sid) = params.get("sessionId").and_then(Value::as_str) else {
                    return Ok(ProcessOutcome::Continue);
                };
                if sid != session {
                    return Ok(ProcessOutcome::Continue);
                }
                let Some(update) = params.get("update").and_then(Value::as_object) else {
                    return Ok(ProcessOutcome::Continue);
                };
                let kind = update
                    .get("sessionUpdate")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match kind {
                    "agent_message_chunk" => {
                        if let Some(text) = extract_content_text(update.get("content")) {
                            let _ = self.append_visible_text(reply, &text);
                        }
                    }
                    "agent_thought_chunk" => {
                        if let Some(text) = extract_content_text(update.get("content")) {
                            self.append_thought_text(reply, &text);
                        }
                    }
                    "tool_call" | "tool_call_update" => {
                        if let Some(tool) = parse_tool_update(update) {
                            return Ok(ProcessOutcome::ToolActivity(tool));
                        }
                    }
                    _ => {}
                }
                Ok(ProcessOutcome::Continue)
            }
            Frame::Notification { .. } => Ok(ProcessOutcome::Continue),
            Frame::Result { id, result, .. } if id == prompt_id => {
                self.close_thought_if_open(reply);
                let stop_reason = serde_json::from_value::<PromptResult>(result)
                    .map(|r| r.stop_reason)
                    .unwrap_or(StopReason::EndTurn);
                Ok(ProcessOutcome::Completed(stop_reason))
            }
            Frame::Error { id, error, .. } if id_matches_u64(&id, prompt_id) => {
                self.close_thought_if_open(reply);
                let msg = sanitize_error_text(&error.message);
                let formatted = if msg.is_empty() {
                    format!("ACP error (code {})", error.code)
                } else {
                    msg
                };
                Ok(ProcessOutcome::RpcError(formatted))
            }
            Frame::Result { .. } | Frame::Error { .. } => Ok(ProcessOutcome::Continue),
        }
    }
}

#[cfg(target_os = "macos")]
fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let val = content?;
    if let Some(arr) = val.as_array() {
        let joined = arr
            .iter()
            .filter_map(|item| extract_content_text(Some(item)))
            .collect::<Vec<_>>()
            .join("");
        return (!joined.is_empty()).then_some(joined);
    }
    let obj = val.as_object()?;
    match obj.get("type").and_then(Value::as_str) {
        Some("text") => obj.get("text").and_then(Value::as_str).map(str::to_owned),
        Some("resource_link") => obj.get("uri").and_then(Value::as_str).map(str::to_owned),
        Some("resource") => obj
            .get("resource")
            .and_then(|r| r.get("text").and_then(Value::as_str))
            .map(str::to_owned),
        _ => obj.get("text").and_then(Value::as_str).map(str::to_owned),
    }
}

#[cfg(target_os = "macos")]
fn summarize_tool_detail(obj: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(locs) = obj.get("locations").and_then(Value::as_array) {
        let paths: Vec<&str> = locs
            .iter()
            .filter_map(|l| l.get("path").and_then(Value::as_str))
            .take(3)
            .collect();
        if !paths.is_empty() {
            return Some(sanitize_error_text(&paths.join(", ")));
        }
    }
    if let Some(raw_input) = obj.get("rawInput") {
        if let Some(cmd) = raw_input.get("command").and_then(Value::as_str) {
            let clean = sanitize_error_text(cmd);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
        if let Ok(s) = serde_json::to_string(raw_input) {
            let clean = sanitize_error_text(&s);
            if !clean.is_empty() && clean != "{}" && clean != "null" {
                return Some(clean);
            }
        }
    }
    if let Some(raw_output) = obj.get("rawOutput") {
        if let Some(s) = raw_output.as_str() {
            let clean = sanitize_error_text(s);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn parse_tool_update(update: &serde_json::Map<String, Value>) -> Option<ToolUpdate> {
    let call_id = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let title = update
        .get("title")
        .or_else(|| update.get("name"))
        .and_then(Value::as_str)
        .map(sanitize_error_text)
        .filter(|s| !s.is_empty());
    let kind = update
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("other")
        .to_owned();
    let status = match update.get("status").and_then(Value::as_str) {
        Some("completed") => "succeeded",
        Some("failed") | Some("error") => "failed",
        Some("in_progress") => "running",
        Some("pending") | None => "requested",
        _ => "running",
    }
    .to_owned();
    let detail = summarize_tool_detail(update);
    Some(ToolUpdate {
        call_id,
        title,
        kind,
        status,
        detail,
    })
}

#[cfg(target_os = "macos")]
fn parse_permission_prompt(rpc_id: Id, params: Option<&Value>) -> Option<PermissionPrompt> {
    let obj = params?.as_object()?;
    let options_arr = obj.get("options")?.as_array()?;
    let options: Vec<PermissionOptionInfo> = options_arr
        .iter()
        .filter_map(|opt| {
            let option_id = opt.get("optionId")?.as_str()?.trim();
            if option_id.is_empty() {
                return None;
            }
            let name = opt
                .get("name")
                .and_then(Value::as_str)
                .map(sanitize_error_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| option_id.to_owned());
            let kind = opt
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("allow_once")
                .to_owned();
            Some(PermissionOptionInfo {
                option_id: option_id.to_owned(),
                name,
                kind,
            })
        })
        .collect();
    if options.is_empty() {
        return None;
    }
    let tool = obj.get("toolCall").and_then(Value::as_object);
    let tool_call_id = tool
        .and_then(|t| t.get("toolCallId").and_then(Value::as_str))
        .unwrap_or("tool")
        .to_owned();
    let title = tool
        .and_then(|t| {
            t.get("title")
                .or_else(|| t.get("name"))
                .and_then(Value::as_str)
        })
        .map(sanitize_error_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tool_call_id.clone());
    let kind = tool
        .and_then(|t| t.get("kind").and_then(Value::as_str))
        .unwrap_or("other")
        .to_owned();
    let detail = tool.and_then(summarize_tool_detail);
    Some(PermissionPrompt {
        rpc_id,
        tool_call_id,
        title,
        kind,
        detail,
        options,
    })
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn parses_jsonrpc_error_frame() {
        let raw = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#;
        let frame: Frame = serde_json::from_str(raw).expect("error frame should deserialize");
        match frame {
            Frame::Error { id, error, .. } => {
                assert!(id_matches_u64(&id, 2));
                assert_eq!(error.code, -32000);
                assert_eq!(error.message, "Authentication required");
            }
            _ => panic!("expected Frame::Error"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_permission_request_and_tool_updates() {
        let params = json!({
            "sessionId": "s1",
            "toolCall": {
                "toolCallId": "tc-1",
                "title": "Run shell command",
                "kind": "execute",
                "rawInput": { "command": "git status" }
            },
            "options": [
                { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "reject-once", "name": "Reject", "kind": "reject_once" }
            ]
        });
        let prompt = parse_permission_prompt(Id::Number(9), Some(&params)).unwrap();
        assert_eq!(prompt.title, "Run shell command");
        assert_eq!(prompt.kind, "execute");
        assert_eq!(prompt.detail.as_deref(), Some("git status"));
        assert_eq!(prompt.options.len(), 2);

        let tool_update = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-1",
            "title": "Read file",
            "kind": "read",
            "status": "completed",
            "locations": [{ "path": "src/main.rs" }]
        });
        let parsed = parse_tool_update(tool_update.as_object().unwrap()).unwrap();
        assert_eq!(parsed.call_id, "tc-1");
        assert_eq!(parsed.status, "succeeded");
        assert_eq!(parsed.detail.as_deref(), Some("src/main.rs"));
    }
}
