use crate::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelinePosition {
    pub branch_id: String,
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverySnapshot {
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
    pub event_id: String,
    pub interpreter: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumePoint {
    pub branch_id: String,
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectionCheckpoint {
    pub resume: ResumePoint,
    pub state: ProjectionCheckpointState,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptCheckpointState {
    pub entries: Vec<PromptEntry>,
    pub revision: Option<PromptReference>,
    pub system_revision: Option<PromptReference>,
    pub system: String,
    pub turns: Vec<String>,
    pub tasks: Vec<PromptScope>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectionCheckpointState {
    pub retain_from: String,
    pub prompts: PromptCheckpointState,
    pub delivered: Vec<ContextBaselineEntry>,
    pub inputs: Vec<(String, InputMessageData)>,
    pub configuration: Option<ContextConfiguredData>,
    pub output: Vec<MessagePart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_output: Option<crate::ProviderResponseOutput>,
    pub open_tools: Vec<String>,
    pub output_open: bool,
}
