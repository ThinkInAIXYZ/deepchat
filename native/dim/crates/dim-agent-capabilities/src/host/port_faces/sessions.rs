use crate::host::port_faces::Empty;
use crate::permission::PermissionState;
use dim_agent_runtime::AgentError;
use dim_agent_types::{AgentEvent, ModelId, PermissionPolicy, optional_non_null};
use rutis::Event;
use rutis::host::BoxFuture;
use rutis_bridge::session::caller_row;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateWorktree {
    #[serde(default, deserialize_with = "optional_non_null")]
    pub base: Option<String>,
    #[serde(default, deserialize_with = "optional_non_null")]
    pub branch: Option<String>,
}

pub fn optional_worktree<'de, D>(deserializer: D) -> Result<Option<CreateWorktree>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let fields = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
    CreateWorktree::deserialize(serde_json::Value::Object(fields))
        .map(Some)
        .map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedWorktreeReply {
    pub task_id: String,
    pub root: String,
    pub cwd: String,
    pub repository: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_cwd: Option<String>,
    pub base: String,
    pub branch: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDeleted {
    pub agent_id: String,
    pub session_id: String,
}
impl Event for SessionDeleted {
    const NAME: &'static str = "agent/session-deleted";
    type Value = ();
}

#[derive(Debug, Clone)]
struct CallerRowToken(Option<CancellationToken>);

impl Default for CallerRowToken {
    fn default() -> Self {
        Self(caller_row().map(|caller| rutis::host::CtxHost::cancellation_token(caller.ctx())))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallRequest {
    pub session_id: String,
    #[serde(default)]
    pub line_id: Option<String>,
    pub service: String,
    pub method: String,
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
    #[serde(skip)]
    caller: CallerRowToken,
}

impl CallRequest {
    pub fn session(
        session_id: impl Into<String>,
        service: impl Into<String>,
        method: impl Into<String>,
        args: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            line_id: None,
            service: service.into(),
            method: method.into(),
            args,
            caller: CallerRowToken(None),
        }
    }

    pub fn line(
        session_id: impl Into<String>,
        line_id: impl Into<String>,
        service: impl Into<String>,
        method: impl Into<String>,
        args: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            line_id: Some(line_id.into()),
            service: service.into(),
            method: method.into(),
            args,
            caller: CallerRowToken(None),
        }
    }

    pub fn with_caller(mut self, token: CancellationToken) -> Self {
        self.caller = CallerRowToken(Some(token));
        self
    }

    pub fn caller_token(&self) -> Option<CancellationToken> {
        self.caller.0.clone()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRef {
    pub session_id: String,
    pub branch_id: String,
}

pub trait SessionPermissionsService: Send + Sync + 'static {
    fn permission(
        &self,
        request: SessionRef,
    ) -> BoxFuture<'_, std::result::Result<PermissionState, SessionsError>>;
}

pub struct SessionPermissions(Arc<dyn SessionPermissionsService>);

pub fn make_session_permissions(backend: Arc<dyn SessionPermissionsService>) -> SessionPermissions {
    SessionPermissions(backend)
}

#[rutis::service]
impl SessionPermissions {
    pub async fn permission(
        &self,
        request: SessionRef,
    ) -> std::result::Result<PermissionState, SessionsError> {
        self.0.permission(request).await
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchRequest {
    #[serde(default)]
    pub launch_id: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    pub cwd: String,
    #[serde(default)]
    pub model: Option<ModelId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub policy: Option<PermissionPolicy>,
    #[serde(default)]
    pub starter: Option<SessionRef>,
    #[serde(default)]
    pub origin: Option<LaunchOrigin>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub skills: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_worktree"
    )]
    pub worktree: Option<CreateWorktree>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchModelRequest {
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LaunchOrigin {
    Automation,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchReply {
    pub session_id: String,
    pub policy: PermissionPolicy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<CreatedWorktreeReply>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRequest {
    pub session_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistsReply {
    pub exists: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultBranchReply {
    pub default_branch_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryRequest {
    pub session_id: String,
    pub branch_id: String,
    #[serde(default)]
    pub after: Option<u64>,
    #[serde(default)]
    pub through: Option<u64>,
    #[serde(default)]
    pub at_least: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct HistoryPage {
    pub through: u64,
    pub events: Vec<Arc<AgentEvent>>,
}

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SessionsError {
    #[error("{message}")]
    Rejected { message: String },
    #[error("{message}")]
    NoSession { message: String },
    #[error("{message}")]
    SessionClosing { message: String },
    #[error("{message}")]
    SessionReloading { message: String },
    #[error("{message}")]
    SessionUnavailable { message: String, reason: String },
    #[error("{message}")]
    NoLine { message: String, line: String },
    #[error("{message}")]
    NoService { message: String, service: String },
    #[error("{message}")]
    NotDataFace { message: String, service: String },
    #[error("{message}")]
    MethodNotRoutable {
        message: String,
        service: String,
        method: String,
    },
    #[error("{message}")]
    WrongScope {
        message: String,
        service: String,
        group: String,
    },
    #[error("{message}")]
    Routed {
        name: String,
        owner_code: Option<String>,
        message: String,
        data: Option<Box<serde_json::Value>>,
        retryable: bool,
    },
    #[error("{message}")]
    AgentUnknown { message: String },
    #[error("{message}")]
    SessionClosed { message: String },
    #[error("{message}")]
    BranchMissing { message: String },
    #[error("{message}")]
    BranchEnded { message: String },
    #[error("{message}")]
    Reloading { message: String },
    #[error("{message}")]
    FutureSequence { message: String },
    #[error("{message}")]
    Ambiguous { message: String },
    #[error("{message}")]
    PublicationUnknown { message: String },
    #[error("{message}")]
    Failed { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionsErrorKind {
    SessionClosed,
    BranchMissing,
    BranchEnded,
    Reloading,
    Rejected,
    AgentUnknown,
    Ambiguous,
    PublicationUnknown,
    SessionUnavailable,
    Transport,
    Failed,
}

impl SessionsErrorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionClosed => "session_closed",
            Self::BranchMissing => "branch_missing",
            Self::BranchEnded => "branch_ended",
            Self::Reloading => "reloading",
            Self::Rejected => "rejected",
            Self::AgentUnknown => "agent_unknown",
            Self::Ambiguous => "ambiguous",
            Self::PublicationUnknown => "publication_unknown",
            Self::SessionUnavailable => "session_unavailable",
            Self::Transport => "transport",
            Self::Failed => "failed",
        }
    }

    pub const fn target_gone(self) -> bool {
        matches!(
            self,
            Self::SessionClosed | Self::BranchMissing | Self::BranchEnded
        )
    }
}

impl SessionsError {
    pub fn rejected(message: impl Into<String>) -> Self {
        Self::Rejected {
            message: message.into(),
        }
    }

    pub fn reloading(what: &str) -> Self {
        Self::Reloading {
            message: format!("{what} is reloading"),
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Reloading { .. }
                | Self::PublicationUnknown { .. }
                | Self::SessionReloading { .. }
                | Self::Routed {
                    retryable: true,
                    ..
                }
        )
    }

    pub fn kind(&self) -> SessionsErrorKind {
        match self {
            Self::NoSession { .. } | Self::SessionClosed { .. } => SessionsErrorKind::SessionClosed,
            Self::NoLine { .. } | Self::BranchMissing { .. } => SessionsErrorKind::BranchMissing,
            Self::BranchEnded { .. } => SessionsErrorKind::BranchEnded,
            Self::SessionReloading { .. }
            | Self::SessionClosing { .. }
            | Self::Reloading { .. } => SessionsErrorKind::Reloading,
            Self::Rejected { .. } => SessionsErrorKind::Rejected,
            Self::AgentUnknown { .. } => SessionsErrorKind::AgentUnknown,
            Self::Ambiguous { .. } => SessionsErrorKind::Ambiguous,
            Self::PublicationUnknown { .. } => SessionsErrorKind::PublicationUnknown,
            Self::SessionUnavailable { .. } => SessionsErrorKind::SessionUnavailable,
            Self::Routed {
                name,
                owner_code,
                retryable,
                ..
            } => match owner_code.as_deref() {
                Some("session_closed" | "no_session" | "Closed" | "closed") => {
                    SessionsErrorKind::SessionClosed
                }
                Some("branch_missing" | "no_line" | "UnknownBranch") => {
                    SessionsErrorKind::BranchMissing
                }
                Some("branch_ended" | "BranchEnded") => SessionsErrorKind::BranchEnded,
                Some("reloading" | "session_reloading" | "session_closing" | "Reloading") => {
                    SessionsErrorKind::Reloading
                }
                Some("rejected" | "InvalidInput") => SessionsErrorKind::Rejected,
                Some("ambiguous" | "AmbiguousSubmission") => SessionsErrorKind::Ambiguous,
                Some("publication_unknown" | "PublicationUnknown") => {
                    SessionsErrorKind::PublicationUnknown
                }
                Some("transport") => SessionsErrorKind::Transport,
                None if name == "BridgeError" => SessionsErrorKind::Transport,
                _ if *retryable => SessionsErrorKind::Reloading,
                _ => SessionsErrorKind::Failed,
            },
            Self::NoService { .. }
            | Self::NotDataFace { .. }
            | Self::MethodNotRoutable { .. }
            | Self::WrongScope { .. }
            | Self::FutureSequence { .. }
            | Self::Failed { .. } => SessionsErrorKind::Failed,
        }
    }

    pub fn target_gone(&self) -> bool {
        self.kind().target_gone()
    }

    pub fn uncertain(&self) -> bool {
        self.retryable()
            || matches!(
                self.kind(),
                SessionsErrorKind::SessionUnavailable
                    | SessionsErrorKind::PublicationUnknown
                    | SessionsErrorKind::Ambiguous
                    | SessionsErrorKind::Transport
            )
    }
}

impl From<AgentError> for SessionsError {
    fn from(error: AgentError) -> Self {
        let message = error.to_string();
        match error {
            AgentError::Closed(_) => Self::SessionClosed { message },
            AgentError::UnknownBranch(_) => Self::BranchMissing { message },
            AgentError::BranchEnded(_) => Self::BranchEnded { message },
            AgentError::Reloading(_) => Self::Reloading { message },
            AgentError::PublicationUnknown(_) => Self::PublicationUnknown { message },
            AgentError::InvalidInput(_) => Self::Rejected { message },
            AgentError::AmbiguousSubmission(_) => Self::Ambiguous { message },
            _ => Self::Failed { message },
        }
    }
}

pub trait SessionsService: Send + Sync + 'static {
    fn launch(&self, request: LaunchRequest) -> BoxFuture<'_, Result<LaunchReply, SessionsError>>;
    fn validate_launch_model(
        &self,
        request: LaunchModelRequest,
    ) -> BoxFuture<'_, Result<(), SessionsError>>;
    fn exists(&self, request: SessionRequest) -> BoxFuture<'_, Result<ExistsReply, SessionsError>>;
    fn delete(&self, request: SessionRequest) -> BoxFuture<'_, Result<Empty, SessionsError>>;
    fn permission_defaults(&self) -> BoxFuture<'_, Result<PermissionPolicy, SessionsError>>;
    fn default_branch_id(
        &self,
        request: SessionRequest,
    ) -> BoxFuture<'_, Result<DefaultBranchReply, SessionsError>>;
    fn history(&self, request: HistoryRequest)
    -> BoxFuture<'_, Result<HistoryPage, SessionsError>>;
    fn call(
        &self,
        request: CallRequest,
    ) -> BoxFuture<'_, Result<Option<serde_json::Value>, SessionsError>>;
}

pub struct Sessions(Arc<dyn SessionsService>);

pub fn make_sessions(backend: Arc<dyn SessionsService>) -> Sessions {
    Sessions(backend)
}

#[rutis::service(name = "sessions")]
impl Sessions {
    pub async fn launch(&self, request: LaunchRequest) -> Result<LaunchReply, SessionsError> {
        self.0.launch(request).await
    }

    pub async fn validate_launch_model(
        &self,
        request: LaunchModelRequest,
    ) -> Result<(), SessionsError> {
        self.0.validate_launch_model(request).await
    }

    pub async fn exists(&self, request: SessionRequest) -> Result<ExistsReply, SessionsError> {
        self.0.exists(request).await
    }

    pub async fn delete(&self, request: SessionRequest) -> Result<Empty, SessionsError> {
        self.0.delete(request).await
    }

    pub async fn permission_defaults(
        &self,
        _request: Empty,
    ) -> Result<PermissionPolicy, SessionsError> {
        self.0.permission_defaults().await
    }

    pub async fn default_branch_id(
        &self,
        request: SessionRequest,
    ) -> Result<DefaultBranchReply, SessionsError> {
        self.0.default_branch_id(request).await
    }

    pub async fn history(&self, request: HistoryRequest) -> Result<HistoryPage, SessionsError> {
        self.0.history(request).await
    }

    pub async fn call(
        &self,
        request: CallRequest,
    ) -> Result<Option<serde_json::Value>, SessionsError> {
        self.0.call(request).await
    }
}
