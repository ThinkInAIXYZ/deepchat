use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRequestSummary {
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_at: Option<u64>,
}

impl PendingRequestSummary {
    pub fn from_start_times(times: impl Iterator<Item = u64>) -> Self {
        let mut summary = Self::default();
        for time in times {
            summary.include(time);
        }
        summary
    }

    pub fn include(&mut self, started_at: u64) {
        self.count += 1;
        self.oldest_at = Some(
            self.oldest_at
                .map_or(started_at, |oldest| oldest.min(started_at)),
        );
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingExec {
    pub event_id: String,
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
    #[serde(with = "crate::safe_integer")]
    pub started_at: u64,
    pub task_id: String,
    pub turn_id: String,
    pub request_id: String,
    pub call_id: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingDelegation {
    pub event_id: String,
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
    #[serde(with = "crate::safe_integer")]
    pub started_at: u64,
    pub request: crate::CollaborationRequestData,
    pub delivery: Option<crate::CollaborationDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinishedExec {
    pub start: PendingExec,
    #[serde(with = "crate::safe_integer")]
    pub ended_at: u64,
    pub end: crate::ExecEndedData,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinishedDelegation {
    pub start: PendingDelegation,
    #[serde(with = "crate::safe_integer")]
    pub ended_at: u64,
    pub result: Option<crate::CollaborationResultData>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinishedDelegationSummary {
    pub request_event_id: String,
    #[serde(with = "crate::safe_integer")]
    pub started_at: u64,
    #[serde(with = "crate::safe_integer")]
    pub ended_at: u64,
    pub status: FinishedDelegationStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FinishedDelegationStatus {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActiveOutput {
    pub request_id: String,
    #[serde(with = "crate::safe_integer")]
    pub text_characters: u64,
    #[serde(with = "crate::safe_integer")]
    pub thinking_characters: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolRead {
    pub branch_id: String,
    #[serde(with = "crate::safe_integer")]
    pub through: u64,
    pub call: Option<crate::ToolUseView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolLiveWaiting {
    pub request_id: String,
    pub call_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolLivePhase {
    Active,
    Pending,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolLiveCall {
    pub call_id: String,
    pub phase: ToolLivePhase,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolLiveBatch {
    pub request_id: String,
    pub call_event_id: String,
    pub calls: Vec<ToolLiveCall>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolLiveSnapshot {
    pub branch_id: String,
    #[serde(with = "crate::safe_integer")]
    pub revision: u64,
    pub waiting: Vec<ToolLiveWaiting>,
    pub batch: Option<ToolLiveBatch>,
}
