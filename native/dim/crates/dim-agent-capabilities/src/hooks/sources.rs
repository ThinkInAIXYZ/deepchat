use super::document::{HookCallbackRegistration, HooksDocument};
use crate::host::{CancelledFn, HostError, HostFuture, read_until_cancelled};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HookSourceId {
    User,
    Project,
    Plugin(String),
}
impl fmt::Display for HookSourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User => f.write_str("user"),
            Self::Project => f.write_str("project"),
            Self::Plugin(plugin) => write!(f, "plugin:{plugin}"),
        }
    }
}
impl serde::Serialize for HookSourceId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HookSourceState {
    Ok,
    Missing,
    Invalid(String),
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSourceSnapshot {
    pub id: HookSourceId,
    #[serde(with = "option_path")]
    pub path: Option<PathBuf>,
    pub enabled: bool,
    pub state: HookSourceState,
    pub document: Option<HooksDocument>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSourcesSnapshot {
    pub sources: Vec<HookSourceSnapshot>,
}

#[derive(Debug, Default, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadHookSourcesRequest {
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum HookSourcesError {
    #[error("{message}")]
    Failed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl From<HostError> for HookSourcesError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed { message, .. } => Self::Failed { message },
        }
    }
}

mod option_path {
    use std::path::PathBuf;

    pub fn serialize<S: serde::Serializer>(
        path: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match path {
            Some(path) => crate::host_platform::os_string::serialize(path, serializer),
            None => serializer.serialize_none(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookTruncationEvent {
    pub source: HookSourceId,
    pub event: String,
    pub bytes: usize,
    pub limit_bytes: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookTruncationSummary {
    pub count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<HookTruncationEvent>,
}

pub trait ReadHookSources: Send + Sync + 'static {
    fn sources(&self, cwd: &Path, cancel: CancellationToken)
    -> HostFuture<'_, HookSourcesSnapshot>;
    fn home(&self) -> Option<PathBuf>;
    fn callbacks(&self) -> Vec<HookCallbackRegistration> {
        Vec::new()
    }
    fn record_truncation(&self, _truncation: HookTruncationEvent) {}
}

pub struct HookSources {
    reader: Arc<dyn ReadHookSources>,
    cwd: Arc<dyn Fn() -> PathBuf + Send + Sync + 'static>,
}
impl std::fmt::Debug for HookSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookSources").finish_non_exhaustive()
    }
}

pub struct NoHookSources;
impl ReadHookSources for NoHookSources {
    fn sources(&self, _: &Path, _: CancellationToken) -> HostFuture<'_, HookSourcesSnapshot> {
        Box::pin(async { Ok(HookSourcesSnapshot::default()) })
    }
    fn home(&self) -> Option<PathBuf> {
        None
    }
}

impl HookSources {
    pub fn new(reader: Arc<dyn ReadHookSources>) -> Self {
        Self::with_workspace_cwd(reader, Arc::new(PathBuf::new))
    }

    pub fn with_workspace_cwd(
        reader: Arc<dyn ReadHookSources>,
        cwd: Arc<dyn Fn() -> PathBuf + Send + Sync + 'static>,
    ) -> Self {
        Self { reader, cwd }
    }

    pub fn empty() -> Self {
        Self::new(Arc::new(NoHookSources))
    }
}

pub(crate) fn hook_sources_home(sources: &HookSources) -> Option<PathBuf> {
    sources.reader.home()
}

pub(crate) fn hook_source_callbacks(sources: &HookSources) -> Vec<HookCallbackRegistration> {
    sources.reader.callbacks()
}

pub(crate) fn record_hook_truncation(sources: &HookSources, truncation: HookTruncationEvent) {
    sources.reader.record_truncation(truncation);
}

pub(crate) async fn read_hook_sources(
    sources: &HookSources,
    cwd: &Path,
    cancel: &CancellationToken,
) -> Result<HookSourcesSnapshot, HostError> {
    sources.reader.sources(cwd, cancel.clone()).await
}

impl dim_agent_runtime::PublicService for HookSources {}

#[rutis::service(name = "hookSources")]
impl HookSources {
    pub async fn read(
        &self,
        request: ReadHookSourcesRequest,
        cancelled: CancelledFn,
    ) -> Result<HookSourcesSnapshot, HookSourcesError> {
        let target = request
            .cwd
            .map(PathBuf::from)
            .unwrap_or_else(|| (self.cwd)());
        read_until_cancelled(
            cancelled,
            || HostError::Cancelled("hook sources read cancelled".into()),
            |cancel| self.reader.sources(&target, cancel),
        )
        .await
        .map_err(HookSourcesError::from)
    }
}
