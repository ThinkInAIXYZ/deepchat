use crate::errors::{LocalControlError, LocalControlErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const LOCAL_CONTROL_PROTOCOL_VERSION: u32 = 1;
pub const LOCAL_CONTROL_SURFACE_VERSION: u32 = 2;
pub const LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS: u64 = 30 * 60_000;
pub const LOCAL_CONTROL_MAX_JSON_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
pub const LOCAL_CONTROL_MAX_STREAM_RECORD_BYTES: usize = 20 * 1024 * 1024;
pub const LOCAL_CONTROL_DESCRIPTOR_FILENAME: &str = "local-control.json";
pub const LOCAL_CONTROL_RPC_PATH: &str = "/v1/rpc";
pub const LOCAL_CONTROL_STREAM_PATH: &str = "/v1/stream";
pub const LOCAL_CONTROL_UPLOAD_PATH: &str = "/v1/upload";
pub const LOCAL_CONTROL_METHOD_HEADER: &str = "x-deepchat-method";
pub const LOCAL_CONTROL_UPLOAD_REQUEST_HEADER: &str = "x-deepchat-upload-request";
pub const LOCAL_CONTROL_MAX_UPLOAD_REQUEST_HEADER_BYTES: usize = 4 * 1024;
pub const LOCAL_CONTROL_ARTIFACT_PATH_PREFIX: &str = "/v1/artifacts/";
pub const LOCAL_CONTROL_AGENT_TOKEN_ENV: &str = "DEEPCHAT_CLI_AGENT_TOKEN";

pub const MAX_SAFE_INTEGER_U64: u64 = 9_007_199_254_740_991;
pub const MAX_PID: i64 = 2_147_483_647;

pub fn is_valid_token(value: &str) -> bool {
    let len = value.len();
    (43..=256).contains(&len)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_valid_request_id(value: &str) -> bool {
    let len = value.len();
    (1..=128).contains(&len)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn is_valid_event_cursor(value: &str) -> bool {
    let len = value.len();
    if !(3..=128).contains(&len) {
        return false;
    }
    let Some((prefix, seq)) = value.split_once(':') else {
        return false;
    };
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return false;
    }
    is_canonical_nonneg_int(seq)
}

pub fn is_valid_method_name(value: &str) -> bool {
    let len = value.len();
    if !(3..=128).contains(&len) {
        return false;
    }
    let mut parts = value.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let mut count = 1usize;
    if !is_method_segment(first) {
        return false;
    }
    for segment in parts {
        if !is_method_segment(segment) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

fn is_method_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_lowercase() && bytes.all(|b| b.is_ascii_alphanumeric())
}

pub fn is_canonical_nonneg_int(value: &str) -> bool {
    if value == "0" {
        return true;
    }
    let mut bytes = value.bytes();
    match bytes.next() {
        Some(b'1'..=b'9') => bytes.all(|b| b.is_ascii_digit()),
        _ => false,
    }
}

pub fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum LocalControlEndpoint {
    Unix { path: String },
    Pipe { name: String },
}

impl LocalControlEndpoint {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Unix { path } => {
                if path.is_empty() || path.chars().count() > 4096 || path.contains('\0') {
                    return Err("Invalid Unix socket endpoint".into());
                }
            }
            Self::Pipe { name } => {
                if name.is_empty() || name.chars().count() > 1024 || name.contains('\0') {
                    return Err("Invalid named pipe endpoint".into());
                }
            }
        }
        Ok(())
    }

    pub fn address(&self) -> &str {
        match self {
            Self::Unix { path } => path,
            Self::Pipe { name } => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlDescriptor {
    pub protocol_version: u32,
    pub surface_version: u32,
    pub app_version: String,
    pub endpoint: LocalControlEndpoint,
    pub pid: u32,
    pub token: String,
    pub started_at: u64,
}

impl LocalControlDescriptor {
    pub fn validate(&self) -> Result<(), String> {
        if self.protocol_version != LOCAL_CONTROL_PROTOCOL_VERSION
            || self.surface_version != LOCAL_CONTROL_SURFACE_VERSION
        {
            return Err("Descriptor protocol/surface version mismatch".into());
        }
        if self.app_version.is_empty() || self.app_version.chars().count() > 128 {
            return Err("Invalid appVersion".into());
        }
        self.endpoint.validate()?;
        if self.pid == 0 || i64::from(self.pid) > MAX_PID {
            return Err("Invalid descriptor PID".into());
        }
        if !is_valid_token(&self.token) {
            return Err("Invalid descriptor token".into());
        }
        if self.started_at > MAX_SAFE_INTEGER_U64 {
            return Err("Invalid descriptor startedAt".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlRpcRequest {
    pub protocol_version: u32,
    pub surface_version: u32,
    pub id: String,
    pub method: String,
    #[serde(default = "default_empty_object")]
    pub params: Value,
}

fn default_empty_object() -> Value {
    json!({})
}

impl LocalControlRpcRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.protocol_version != LOCAL_CONTROL_PROTOCOL_VERSION
            || self.surface_version != LOCAL_CONTROL_SURFACE_VERSION
        {
            return Err("Invalid RPC request protocol/surface version".into());
        }
        if !is_valid_request_id(&self.id) {
            return Err("Invalid RPC request id".into());
        }
        if !is_valid_method_name(&self.method) {
            return Err("Invalid RPC request method".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlUploadBinding {
    pub size: u64,
    pub sha256: String,
}

impl LocalControlUploadBinding {
    pub fn validate(&self) -> Result<(), String> {
        if self.size == 0 || self.size > MAX_SAFE_INTEGER_U64 {
            return Err("Invalid upload binding size".into());
        }
        if !is_valid_sha256_hex(&self.sha256) {
            return Err("Invalid upload binding sha256".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlUploadRequest {
    pub protocol_version: u32,
    pub surface_version: u32,
    pub id: String,
    pub method: String,
    #[serde(default = "default_empty_object")]
    pub params: Value,
    pub upload: LocalControlUploadBinding,
}

impl LocalControlUploadRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.protocol_version != LOCAL_CONTROL_PROTOCOL_VERSION
            || self.surface_version != LOCAL_CONTROL_SURFACE_VERSION
        {
            return Err("Invalid upload request protocol/surface version".into());
        }
        if !is_valid_request_id(&self.id) {
            return Err("Invalid upload request id".into());
        }
        if !is_valid_method_name(&self.method) {
            return Err("Invalid upload request method".into());
        }
        self.upload.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlRpcSuccess {
    pub protocol_version: u32,
    pub surface_version: u32,
    pub id: String,
    pub ok: bool,
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlRpcFailure {
    pub protocol_version: u32,
    pub surface_version: u32,
    pub id: String,
    pub ok: bool,
    pub error: LocalControlError,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocalControlRpcResponse {
    Success(LocalControlRpcSuccess),
    Failure(LocalControlRpcFailure),
}

impl LocalControlRpcResponse {
    pub fn success(id: impl Into<String>, result: Value) -> Self {
        Self::Success(LocalControlRpcSuccess {
            protocol_version: LOCAL_CONTROL_PROTOCOL_VERSION,
            surface_version: LOCAL_CONTROL_SURFACE_VERSION,
            id: id.into(),
            ok: true,
            result,
        })
    }

    pub fn failure(id: impl Into<String>, error: LocalControlError) -> Self {
        Self::Failure(LocalControlRpcFailure {
            protocol_version: LOCAL_CONTROL_PROTOCOL_VERSION,
            surface_version: LOCAL_CONTROL_SURFACE_VERSION,
            id: id.into(),
            ok: false,
            error,
        })
    }

    pub fn failure_simple(
        id: impl Into<String>,
        code: LocalControlErrorCode,
        message: impl Into<String>,
        retriable: bool,
    ) -> Self {
        Self::failure(
            id,
            LocalControlError {
                code,
                message: message.into(),
                retriable,
                details: None,
            },
        )
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Success(_))
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Success(s) => &s.id,
            Self::Failure(f) => &f.id,
        }
    }

    pub fn parse_value(value: Value) -> Result<Self, String> {
        let ok = value
            .as_object()
            .and_then(|obj| obj.get("ok"))
            .and_then(Value::as_bool)
            .ok_or_else(|| "Response missing boolean 'ok' field".to_string())?;
        if ok {
            let parsed: LocalControlRpcSuccess =
                serde_json::from_value(value).map_err(|e| e.to_string())?;
            if parsed.protocol_version != LOCAL_CONTROL_PROTOCOL_VERSION
                || parsed.surface_version != LOCAL_CONTROL_SURFACE_VERSION
                || !parsed.ok
                || !is_valid_request_id(&parsed.id)
            {
                return Err("Invalid success response envelope".into());
            }
            Ok(Self::Success(parsed))
        } else {
            let parsed: LocalControlRpcFailure =
                serde_json::from_value(value).map_err(|e| e.to_string())?;
            if parsed.protocol_version != LOCAL_CONTROL_PROTOCOL_VERSION
                || parsed.surface_version != LOCAL_CONTROL_SURFACE_VERSION
                || parsed.ok
                || !is_valid_request_id(&parsed.id)
            {
                return Err("Invalid failure response envelope".into());
            }
            parsed.error.validate()?;
            Ok(Self::Failure(parsed))
        }
    }

    pub fn to_json_value(&self) -> Value {
        match self {
            Self::Success(s) => serde_json::to_value(s).unwrap_or(Value::Null),
            Self::Failure(f) => serde_json::to_value(f).unwrap_or(Value::Null),
        }
    }
}

impl Serialize for LocalControlRpcResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Success(s) => s.serialize(serializer),
            Self::Failure(f) => f.serialize(serializer),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalControlEventEnvelope {
    pub protocol_version: u32,
    pub surface_version: u32,
    pub sequence: u64,
    pub timestamp: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub event: String,
    pub data: Value,
}

impl LocalControlEventEnvelope {
    pub fn validate(&self) -> Result<(), String> {
        if self.protocol_version != LOCAL_CONTROL_PROTOCOL_VERSION
            || self.surface_version != LOCAL_CONTROL_SURFACE_VERSION
        {
            return Err("Invalid event envelope version".into());
        }
        if self.sequence > MAX_SAFE_INTEGER_U64 || self.timestamp > MAX_SAFE_INTEGER_U64 {
            return Err("Event envelope sequence/timestamp out of range".into());
        }
        if let Some(req_id) = &self.request_id
            && !is_valid_request_id(req_id)
        {
            return Err("Invalid event envelope requestId".into());
        }
        if let Some(run_id) = &self.run_id
            && (run_id.is_empty() || run_id.chars().count() > 128)
        {
            return Err("Invalid event envelope runId".into());
        }
        if let Some(cursor) = &self.cursor
            && !is_valid_event_cursor(cursor)
        {
            return Err("Invalid event envelope cursor".into());
        }
        if self.event.is_empty() || self.event.chars().count() > 128 {
            return Err("Invalid event envelope name".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocalControlStreamRecord {
    Event(LocalControlEventEnvelope),
    Response(LocalControlRpcResponse),
}

impl LocalControlStreamRecord {
    pub fn parse_value(value: Value) -> Result<Self, String> {
        let Some(obj) = value.as_object() else {
            return Err("Stream record must be a JSON object".into());
        };
        if obj.contains_key("ok") {
            LocalControlRpcResponse::parse_value(value).map(Self::Response)
        } else {
            let event: LocalControlEventEnvelope =
                serde_json::from_value(value).map_err(|e| e.to_string())?;
            event.validate()?;
            Ok(Self::Event(event))
        }
    }
}
