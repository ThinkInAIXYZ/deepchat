mod process_activity;
mod sessions;
mod title;

#[cfg(feature = "testing")]
pub use process_activity::process_activity_with_shutdown;
pub use process_activity::{
    ProcessActivity, ProcessActivityError, ProcessFault, ProcessPublication, ShutdownError,
    ShutdownReply, ShutdownRequest, closing_token, forced, is_ready, is_shutdown_requested, open,
    request_shutdown, settle_shutdown, settled, shutdown_requested, take_fault, try_pause,
};
pub use sessions::{
    CallRequest, CreateWorktree, CreatedWorktreeReply, DefaultBranchReply, ExistsReply,
    HistoryPage, HistoryRequest, LaunchModelRequest, LaunchOrigin, LaunchReply, LaunchRequest,
    SessionDeleted, SessionPermissions, SessionPermissionsService, SessionRef, SessionRequest,
    Sessions, SessionsError, SessionsErrorKind, SessionsService, make_session_permissions,
    make_sessions, optional_worktree,
};
pub use title::{
    MetadataError, SessionMetadata, Title, TitleReply, TitleRequest, TitleSource,
    TitleUnavailableReason,
};

#[derive(Debug, Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
