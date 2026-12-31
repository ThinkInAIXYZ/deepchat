use dim_agent_capabilities::host::ModalityConnection;
use dim_agent_types::{ModelId, ModelProtocol};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub type AdapterFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AdapterError>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdapterOperation {
    pub category: String,
    pub operation: String,
    pub params_schema: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobFile {
    pub name: String,
    pub media_type: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub task_id: String,
    pub category: String,
    pub operation: String,
    pub model: ModelId,
    pub params: Value,
    pub files: Vec<JobFile>,
    pub work_dir: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submitted {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_handle: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterOutput {
    #[serde(default)]
    pub files: Vec<JobFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterErrorCode {
    InvalidInput,
    Unavailable,
    ProviderError,
}
impl AdapterErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::Unavailable => "unavailable",
            Self::ProviderError => "provider_error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterError {
    pub code: AdapterErrorCode,
    pub message: String,
}
impl AdapterError {
    pub fn new(code: AdapterErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(AdapterErrorCode::InvalidInput, message)
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(AdapterErrorCode::Unavailable, message)
    }
    pub fn provider_error(message: impl Into<String>) -> Self {
        Self::new(AdapterErrorCode::ProviderError, message)
    }
}
impl std::fmt::Display for AdapterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for AdapterError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteCancel {
    Cancelled,
    Unsupported,
    AlreadyFinished,
}
impl RemoteCancel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Unsupported => "unsupported",
            Self::AlreadyFinished => "already_finished",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterProgress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone)]
pub struct ProgressSink(Arc<dyn Fn(AdapterProgress) + Send + Sync>);
impl ProgressSink {
    pub fn new(sink: impl Fn(AdapterProgress) + Send + Sync + 'static) -> Self {
        Self(Arc::new(sink))
    }
    pub fn none() -> Self {
        Self(Arc::new(|_| {}))
    }
    pub fn send(&self, progress: AdapterProgress) {
        (self.0)(progress);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeFrame {
    pub kind: RealtimeFrameKind,
    pub data: Value,
}
impl RealtimeFrame {
    pub fn bytes(&self) -> Result<Vec<u8>, AdapterError> {
        match self.kind {
            RealtimeFrameKind::Text | RealtimeFrameKind::Control => serde_json::to_vec(&self.data)
                .map_err(|error| {
                    AdapterError::invalid_input(format!("The frame cannot be encoded: {error}"))
                }),
            RealtimeFrameKind::Audio => {
                let encoded = self.data.as_str().ok_or_else(|| {
                    AdapterError::invalid_input("An audio frame's data is a base64 string")
                })?;
                use base64::Engine as _;
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| AdapterError::invalid_input("An audio frame's data is not base64"))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RealtimeFrameKind {
    Text,
    Audio,
    Control,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealtimeTransport {
    Relay,
    Direct,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeConnection {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ice_servers: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug)]
pub struct RealtimeOpened {
    pub channel_id: String,
    pub transport: RealtimeTransport,
    pub connection: Option<RealtimeConnection>,
}

pub enum RealtimeEvent {
    Event(Value),
    Ended(RealtimeEnd),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RealtimeEnd {
    Provider,
    Error(String),
}

pub trait ModalityAdapter: Send + Sync + 'static {
    fn available(&self) -> bool;
    fn categories(&self) -> Vec<String>;
    fn operations(&self, model: &ModelId, protocol: Option<ModelProtocol>)
    -> Vec<AdapterOperation>;
    fn submit(
        &self,
        job: Job,
        connection: ModalityConnection,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, Submitted>;
    fn wait(
        &self,
        task_id: &str,
        handle: Option<&str>,
        connection: ModalityConnection,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, AdapterOutput>;
    fn cancel_remote(
        &self,
        handle: &str,
        connection: ModalityConnection,
    ) -> AdapterFuture<'_, RemoteCancel>;
    fn realtime_open(
        &self,
        connection: ModalityConnection,
        params: Value,
        events: tokio::sync::mpsc::Sender<RealtimeEvent>,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, RealtimeOpened>;
    fn realtime_send(
        &self,
        channel_id: &str,
        frame: RealtimeFrame,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, ()>;
    fn realtime_close(&self, channel_id: &str) -> AdapterFuture<'_, ()>;
}
