use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

const MAX_FRAME: usize = 256 * 1024;
const MAX_REPLY: usize = 256 * 1024;
const MAX_RECEIVED: usize = 4 * 1024 * 1024;
const MAX_FRAMES: usize = 4096;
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
    reader
        .take((limit - bytes.len()) as u64)
        .read_until(b'\n', bytes)
        .await
        .map_err(|_| ())?;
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
    // Includes JSON escaping of up to 256 KiB of accumulated ACP reply text.
    if bytes.len() > 2 * 1024 * 1024 {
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

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(i64),
    String(String),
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
        #[serde(rename = "params")]
        _params: Option<serde::de::IgnoredAny>,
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
struct Initialized {
    protocol_version: u16,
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
struct Update {
    session_id: String,
    update: SessionUpdate,
}
#[derive(Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
enum SessionUpdate {
    AgentMessageChunk {
        content: Content,
    },
    #[serde(other)]
    Other,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Content {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

pub(super) struct Peer {
    io: BufReader<UnixStream>,
    line: Vec<u8>,
    remaining_bytes: usize,
    remaining_frames: usize,
}

impl Peer {
    pub(super) fn new(stream: UnixStream) -> Self {
        Self {
            io: BufReader::new(stream),
            line: Vec::new(),
            remaining_bytes: MAX_RECEIVED,
            remaining_frames: MAX_FRAMES,
        }
    }

    pub(super) async fn next(&mut self) -> Result<Frame, ()> {
        if self.remaining_frames == 0 {
            return Err(());
        }
        read_line(
            &mut self.io,
            &mut self.line,
            self.remaining_bytes.min(MAX_FRAME),
        )
        .await?;
        self.remaining_frames -= 1;
        self.remaining_bytes -= self.line.len();
        let frame = serde_json::from_slice(&self.line).map_err(|_| ());
        self.line.clear();
        frame
    }

    async fn send(&mut self, frame: Value) -> Result<(), ()> {
        write_json_line(self.io.get_mut(), &frame).await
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
        self.remaining_bytes = MAX_RECEIVED;
        self.remaining_frames = MAX_FRAMES;
    }

    pub(super) async fn idle_frame(&mut self, frame: Frame) -> Result<(), ()> {
        match frame {
            Frame::Request { method, id, .. } => self.deny(&method, id).await,
            Frame::Notification { .. } => Ok(()),
            Frame::Result { .. } => Err(()),
        }
    }

    async fn result<T: DeserializeOwned>(&mut self, expected: u64) -> Result<T, ()> {
        loop {
            match self.next().await? {
                Frame::Result { id, result, .. } if id == expected => {
                    return serde_json::from_value(result).map_err(|_| ());
                }
                frame => self.idle_frame(frame).await?,
            }
        }
    }

    pub(super) async fn initialize(&mut self) -> Result<(), ()> {
        self.send(json!({"jsonrpc":"2.0","id":INITIALIZE,"method":"initialize","params":{
            "protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}
        }})).await?;
        if self
            .result::<Initialized>(INITIALIZE)
            .await?
            .protocol_version
            != 1
        {
            return Err(());
        }
        Ok(())
    }

    pub(super) async fn open(&mut self, cwd: &str) -> Result<String, ()> {
        self.initialize().await?;
        self.send(json!({"jsonrpc":"2.0","id":NEW,"method":"session/new","params":{"cwd":cwd,"mcpServers":[]}})).await?;
        let session = self.result::<Session>(NEW).await?.session_id;
        if session.is_empty() || session.len() > 256 || session.chars().any(char::is_control) {
            return Err(());
        }
        Ok(session)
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
                let update: Update = serde_json::from_value(params.ok_or(())?).map_err(|_| ())?;
                if update.session_id == session
                    && let SessionUpdate::AgentMessageChunk {
                        content: Content::Text { text },
                    } = update.update
                {
                    if text.len() > MAX_REPLY - reply.len() {
                        return Err(());
                    }
                    reply.push_str(&text);
                }
            }
            Frame::Notification { .. } => (),
            Frame::Result { id, result, .. } if id == prompt_id => {
                let response: PromptResult = serde_json::from_value(result).map_err(|_| ())?;
                return Ok(Some(response.stop_reason));
            }
            _ => return Err(()),
        }
        Ok(None)
    }
}
