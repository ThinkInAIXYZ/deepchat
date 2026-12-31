use crate::{InputMode, UserInput};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum InputReference {
    #[serde(rename_all = "camelCase")]
    Session { session_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRefWarningCode {
    Closed,
    Deleted,
    #[serde(rename = "self")]
    SelfReference,
    Internal,
    Automation,
    Acp,
    CrossWorkspace,
    Running,
    Truncated,
    OverLimit,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingInput {
    pub input_id: String,
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
    pub mode: InputMode,
    pub user: Option<UserInput>,
    pub applied: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub has_raw_blocks: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<InputReference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct SubmitWarning {
    pub check: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ThreadRefWarningCode>,
}

impl SubmitWarning {
    pub fn without_code(mut self) -> Self {
        self.code = None;
        self
    }
}
