use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const FEATURE_AGENT_DRIVERS_V1: &str = "agent.drivers.v1";
pub const SERVICE_EXTERNAL_AGENT_PREFIX: &str = "externalAgent@";
pub const SERVICE_EXTERNAL_TURN_SINK: &str = "externalTurnSink";
pub const MAX_DRIVER_ID_LEN: usize = 48;

pub fn is_valid_driver_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_DRIVER_ID_LEN
        && id
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

pub fn external_agent_service_name(driver_id: &str) -> Result<String, ExternalAgentError> {
    if !is_valid_driver_id(driver_id) {
        return Err(ExternalAgentError::InvalidInput {
            message: format!(
                "driver_id `{driver_id}` must match [a-z0-9-] and be at most {MAX_DRIVER_ID_LEN} bytes"
            ),
        });
    }
    Ok(format!("{SERVICE_EXTERNAL_AGENT_PREFIX}{driver_id}"))
}

pub fn parse_external_agent_service_name(service_name: &str) -> Option<&str> {
    let driver_id = service_name.strip_prefix(SERVICE_EXTERNAL_AGENT_PREFIX)?;
    is_valid_driver_id(driver_id).then_some(driver_id)
}

pub fn validate_utf8_path(path: &str) -> Result<(), ExternalAgentError> {
    if path.is_empty() {
        return Err(ExternalAgentError::InvalidInput {
            message: "path must not be empty".into(),
        });
    }
    if path.contains('\0') {
        return Err(ExternalAgentError::InvalidInput {
            message: "path must not contain NUL bytes".into(),
        });
    }
    if path.starts_with(r"\\?\") {
        return Err(ExternalAgentError::InvalidInput {
            message: "path must not use the Windows verbatim \\\\?\\ prefix".into(),
        });
    }
    Ok(())
}

pub fn normalize_utf8_path(path: &str) -> Result<String, ExternalAgentError> {
    let normalized = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = path.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        path.to_owned()
    };
    validate_utf8_path(&normalized)?;
    Ok(normalized)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalAgentError {
    #[error("{message}")]
    NotInstalled { message: String },
    #[error("{message}")]
    AuthRequired { message: String },
    #[error("{message}")]
    InvalidInput { message: String },
    #[error("{message}")]
    Unsupported { message: String },
    #[error("{message}")]
    AlreadyRunning { message: String },
    #[error("{message}")]
    TurnInactive { message: String },
    #[error("{message}")]
    RevisionConflict { message: String },
    #[error("{message}")]
    ProcessFailed { message: String },
    #[error("{message}")]
    CleanupTimeout { message: String },
    #[error("{message}")]
    Unavailable { message: String },
}

impl ExternalAgentError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotInstalled { .. } => "not_installed",
            Self::AuthRequired { .. } => "auth_required",
            Self::InvalidInput { .. } => "invalid_input",
            Self::Unsupported { .. } => "unsupported",
            Self::AlreadyRunning { .. } => "already_running",
            Self::TurnInactive { .. } => "turn_inactive",
            Self::RevisionConflict { .. } => "revision_conflict",
            Self::ProcessFailed { .. } => "process_failed",
            Self::CleanupTimeout { .. } => "cleanup_timeout",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::NotInstalled { message }
            | Self::AuthRequired { message }
            | Self::InvalidInput { message }
            | Self::Unsupported { message }
            | Self::AlreadyRunning { message }
            | Self::TurnInactive { message }
            | Self::RevisionConflict { message }
            | Self::ProcessFailed { message }
            | Self::CleanupTimeout { message }
            | Self::Unavailable { message } => message,
        }
    }

    pub fn from_bridge(error: &rutis_bridge::session::Error) -> Self {
        if let Some(data) = error.data()
            && let Ok(decoded) = serde_json::from_value::<Self>(data)
        {
            return decoded;
        }
        let message = error
            .data()
            .and_then(|value| {
                value
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| error.to_string());
        match error.code() {
            Some("not_installed") => Self::NotInstalled { message },
            Some("auth_required") => Self::AuthRequired { message },
            Some("invalid_input" | "bad_argument") => Self::InvalidInput { message },
            Some("unsupported" | "no_method") => Self::Unsupported { message },
            Some("already_running") => Self::AlreadyRunning { message },
            Some("turn_inactive") => Self::TurnInactive { message },
            Some("revision_conflict") => Self::RevisionConflict { message },
            Some("process_failed") => Self::ProcessFailed { message },
            Some("cleanup_timeout") => Self::CleanupTimeout { message },
            Some("unavailable" | "service_not_found") => Self::Unavailable { message },
            _ => match error {
                rutis_bridge::session::Error::Transport(_) => Self::Unavailable { message },
                rutis_bridge::session::Error::Remote { name, .. } if name == "ServiceNotFound" => {
                    Self::Unavailable { message }
                }
                _ => Self::ProcessFailed { message },
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DescribeRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DescribeReply {
    pub driver_id: String,
    pub display_name: String,
    pub description: String,
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_domains: Vec<String>,
    pub multi_root_cwd: bool,
    pub subagents: bool,
    #[serde(default)]
    pub prior_history: bool,
}

impl DescribeReply {
    pub fn validate(&self, expected_driver_id: &str) -> Result<(), ExternalAgentError> {
        if !is_valid_driver_id(&self.driver_id) {
            return Err(ExternalAgentError::InvalidInput {
                message: format!("invalid driver_id `{}`", self.driver_id),
            });
        }
        if self.driver_id != expected_driver_id {
            return Err(ExternalAgentError::InvalidInput {
                message: format!(
                    "driver_id `{}` does not match service suffix `{expected_driver_id}`",
                    self.driver_id
                ),
            });
        }
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(ExternalAgentError::Unsupported {
                message: format!(
                    "unsupported external agent protocol version {}; expected {PROTOCOL_VERSION}",
                    self.protocol_version
                ),
            });
        }
        if self.display_name.trim().is_empty() {
            return Err(ExternalAgentError::InvalidInput {
                message: "displayName must not be empty".into(),
            });
        }
        if self
            .config_domains
            .iter()
            .any(|domain| domain.trim().is_empty())
        {
            return Err(ExternalAgentError::InvalidInput {
                message: "configDomains entries must not be empty".into(),
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeRequest {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityState {
    Ready,
    NotInstalled,
    AuthRequired,
    Misconfigured,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalModelEntry {
    pub model_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeReply {
    pub availability: AvailabilityState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ExternalModelEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionContext {
    pub env: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_roots: Vec<String>,
}

impl ExecutionContext {
    pub fn validate(&self) -> Result<(), ExternalAgentError> {
        if self.env.trim().is_empty() {
            return Err(ExternalAgentError::InvalidInput {
                message: "execution.env must not be empty".into(),
            });
        }
        validate_utf8_path(&self.cwd)?;
        for root in &self.additional_roots {
            validate_utf8_path(root)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EphemeralMcpEndpoint {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalHistoryRole {
    User,
    Assistant,
    ToolResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalHistoryPart {
    #[serde(rename_all = "camelCase")]
    Text { text: String },
    #[serde(rename_all = "camelCase")]
    Image {
        source: dim_agent_types::ImageSource,
    },
    #[serde(rename_all = "camelCase")]
    ToolUse {
        call_id: String,
        name: String,
        input: dim_agent_types::JsonObject,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        call_id: String,
        content: dim_agent_types::ToolContent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalHistoryMessage {
    pub role: ExternalHistoryRole,
    pub parts: Vec<ExternalHistoryPart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRunRequest {
    pub session_id: String,
    pub turn_id: String,
    pub input: dim_agent_types::UserInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub permission_preset: dim_agent_types::PermissionPreset,
    pub execution: ExecutionContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_token: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_history: Vec<ExternalHistoryMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ephemeral_mcp_servers: Vec<EphemeralMcpEndpoint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRunReply {
    pub outcome: TurnOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCloseRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCloseReply {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigScope {
    User,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigListRequest {
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigEntry {
    pub id: String,
    pub name: String,
    pub scope: ConfigScope,
    pub enabled: bool,
    pub editable: bool,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redacted_fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigListReply {
    pub revision: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<ConfigEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigPatchRequest {
    pub domain: String,
    pub scope: ConfigScope,
    pub entry_id: String,
    pub patch: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigPatchReply {
    pub revision: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressKind {
    Text,
    Thinking,
    ToolOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmitProgressRequest {
    pub turn_id: String,
    pub kind: ProgressKind,
    pub part_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub delta: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmitProgressReply {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalToolCallResult {
    pub call_id: String,
    pub result: dim_agent_types::ToolResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalStepFact {
    #[serde(rename_all = "camelCase")]
    Thinking { delta: String },
    #[serde(rename_all = "camelCase")]
    Text { delta: String },
    #[serde(rename_all = "camelCase")]
    ToolUseStart { call_id: String, name: String },
    #[serde(rename_all = "camelCase")]
    ToolCall {
        calls: Vec<dim_agent_types::ToolCall>,
    },
    #[serde(rename_all = "camelCase")]
    ToolCompleted {
        call_id: String,
        result: dim_agent_types::ToolResult,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        results: Vec<ExternalToolCallResult>,
    },
    #[serde(rename_all = "camelCase")]
    ModelUsage { usage: dim_agent_types::Usage },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitBatchRequest {
    pub turn_id: String,
    pub events: Vec<ExternalStepFact>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitBatchReply {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalApprovalDecision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestApprovalRequest {
    pub turn_id: String,
    pub call: dim_agent_types::ApprovalCallData,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestApprovalReply {
    pub decision: ExternalApprovalDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn default_allow_custom() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default = "default_allow_custom")]
    pub allow_custom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionAnswer {
    pub question_id: String,
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestQuestionRequest {
    pub turn_id: String,
    pub questions: Vec<QuestionItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestQuestionReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<QuestionAnswer>>,
    #[serde(default)]
    pub declined: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn driver_id_validation_enforces_charset_and_length() {
        assert!(is_valid_driver_id("mock"));
        assert!(is_valid_driver_id("ext-agent-1"));
        assert!(is_valid_driver_id(&"a".repeat(MAX_DRIVER_ID_LEN)));
        assert!(!is_valid_driver_id(""));
        assert!(!is_valid_driver_id(&"a".repeat(MAX_DRIVER_ID_LEN + 1)));
        assert!(!is_valid_driver_id("Mock"));
        assert!(!is_valid_driver_id("mock_agent"));
        assert!(!is_valid_driver_id("mock/agent"));
        assert!(!is_valid_driver_id("mock@agent"));
        assert_eq!(
            parse_external_agent_service_name("externalAgent@mock-1"),
            Some("mock-1")
        );
        assert_eq!(parse_external_agent_service_name("externalAgent@Bad"), None);
        assert_eq!(parse_external_agent_service_name("other@mock"), None);
    }

    #[test]
    fn path_validation_rejects_verbatim_prefix_and_nul() {
        assert!(validate_utf8_path("/tmp/project").is_ok());
        assert!(validate_utf8_path(r"D:\code\project").is_ok());
        assert!(validate_utf8_path("").is_err());
        assert!(validate_utf8_path("/tmp/a\0b").is_err());
        assert!(validate_utf8_path(r"\\?\D:\code\project").is_err());
        assert_eq!(
            normalize_utf8_path(r"\\?\D:\code\project").unwrap(),
            r"D:\code\project"
        );
        assert_eq!(
            normalize_utf8_path(r"\\?\UNC\server\share\dir").unwrap(),
            r"\\server\share\dir"
        );
    }

    #[test]
    fn deny_unknown_fields_and_forged_core_domains_are_rejected() {
        assert!(
            serde_json::from_value::<DescribeRequest>(json!({ "extra": true })).is_err(),
            "DescribeRequest must reject unknown fields"
        );
        assert!(
            serde_json::from_value::<TurnRunRequest>(json!({
                "sessionId": "s1",
                "turnId": "t1",
                "branchId": "forged",
                "input": { "content": [{ "type": "text", "text": "hi" }] },
                "permissionPreset": "read-only",
                "execution": { "env": "local", "cwd": "/tmp" }
            }))
            .is_err(),
            "TurnRunRequest must reject branchId and unknown fields"
        );
        assert!(
            serde_json::from_value::<CommitBatchRequest>(json!({
                "turnId": "t1",
                "sessionId": "forged",
                "events": []
            }))
            .is_err(),
            "CommitBatchRequest must reject sessionId"
        );
        assert!(
            serde_json::from_value::<EmitProgressRequest>(json!({
                "turnId": "t1",
                "branchId": "forged",
                "kind": "text",
                "partId": "p1",
                "delta": "hi"
            }))
            .is_err(),
            "EmitProgressRequest must reject branchId"
        );
        for forged in [
            json!({ "kind": "input/message", "text": "forged" }),
            json!({ "kind": "input_message", "text": "forged" }),
            json!({ "kind": "permission/changed", "policy": {} }),
            json!({ "kind": "permission_changed", "policy": {} }),
            json!({ "kind": "session/forked" }),
            json!({ "kind": "turn_end", "status": "completed" }),
        ] {
            assert!(
                serde_json::from_value::<ExternalStepFact>(forged.clone()).is_err(),
                "forged step fact {forged} must be rejected"
            );
        }
    }

    #[test]
    fn external_step_facts_round_trip_in_camel_case() {
        let batch = CommitBatchRequest {
            turn_id: "turn-1".into(),
            events: vec![
                ExternalStepFact::Thinking {
                    delta: "plan".into(),
                },
                ExternalStepFact::Text {
                    delta: "hello".into(),
                },
                ExternalStepFact::ToolUseStart {
                    call_id: "c1".into(),
                    name: "read".into(),
                },
                ExternalStepFact::ToolCall {
                    calls: vec![dim_agent_types::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        input: serde_json::Map::new(),
                    }],
                },
                ExternalStepFact::ToolCompleted {
                    call_id: "c1".into(),
                    result: dim_agent_types::ToolResult::text("ok"),
                },
                ExternalStepFact::ToolResult {
                    results: vec![ExternalToolCallResult {
                        call_id: "c1".into(),
                        result: dim_agent_types::ToolResult::text("ok"),
                    }],
                },
                ExternalStepFact::ModelUsage {
                    usage: dim_agent_types::Usage {
                        prompt_tokens: 10.0,
                        completion_tokens: 5.0,
                        total_tokens: 15.0,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        reasoning_tokens: None,
                        cost: None,
                        currency: None,
                    },
                },
            ],
        };
        let encoded = serde_json::to_value(&batch).unwrap();
        assert_eq!(encoded["turnId"], "turn-1");
        assert_eq!(encoded["events"][2]["kind"], "tool_use_start");
        assert_eq!(encoded["events"][2]["callId"], "c1");
        let decoded: CommitBatchRequest = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, batch);
    }

    #[test]
    fn external_agent_error_serializes_with_narrow_snake_case_code() {
        let error = ExternalAgentError::TurnInactive {
            message: "turn is inactive".into(),
        };
        let encoded = serde_json::to_value(&error).unwrap();
        assert_eq!(
            encoded,
            json!({ "code": "turn_inactive", "message": "turn is inactive" })
        );
        let decoded: ExternalAgentError = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, error);
    }

    #[test]
    fn prior_history_round_trips_in_camel_case_and_rejects_unknown_fields() {
        let describe: DescribeReply = serde_json::from_value(json!({
            "driverId": "mock",
            "displayName": "Mock",
            "description": "Mock driver",
            "protocolVersion": 1,
            "multiRootCwd": false,
            "subagents": false
        }))
        .unwrap();
        assert!(!describe.prior_history);

        let history = vec![
            ExternalHistoryMessage {
                role: ExternalHistoryRole::User,
                parts: vec![ExternalHistoryPart::Text {
                    text: "Choice A".into(),
                }],
            },
            ExternalHistoryMessage {
                role: ExternalHistoryRole::Assistant,
                parts: vec![ExternalHistoryPart::ToolUse {
                    call_id: "c1".into(),
                    name: "lookup".into(),
                    input: serde_json::Map::from_iter([("choice".into(), json!("A"))]),
                }],
            },
            ExternalHistoryMessage {
                role: ExternalHistoryRole::ToolResult,
                parts: vec![ExternalHistoryPart::ToolResult {
                    call_id: "c1".into(),
                    content: dim_agent_types::ToolContent::Text("result-A".into()),
                    is_error: None,
                }],
            },
        ];
        let encoded = serde_json::to_value(&history).unwrap();
        assert_eq!(encoded[1]["parts"][0]["type"], "tool_use");
        assert_eq!(encoded[1]["parts"][0]["callId"], "c1");
        assert_eq!(encoded[2]["role"], "tool_result");
        assert_eq!(encoded[2]["parts"][0]["callId"], "c1");
        let decoded: Vec<ExternalHistoryMessage> = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, history);

        assert!(
            serde_json::from_value::<ExternalHistoryMessage>(json!({
                "role": "user",
                "branchId": "forged",
                "parts": [{ "type": "text", "text": "hi" }]
            }))
            .is_err(),
            "ExternalHistoryMessage must reject branchId and unknown fields"
        );
    }
}
