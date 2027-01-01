use crate::{JsonObject, PermissionRisk, ToolMetadata};
use serde::{Deserialize, Serialize};

pub const MCP_IDENTITY_FEATURE: &str = "session.mcp.identity";

pub const APPROVAL_TOOL_FEATURE: &str = "session.approval.tool";

pub const APPROVAL_GRANT_FEATURE: &str = "session.approval.grant";

pub const APPROVAL_TURN_FEATURE: &str = "session.approval.turn";

pub const USAGE_SOURCE_FEATURE: &str = "session.usage.source";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSource {
    pub provider_id: String,
    pub model_id: String,
    pub checked: bool,
}

pub const WEB_SEARCH_FEATURE: &str = "session.submit.webSearch";

pub const THREAD_REF_FEATURE: &str = "session.submit.threadRef";

pub const SESSION_LAGGED_FEATURE: &str = "session.lagged";

pub const TOOL_LIVE_FEATURE: &str = "session.tool.live";

pub const TOOL_LIVE_NOTICE_SOURCE: &str = "ToolRegistry";

pub const TOOL_LIVE_NOTICE_KIND: &str = "live";

pub const MCP_ELICITATION_FORM_FEATURE: &str = "session.mcp_elicitation.form";

pub const MCP_ELICITATION_URL_FEATURE: &str = "session.mcp_elicitation.url";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolSource {
    Temporary,
    User,
    Project,
    Plugin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolOwner {
    #[serde(rename = "self")]
    Own,
    Other,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolOrigin {
    pub source: McpToolSource,
    pub server: String,
    pub tool: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub owner: Option<McpToolOwner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalToolMeta {
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub risk: Option<PermissionRisk>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub mcp: Option<McpToolOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolIdentity {
    pub server_id: String,
    pub tool_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalCallView {
    pub name: String,
    pub input: JsonObject,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub mcp: Option<McpToolIdentity>,
}

impl McpToolIdentity {
    pub fn new(server_id: impl Into<String>, tool_name: impl Into<String>) -> Option<Self> {
        let (server_id, tool_name) = (server_id.into(), tool_name.into());
        (!server_id.is_empty() && !tool_name.is_empty()).then_some(Self {
            server_id,
            tool_name,
        })
    }

    pub fn from_metadata(metadata: Option<&ToolMetadata>) -> Option<Self> {
        let metadata = metadata?;
        Self::new(
            metadata.mcp_server_id.as_deref()?,
            metadata.mcp_original_tool_name.as_deref()?,
        )
    }
}

pub fn temporary_mcp_server(server_id: &str) -> Option<(&str, &str)> {
    let rest = server_id.strip_prefix("temporary:")?;
    let (binding, name) = rest.split_once(':')?;
    is_uuid_segment(binding).then_some((binding, name))
}

fn is_uuid_segment(segment: &str) -> bool {
    let hex = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_hexdigit());
    if segment.len() == 32 && hex(segment) {
        return true;
    }
    let hyphenated = segment
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(segment);
    let mut parts = hyphenated.split('-');
    match (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        (Some(a), Some(b), Some(c), Some(d), Some(e), None) => {
            [a.len(), b.len(), c.len(), d.len(), e.len()] == [8, 4, 4, 4, 12]
                && [a, b, c, d, e]
                    .into_iter()
                    .all(|part| part.bytes().all(|byte| byte.is_ascii_hexdigit()))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallView {
    pub id: String,
    pub name: String,
    pub input: JsonObject,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub mcp: Option<McpToolIdentity>,
}

impl From<&crate::ToolCall> for ToolCallView {
    fn from(call: &crate::ToolCall) -> Self {
        Self {
            id: call.id.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
            mcp: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolUseStartView {
    pub turn_id: String,
    pub request_id: String,
    pub call_id: String,
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub mcp: Option<McpToolIdentity>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolUseView {
    pub turn_id: String,
    pub request_id: String,
    pub call: ToolCallView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallBatchView {
    pub turn_id: String,
    pub request_id: String,
    pub calls: Vec<ToolCallView>,
}

#[cfg(test)]
mod tests {
    use super::temporary_mcp_server;

    #[test]
    fn a_temporary_server_name_keeps_its_colons() {
        let (binding, name) =
            temporary_mcp_server("temporary:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:my:server")
                .expect("a temporary MCP id");
        assert_eq!(binding, "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa");
        assert_eq!(name, "my:server");
    }

    #[test]
    fn a_non_temporary_server_named_with_a_temporary_prefix_stays_whole() {
        assert!(temporary_mcp_server("temporary:a:b").is_none());
        assert!(temporary_mcp_server("temporary:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa").is_none());
    }

    #[test]
    fn the_binding_accepts_simple_and_braced_spellings() {
        assert!(temporary_mcp_server("temporary:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:x").is_some());
        assert!(
            temporary_mcp_server("temporary:{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}:x").is_some()
        );
    }
}
