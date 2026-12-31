use crate::document::{canonical_instant, format_instant};
use dim_agent_capabilities::file_storage::plugin_files::{
    PluginFileError, PluginFiles, WithLock, WithLockChange,
};
use dim_agent_types::PermissionPolicy;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub const RUNS_FILE: &str = "scheduler/runs.json";
const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SchedulerError {
    #[error("{message}")]
    ScheduleInvalid { message: String },
    #[error("{message}")]
    ScheduleNotFound { message: String },
    #[error("{message}")]
    ScheduleConflict { message: String },
    #[error("{message}")]
    InvalidData { message: String },
    #[error("{message}")]
    InvalidParams { message: String },
    #[error("{message}")]
    LoopInvalid { message: String },
    #[error("{message}")]
    LoopLimit { message: String },
    #[error("{message}")]
    LoopNotFound { message: String },
    #[error("{message}")]
    SessionClosed { message: String },
    #[error("{message}")]
    ServiceReloading { message: String },
    #[error("{message}")]
    ServiceUnavailable { message: String },
    #[error("{message}")]
    Io { message: String },
    #[error("{message}")]
    Unsynced { message: String },
    #[error("{message}")]
    Storage { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl SchedulerError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ScheduleInvalid { .. } => "schedule_invalid",
            Self::ScheduleNotFound { .. } => "schedule_not_found",
            Self::ScheduleConflict { .. } => "schedule_conflict",
            Self::InvalidData { .. } => "invalid_data",
            Self::InvalidParams { .. } => "invalid_params",
            Self::LoopInvalid { .. } => "loop_invalid",
            Self::LoopLimit { .. } => "loop_limit",
            Self::LoopNotFound { .. } => "loop_not_found",
            Self::SessionClosed { .. } => "session_closed",
            Self::ServiceReloading { .. } => "service_reloading",
            Self::ServiceUnavailable { .. } => "service_unavailable",
            Self::Io { .. } => "io",
            Self::Unsynced { .. } => "unsynced",
            Self::Storage { .. } => "storage",
            Self::Cancelled { .. } => "cancelled",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::ScheduleInvalid { message }
            | Self::ScheduleNotFound { message }
            | Self::ScheduleConflict { message }
            | Self::InvalidData { message }
            | Self::InvalidParams { message }
            | Self::LoopInvalid { message }
            | Self::LoopLimit { message }
            | Self::LoopNotFound { message }
            | Self::SessionClosed { message }
            | Self::ServiceReloading { message }
            | Self::ServiceUnavailable { message }
            | Self::Io { message }
            | Self::Unsynced { message }
            | Self::Storage { message }
            | Self::Cancelled { message } => message,
        }
    }

    pub fn schedule_invalid(message: impl Into<String>) -> Self {
        Self::ScheduleInvalid {
            message: message.into(),
        }
    }

    pub fn schedule_not_found(message: impl Into<String>) -> Self {
        Self::ScheduleNotFound {
            message: message.into(),
        }
    }

    pub fn schedule_conflict(message: impl Into<String>) -> Self {
        Self::ScheduleConflict {
            message: message.into(),
        }
    }

    pub fn invalid_data(message: impl Into<String>) -> Self {
        Self::InvalidData {
            message: message.into(),
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::InvalidParams {
            message: message.into(),
        }
    }

    pub fn loop_invalid(message: impl Into<String>) -> Self {
        Self::LoopInvalid {
            message: message.into(),
        }
    }

    pub fn loop_limit(message: impl Into<String>) -> Self {
        Self::LoopLimit {
            message: message.into(),
        }
    }

    pub fn loop_not_found(message: impl Into<String>) -> Self {
        Self::LoopNotFound {
            message: message.into(),
        }
    }

    pub fn session_closed(message: impl Into<String>) -> Self {
        Self::SessionClosed {
            message: message.into(),
        }
    }

    pub fn service_reloading(message: impl Into<String>) -> Self {
        Self::ServiceReloading {
            message: message.into(),
        }
    }

    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::ServiceUnavailable {
            message: message.into(),
        }
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::Io {
            message: message.into(),
        }
    }

    pub fn unsynced(message: impl Into<String>) -> Self {
        Self::Unsynced {
            message: message.into(),
        }
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::Storage {
            message: message.into(),
        }
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::Cancelled {
            message: message.into(),
        }
    }

    pub(crate) fn stored_reason(&self) -> &'static str {
        match self {
            Self::InvalidData { .. } => "scheduler",
            other => other.code(),
        }
    }

    pub fn from_stored(reason: &str, message: impl Into<String>) -> Self {
        let message = message.into();
        match reason {
            "schedule_invalid" => Self::ScheduleInvalid { message },
            "schedule_not_found" => Self::ScheduleNotFound { message },
            "schedule_conflict" => Self::ScheduleConflict { message },
            "invalid_params" => Self::InvalidParams { message },
            "loop_invalid" => Self::LoopInvalid { message },
            "loop_limit" => Self::LoopLimit { message },
            "loop_not_found" => Self::LoopNotFound { message },
            "session_closed" => Self::SessionClosed { message },
            "service_reloading" => Self::ServiceReloading { message },
            "service_unavailable" => Self::ServiceUnavailable { message },
            "io" => Self::Io { message },
            "unsynced" => Self::Unsynced { message },
            "storage" => Self::Storage { message },
            "cancelled" => Self::Cancelled { message },
            _ => Self::InvalidData { message },
        }
    }
}

impl From<PluginFileError> for SchedulerError {
    fn from(error: PluginFileError) -> Self {
        match error {
            PluginFileError::InvalidData
            | PluginFileError::RawFileNotVersionedText(_)
            | PluginFileError::VersionedTextNotRaw(_) => Self::invalid_data(error.to_string()),
            PluginFileError::Io(_) => Self::io(error.to_string()),
            PluginFileError::Cancelled => Self::cancelled(error.to_string()),
            PluginFileError::Rejected { reason, message } => Self::from_stored(&reason, message),
            PluginFileError::Unsynced(_) => Self::unsynced(error.to_string()),
            PluginFileError::Closed | PluginFileError::InvalidPath => {
                Self::service_unavailable(error.to_string())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Delivering,
    Delivered,
    Failed,
    Lost,
    Missed,
    Skipped,
    Launching,
    Submitted,
    Running,
    Completed,
    Cancelled,
    TimedOut,
}

impl DeliveryState {
    pub fn is_terminal(self) -> bool {
        !matches!(
            self,
            Self::Delivering | Self::Launching | Self::Submitted | Self::Running
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionOrigin {
    Launch,
    Reuse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportTo {
    pub session_id: String,
    pub branch_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub run_id: String,
    pub job_id: String,
    pub window: String,
    pub state: DeliveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_origin: Option<SessionOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PermissionPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_event_id: Option<String>,
    pub submission_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_to: Option<ReportTo>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    #[serde(default, skip_serializing_if = "omitted_when_false")]
    pub released: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_revision: Option<u64>,
}

fn omitted_when_false(value: &bool) -> bool {
    !*value
}

impl Delivery {
    pub fn has_stop_timer(&self) -> bool {
        self.written_here() && self.deadline_at.is_some() && self.session_id.is_some()
    }

    fn written_here(&self) -> bool {
        self.branch_id.is_some()
            || self.attempts.is_some()
            || matches!(
                self.state,
                DeliveryState::Delivering | DeliveryState::Delivered
            )
    }

    pub fn validate(&self) -> Result<(), String> {
        let timestamp = |text: &str| canonical_instant(text).is_some();
        if self.released && self.session_origin != Some(SessionOrigin::Launch) {
            return Err(format!(
                "delivery {} releases a record without the launch origin",
                self.run_id
            ));
        }
        if !timestamp(&self.created_at)
            || self
                .deadline_at
                .as_deref()
                .is_some_and(|text| !timestamp(text))
            || self
                .ended_at
                .as_deref()
                .is_some_and(|text| !timestamp(text))
            || (self.window != "manual" && !timestamp(&self.window))
        {
            return Err(format!(
                "delivery {} has a non-canonical timestamp",
                self.run_id
            ));
        }
        if self.submission_id != format!("scheduler:{}", self.run_id) {
            return Err(format!("delivery {} has a foreign submission", self.run_id));
        }
        let consistent = if self.written_here() {
            self.validate_own()
        } else {
            self.validate_legacy()
        };
        if consistent {
            Ok(())
        } else {
            Err(format!("delivery {} is inconsistent", self.run_id))
        }
    }

    fn validate_own(&self) -> bool {
        let named = self.session_id.is_some() == self.branch_id.is_some();
        let authority = self.session_origin.is_some() == self.policy.is_some();
        let has_input = self.input_event_id.is_some();
        let ended = self.ended_at.is_some();
        match self.state {
            DeliveryState::Delivering => named && authority && !has_input && !ended,
            DeliveryState::Delivered => named && authority && has_input && ended,
            DeliveryState::Failed | DeliveryState::Lost => {
                named && authority && !has_input && ended && !self.detail.is_empty()
            }
            DeliveryState::Missed => {
                self.session_id.is_none()
                    && self.branch_id.is_none()
                    && self.session_origin.is_none()
                    && self.policy.is_none()
                    && self.deadline_at.is_none()
                    && !has_input
                    && ended
                    && !self.detail.is_empty()
            }
            _ => false,
        }
    }

    fn validate_legacy(&self) -> bool {
        if self.branch_id.is_some() || self.attempts.is_some() {
            return false;
        }
        let session_fields = [
            self.session_id.is_some(),
            self.session_origin.is_some(),
            self.policy.is_some(),
        ]
        .iter()
        .filter(|present| **present)
        .count();
        let accepted = !matches!(self.state, DeliveryState::Skipped | DeliveryState::Missed);
        let has_input = self.input_event_id.is_some();
        self.state.is_terminal() == self.ended_at.is_some()
            && (!accepted || self.deadline_at.is_some())
            && !(self.state == DeliveryState::Missed && self.deadline_at.is_some())
            && (session_fields == 0 || session_fields == 3)
            && !(matches!(
                self.state,
                DeliveryState::Submitted
                    | DeliveryState::Running
                    | DeliveryState::Completed
                    | DeliveryState::Cancelled
            ) && (!has_input || session_fields != 3))
            && !(self.state == DeliveryState::Launching && has_input)
            && !(self.state == DeliveryState::Missed
                && (session_fields != 0 || has_input || self.report_to.is_some()))
            && !(self.state == DeliveryState::Skipped
                && (has_input
                    || (self.deadline_at.is_none()
                        && (session_fields != 0 || self.report_to.is_some()))))
            && !(has_input && session_fields != 3)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeliveryFile {
    version: u32,
    runs: Vec<Delivery>,
}

fn decode(text: Option<&str>) -> Result<Vec<Delivery>, SchedulerError> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let file: DeliveryFile = serde_json::from_str(text)
        .map_err(|error| SchedulerError::invalid_data(format!("runs.json: {error}")))?;
    if file.version != FORMAT_VERSION {
        return Err(SchedulerError::invalid_data(format!(
            "runs.json has unknown version {}",
            file.version
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for run in &file.runs {
        if !seen.insert(run.run_id.as_str()) {
            return Err(SchedulerError::invalid_data(format!(
                "runs.json repeats run {}",
                run.run_id
            )));
        }
        run.validate().map_err(SchedulerError::invalid_data)?;
    }
    Ok(file.runs)
}

fn encode(runs: Vec<Delivery>) -> String {
    serde_json::to_string(&DeliveryFile {
        version: FORMAT_VERSION,
        runs,
    })
    .expect("delivery records contain only serializable fields")
}

pub async fn read(
    files: &PluginFiles,
    cancel: &CancellationToken,
) -> Result<Vec<Delivery>, SchedulerError> {
    let value = PluginFiles::with_lock_with_cancel(
        files,
        cancel,
        WithLock {
            name: RUNS_FILE.into(),
        },
        move |current| {
            Box::pin(async move {
                match decode(current.as_deref()) {
                    Ok(runs) => Ok(Some(WithLockChange {
                        text: None,
                        value: serde_json::to_value(runs)
                            .map_err(|error| PluginFileError::Io(error.to_string()))?,
                    })),
                    Err(error) => Err(PluginFileError::Rejected {
                        reason: error.stored_reason().into(),
                        message: error.message().to_owned(),
                    }),
                }
            })
        },
    )
    .await
    .map_err(scheduler_error)?;
    serde_json::from_value(value).map_err(|error| SchedulerError::invalid_data(error.to_string()))
}

fn scheduler_error(error: PluginFileError) -> SchedulerError {
    match error {
        PluginFileError::Rejected { reason, message } => {
            SchedulerError::from_stored(&reason, message)
        }
        PluginFileError::Cancelled => {
            SchedulerError::cancelled("the delivery history operation was cancelled")
        }
        PluginFileError::InvalidData => {
            SchedulerError::invalid_data("the delivery history is not a version 1 record")
        }
        other => SchedulerError::invalid_data(other.to_string()),
    }
}

pub async fn update<R: Send + 'static>(
    files: &PluginFiles,
    cancel: &CancellationToken,
    change: impl FnOnce(&mut Vec<Delivery>) -> Result<(bool, R), SchedulerError> + Send + 'static,
) -> Result<R, SchedulerError> {
    let result: std::sync::Arc<std::sync::Mutex<Option<R>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let slot = result.clone();
    let change = std::sync::Arc::new(std::sync::Mutex::new(Some(change)));
    PluginFiles::with_lock_with_cancel(
        files,
        cancel,
        WithLock {
            name: RUNS_FILE.into(),
        },
        move |current| {
            let slot = slot.clone();
            let change = change.lock().unwrap().take().expect("one run change");
            Box::pin(async move {
                let mut runs = match decode(current.as_deref()) {
                    Ok(runs) => runs,
                    Err(error) => {
                        return Err(PluginFileError::Rejected {
                            reason: error.stored_reason().into(),
                            message: error.message().to_owned(),
                        });
                    }
                };
                let (text, value) = match change(&mut runs) {
                    Ok((true, value)) => (Some(encode(runs)), value),
                    Ok((false, value)) => (None, value),
                    Err(error) => {
                        return Err(PluginFileError::Rejected {
                            reason: error.stored_reason().into(),
                            message: error.message().to_owned(),
                        });
                    }
                };
                *slot.lock().unwrap() = Some(value);
                Ok(Some(WithLockChange {
                    text,
                    value: serde_json::Value::Null,
                }))
            })
        },
    )
    .await
    .map_err(scheduler_error)?;
    Ok(result.lock().unwrap().take().expect("one run change value"))
}

pub fn retire_launch_ownership(
    history: &mut [Delivery],
    retire: &std::collections::HashSet<String>,
) -> bool {
    let mut changed = false;
    for run in history {
        if retire.contains(&run.run_id)
            && run.session_origin == Some(SessionOrigin::Launch)
            && !run.released
        {
            run.released = true;
            changed = true;
        }
    }
    changed
}

pub fn stamp(instant: Timestamp) -> String {
    format_instant(instant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch_record() -> Delivery {
        serde_json::from_value(serde_json::json!({
            "run_id": "run-1",
            "job_id": "job-1",
            "window": "2026-01-01T00:00:00.000Z",
            "state": "completed",
            "deadline_at": "2026-01-01T01:00:00.000Z",
            "session_id": "session-1",
            "session_origin": "launch",
            "policy": {"preset": "read-only", "allowedTools": [], "disallowedTools": []},
            "input_event_id": "input-1",
            "submission_id": "scheduler:run-1",
            "created_at": "2026-01-01T00:00:00.000Z",
            "ended_at": "2026-01-01T00:01:00.000Z",
            "detail": "",
            "released": true,
        }))
        .unwrap()
    }

    #[test]
    fn released_is_valid_only_on_a_launch_origin_record() {
        let record = launch_record();
        assert_eq!(record.session_origin, Some(SessionOrigin::Launch));
        assert_eq!(record.validate(), Ok(()));
        let mut reused = launch_record();
        reused.session_origin = Some(SessionOrigin::Reuse);
        let error = reused.validate().unwrap_err();
        assert!(error.contains("without the launch origin"), "{error}");
        let mut no_origin = launch_record();
        no_origin.session_origin = None;
        let error = no_origin.validate().unwrap_err();
        assert!(error.contains("without the launch origin"), "{error}");
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    #[test]
    fn business_codes_survive_the_store_rejection() {
        for code in ["loop_limit", "loop_not_found"] {
            let error = scheduler_error(PluginFileError::Rejected {
                reason: code.into(),
                message: "business refusal".into(),
            });
            assert_eq!(error.code(), code);
        }
    }
}
