use super::exec::{background_result, disconnected_background_result, recovered_result};
use crate::{
    context::block as context_block,
    environment::{
        MountTarget, RemoteEnvError, RemotePlatformClient, remote_error_to_platform_error,
    },
    host_platform::{
        HostPlatform, HostPlatformError, OutputFileRequest, OutputPageReply, OutputRequest,
        TaskFailure, TaskRequest, WaitReply, WaitRequest, WaitStatus,
    },
    prompt::guide::{GuideEntries, GuideEntry, GuideScope},
};
use dim_agent_runtime::{
    AgentError, BranchLifecycle, Dispatcher, Names, QueryComparison, QueryFilter, QueryOperand,
    QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Timeline, TimelineQuery,
    TimelineQueryScope,
};
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{oneshot, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptRequest {
    pub turn_id: String,
    pub request_id: String,
    pub call_id: String,
    pub task_id: String,
    pub host_task_id: String,
    pub description: String,
    pub title: Option<String>,
    pub output_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdoptError {
    #[error("the branch is closing")]
    Closing,
    #[error("environment `{target}` is offline")]
    EnvOffline { target: String },
    #[error("{reason}")]
    Timeline { reason: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StopReport {
    Stopped,
    Ended,
    Unconfirmed,
    Disconnected,
}

pub(crate) struct AdoptedTask {
    pub(crate) task_id: String,
    pub(crate) output_path: String,
}

pub(crate) enum AdoptRefusal {
    Disconnected,
    Closing { stop: StopReport },
    Timeline { reason: String, stop: StopReport },
}

#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskError {
    #[error("{0}")]
    Read(#[serde(skip)] AgentError),
    #[error("no such task is known on this branch")]
    Unknown,
    #[error("environment `{target}` is offline")]
    EnvOffline { target: String },
    #[error("BackgroundExec is closed")]
    Closed,
    #[error("the task is still running; the stop is pending")]
    Running,
}

use crate::host_platform::{OutputPage, OutputPageError};

#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitError {
    #[error("{0}")]
    Read(#[serde(skip)] AgentError),
    #[error("no such task is known on this branch")]
    Unknown,
    #[error("BackgroundExec is closed")]
    Closed,
    #[error("the task did not end before the timeout")]
    Timeout,
}

const STOP_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Clone)]
enum ExecPlatform {
    Local(Arc<HostPlatform>),
    Remote(RemotePlatformClient),
}

impl ExecPlatform {
    fn for_target(
        local: &Arc<HostPlatform>,
        ctx: &Ctx,
        target: &MountTarget,
    ) -> Result<Self, HostPlatformError> {
        match target {
            MountTarget::Local => Ok(Self::Local(local.clone())),
            MountTarget::Remote(_) => RemotePlatformClient::resolve(ctx, target)
                .map(Self::Remote)
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn wait(
        &self,
        request: WaitRequest,
        cancel: Option<&CancellationToken>,
    ) -> Result<WaitReply, PlatformWaitError> {
        match self {
            Self::Local(platform) => {
                let cb = match cancel {
                    Some(token) => cancelled_fn(token),
                    None => never_cancelled(),
                };
                platform
                    .wait(request, cb)
                    .await
                    .map_err(PlatformWaitError::Platform)
            }
            Self::Remote(remote) => match remote.wait(&request, cancel.cloned()).await {
                Ok(reply) => Ok(reply),
                Err(error) if error.is_disconnected() => Err(PlatformWaitError::Disconnected),
                Err(error) => Err(PlatformWaitError::Platform(remote_error_to_platform_error(
                    error,
                ))),
            },
        }
    }

    async fn kill_report(&self, host_task_id: &str) -> KillReport {
        match self {
            Self::Local(platform) => match platform
                .kill(TaskRequest {
                    task_id: host_task_id.to_owned(),
                })
                .await
            {
                Ok(()) => KillReport::Accepted,
                Err(HostPlatformError::TaskUnknown) => KillReport::TaskUnknown,
                Err(HostPlatformError::TaskEnded) => KillReport::TaskEnded,
                Err(_) => KillReport::Failed,
            },
            Self::Remote(remote) => match remote.kill(host_task_id.to_owned()).await {
                Ok(()) => KillReport::Accepted,
                Err(error) if error.is_disconnected() => KillReport::Disconnected,
                Err(_) => KillReport::Failed,
            },
        }
    }

    async fn settle(&self, host_task_id: &str) -> Result<(), HostPlatformError> {
        match self {
            Self::Local(platform) => {
                platform
                    .settle(TaskRequest {
                        task_id: host_task_id.to_owned(),
                    })
                    .await
            }
            Self::Remote(remote) => remote
                .settle(host_task_id.to_owned())
                .await
                .map_err(remote_error_to_platform_error),
        }
    }
}

struct Task {
    description: String,
    cancel: CancellationToken,
    host_task_id: Option<String>,
    target: MountTarget,
    env_label: Option<String>,
    output_path: String,
    final_preview: Option<String>,
    ended: watch::Sender<Option<ExecEndedData>>,
    pending_stop: watch::Sender<bool>,
}
impl Task {
    fn new(
        description: String,
        cancel: CancellationToken,
        host_task_id: Option<String>,
        target: MountTarget,
        env_label: Option<String>,
        output_path: String,
    ) -> Self {
        Self {
            description,
            cancel,
            host_task_id,
            target,
            env_label,
            output_path,
            final_preview: None,
            ended: watch::Sender::new(None),
            pending_stop: watch::Sender::new(false),
        }
    }
}

fn output_page_from_reply(page: OutputPageReply) -> OutputPage {
    OutputPage {
        text: page.text,
        bytes: page.bytes,
        total_bytes: page.total_bytes.max(page.bytes),
        next_cursor: page.next_cursor,
        truncated: page.truncated,
    }
}

fn missing_reply(output_path: &str) -> WaitReply {
    WaitReply {
        status: WaitStatus::Failed,
        text: None,
        exit_code: None,
        signal: None,
        duration_ms: 0,
        output_path: Some(output_path.to_owned()),
        output_bytes: 0,
        output_truncated: false,
        preview: String::new(),
        preview_truncated: false,
        failure: Some(TaskFailure::OwnerUnloaded),
        failure_note: None,
    }
}

enum OwnerWait {
    Ended(WaitReply),
    Disconnected,
    Failed,
}

#[derive(Clone, Copy)]
enum KillReport {
    Accepted,
    TaskUnknown,
    TaskEnded,
    Disconnected,
    Failed,
}

enum PlatformWaitError {
    Disconnected,
    Platform(HostPlatformError),
}

fn classify_wait(
    platform: &ExecPlatform,
    waited: Result<WaitReply, PlatformWaitError>,
) -> OwnerWait {
    match waited {
        Ok(reply)
            if matches!(platform, ExecPlatform::Remote(_))
                && matches!(reply.failure, Some(TaskFailure::OwnerUnloaded)) =>
        {
            OwnerWait::Disconnected
        }
        Ok(reply) => OwnerWait::Ended(reply),
        Err(PlatformWaitError::Disconnected) => OwnerWait::Disconnected,
        Err(PlatformWaitError::Platform(_)) => OwnerWait::Failed,
    }
}

async fn wait_owner(
    platform: &ExecPlatform,
    host_task_id: &str,
    cancel: &CancellationToken,
    pending: Option<&watch::Sender<bool>>,
) -> OwnerWait {
    let waited = platform
        .wait(
            WaitRequest {
                task_id: host_task_id.to_owned(),
                timeout_ms: None,
            },
            Some(cancel),
        )
        .await;
    if !matches!(
        &waited,
        Err(PlatformWaitError::Platform(HostPlatformError::Cancelled))
    ) {
        return classify_wait(platform, waited);
    }
    let killed = platform.kill_report(host_task_id).await;
    if matches!(killed, KillReport::Failed)
        && let Some(pending) = pending
    {
        pending.send_replace(true);
    }
    if matches!(killed, KillReport::Disconnected) {
        return OwnerWait::Disconnected;
    }
    let waited = platform
        .wait(
            WaitRequest {
                task_id: host_task_id.to_owned(),
                timeout_ms: None,
            },
            None,
        )
        .await;
    classify_wait(platform, waited)
}

fn stop_report(killed: KillReport, waited: OwnerWait) -> StopReport {
    match waited {
        OwnerWait::Disconnected => StopReport::Disconnected,
        OwnerWait::Ended(reply) if matches!(&reply.failure, Some(TaskFailure::OwnerUnloaded)) => {
            StopReport::Unconfirmed
        }
        OwnerWait::Ended(reply) if reply.status == WaitStatus::Running => StopReport::Unconfirmed,
        OwnerWait::Ended(reply)
            if matches!(killed, KillReport::Accepted) && reply.status == WaitStatus::Cancelled =>
        {
            StopReport::Stopped
        }
        OwnerWait::Ended(reply)
            if reply.status == WaitStatus::Failed
                && matches!(&reply.failure, Some(TaskFailure::TerminateFailed { .. })) =>
        {
            StopReport::Unconfirmed
        }
        OwnerWait::Ended(_) => StopReport::Ended,
        OwnerWait::Failed if matches!(killed, KillReport::TaskEnded) => StopReport::Ended,
        OwnerWait::Failed => StopReport::Unconfirmed,
    }
}

async fn stop_owner(platform: &ExecPlatform, host_task_id: &str) -> StopReport {
    let killed = platform.kill_report(host_task_id).await;
    if matches!(killed, KillReport::Disconnected) {
        let _ = platform.settle(host_task_id).await;
        return StopReport::Disconnected;
    }
    let waited = platform
        .wait(
            WaitRequest {
                task_id: host_task_id.to_owned(),
                timeout_ms: None,
            },
            None,
        )
        .await;
    let _ = platform.settle(host_task_id).await;
    stop_report(killed, classify_wait(platform, waited))
}

pub(crate) async fn stop_remote_without_wait(
    remote: &RemotePlatformClient,
    host_task_id: &str,
) -> StopReport {
    let killed = ExecPlatform::Remote(remote.clone())
        .kill_report(host_task_id)
        .await;
    let settled = remote.settle(host_task_id.to_owned()).await;
    if matches!(killed, KillReport::Disconnected)
        || settled.as_ref().is_err_and(|error| error.is_disconnected())
    {
        StopReport::Disconnected
    } else if matches!(killed, KillReport::Accepted) && settled.is_ok() {
        StopReport::Stopped
    } else {
        StopReport::Unconfirmed
    }
}

#[cfg(feature = "testing")]
pub async fn remote_stop_report_for_test(
    target: MountTarget,
    dispatch: Arc<dyn rutis_bridge::session::HostDispatch>,
    task_id: &str,
) -> &'static str {
    let platform = ExecPlatform::Remote(RemotePlatformClient::from_dispatch(target, dispatch));
    match stop_owner(&platform, task_id).await {
        StopReport::Stopped => "stopped",
        StopReport::Ended => "ended",
        StopReport::Unconfirmed => "unconfirmed",
        StopReport::Disconnected => "disconnected",
    }
}

#[cfg(feature = "testing")]
pub async fn remote_wait_owner_for_test(
    target: MountTarget,
    dispatch: Arc<dyn rutis_bridge::session::HostDispatch>,
    task_id: &str,
    cancelled: bool,
) -> (&'static str, bool) {
    let platform = ExecPlatform::Remote(RemotePlatformClient::from_dispatch(target, dispatch));
    let cancel = CancellationToken::new();
    if cancelled {
        cancel.cancel();
    }
    let (pending, observed) = watch::channel(false);
    let outcome = wait_owner(&platform, task_id, &cancel, Some(&pending)).await;
    let kind = match outcome {
        OwnerWait::Disconnected => "disconnected",
        OwnerWait::Ended(reply) => match reply.status {
            WaitStatus::Cancelled => "cancelled",
            WaitStatus::Failed => "failed",
            _ => "ended",
        },
        OwnerWait::Failed => "no-terminal",
    };
    (kind, *observed.borrow())
}

fn cancelled_fn(token: &CancellationToken) -> crate::host::CancelledFn {
    let token = token.clone();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

fn never_cancelled() -> crate::host::CancelledFn {
    let token = CancellationToken::new();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

#[derive(Default)]
struct State {
    closing: bool,
    closed: bool,
    tasks: HashMap<String, Task>,
}

struct Inner {
    platform: Arc<crate::host_platform::HostPlatform>,
    timeline: Arc<Timeline>,
    from: Option<TimelinePosition>,
    imported_from: Option<TimelinePosition>,
    scope: Arc<dim_agent_runtime::SessionScope>,
    ctx: Ctx,
    lifecycle: CancellationToken,
    tasks: TaskTracker,
    state: Mutex<State>,
}

pub struct BackgroundExec {
    inner: Arc<Inner>,
}

#[rutis::service]
impl BackgroundExec {
    pub async fn adopt(&self, request: AdoptRequest) -> Result<String, AdoptError> {
        let target = request
            .env
            .as_deref()
            .and_then(|raw| MountTarget::parse(raw).ok())
            .unwrap_or(MountTarget::Local);
        self.adopt_target(request, target.clone(), false, None)
            .await
            .map(|adopted| adopted.task_id)
            .map_err(|refusal| match refusal {
                AdoptRefusal::Disconnected => AdoptError::EnvOffline {
                    target: target.as_str().to_owned(),
                },
                AdoptRefusal::Closing { .. } => AdoptError::Closing,
                AdoptRefusal::Timeline { reason, .. } => AdoptError::Timeline { reason },
            })
    }

    fn ended_preview(&self, task_id: &str) -> String {
        let done = self
            .inner
            .state
            .lock()
            .unwrap()
            .tasks
            .get(task_id)
            .and_then(|task| task.ended.borrow().clone());
        done.and_then(|done| {
            done.result
                .structured_content
                .as_ref()?
                .get("preview")?
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_default()
    }

    pub async fn output(&self, task_id: String) -> Result<String, TaskError> {
        let (host_task_id, target) = {
            let state = self.inner.state.lock().unwrap();
            if state.closed {
                return Err(TaskError::Closed);
            }
            let task = state.tasks.get(&task_id).ok_or(TaskError::Unknown)?;
            if let Some(preview) = &task.final_preview
                && task.host_task_id.is_some()
            {
                return Ok(preview.clone());
            }
            (task.host_task_id.clone(), task.target.clone())
        };
        let Some(host_task_id) = host_task_id else {
            return Err(TaskError::Unknown);
        };
        match &target {
            MountTarget::Local => match self
                .inner
                .platform
                .tail(TaskRequest {
                    task_id: host_task_id,
                })
                .await
            {
                Ok(tail) => Ok(tail.text),
                Err(HostPlatformError::TaskUnknown | HostPlatformError::OutputUnavailable(_)) => {
                    Ok(self.ended_preview(&task_id))
                }
                Err(error) => Err(TaskError::Read(AgentError::fault(
                    "BackgroundExec",
                    error.to_string(),
                ))),
            },
            MountTarget::Remote(_) => {
                let remote =
                    RemotePlatformClient::resolve(&self.inner.ctx, &target).map_err(|_| {
                        TaskError::EnvOffline {
                            target: target.as_str().to_owned(),
                        }
                    })?;
                match remote.tail(host_task_id).await {
                    Ok(tail) => Ok(tail.text),
                    Err(error) if error.is_disconnected() => Err(TaskError::EnvOffline {
                        target: target.as_str().to_owned(),
                    }),
                    Err(RemoteEnvError::CallFailed {
                        code: Some(code), ..
                    }) if matches!(code.as_str(), "task_unknown" | "output_unavailable") => {
                        Ok(self.ended_preview(&task_id))
                    }
                    Err(error) => Err(TaskError::Read(AgentError::fault(
                        "BackgroundExec",
                        error.to_string(),
                    ))),
                }
            }
        }
    }

    pub async fn output_page(
        &self,
        task_id: String,
        cursor: u64,
        limit: u64,
    ) -> Result<OutputPage, OutputPageError> {
        if limit == 0 {
            return Err(OutputPageError::InvalidLimit);
        }
        let limit = limit.min(crate::host_platform::output::OUTPUT_PAGE_BYTES_MAX) as usize;
        self.page(&task_id, cursor, limit).await
    }

    async fn page(
        &self,
        task_id: &str,
        cursor: u64,
        limit: usize,
    ) -> Result<OutputPage, OutputPageError> {
        let current = {
            let state = self.inner.state.lock().unwrap();
            if state.closed {
                return Err(OutputPageError::Closed);
            }
            state.tasks.get(task_id).map(|task| {
                (
                    task.host_task_id.clone(),
                    task.target.clone(),
                    task.output_path.clone(),
                )
            })
        };
        let (host_task_id, target, output_path) = match current {
            Some(current) => current,
            None => {
                let through = self.inner.timeline.committed();
                let found = match self
                    .started(task_id, through)
                    .await
                    .map_err(OutputPageError::Read)?
                {
                    Some(start) => {
                        let target = start
                            .env
                            .as_deref()
                            .and_then(|value| MountTarget::parse(value).ok())
                            .unwrap_or(MountTarget::Local);
                        Some((target, start.output_path))
                    }
                    None => self
                        .foreground_output(task_id, through)
                        .await
                        .map_err(OutputPageError::Read)?,
                };
                let (target, output_path) = found.ok_or(OutputPageError::Unknown)?;
                if self.inner.state.lock().unwrap().closed {
                    return Err(OutputPageError::Closed);
                }
                (None, target, output_path)
            }
        };
        match &target {
            MountTarget::Local => {
                if let Some(host_task_id) = host_task_id {
                    match self
                        .inner
                        .platform
                        .output(OutputRequest {
                            task_id: host_task_id,
                            cursor: Some(cursor),
                            limit: Some(limit as u64),
                        })
                        .await
                    {
                        Ok(page) => return Ok(output_page_from_reply(page)),
                        Err(
                            HostPlatformError::TaskUnknown
                            | HostPlatformError::OutputUnavailable(_),
                        ) => {}
                        Err(HostPlatformError::Closed) => return Err(OutputPageError::Closed),
                        Err(error) => {
                            return Err(OutputPageError::Read(AgentError::fault(
                                "BackgroundExec",
                                error.to_string(),
                            )));
                        }
                    }
                }
                if output_path.starts_with(crate::host::BLOB_REF_PREFIX) {
                    let files = self
                        .inner
                        .ctx
                        .get::<crate::host::SessionFiles>()
                        .ok_or(OutputPageError::Unavailable)?;
                    let budget = limit + crate::host_platform::output::PAGE_CHAR_TRAILING_BYTES;
                    let range = AsRef::<dyn crate::host::SessionFilesService>::as_ref(&*files)
                        .read_output_range(
                            self.inner.scope.session_id(),
                            output_path,
                            cursor,
                            budget as u64,
                            self.inner.lifecycle.child_token(),
                        )
                        .await
                        .map_err(|error| match error.code {
                            crate::host::SessionFileErrorCode::NotFound
                            | crate::host::SessionFileErrorCode::Missing
                            | crate::host::SessionFileErrorCode::Disappeared => {
                                OutputPageError::Unavailable
                            }
                            crate::host::SessionFileErrorCode::Cancelled => OutputPageError::Closed,
                            _ => OutputPageError::Read(AgentError::fault(
                                "BackgroundExec",
                                error.to_string(),
                            )),
                        })?;
                    let truncated =
                        range.total_bytes >= crate::host_platform::output::OUTPUT_FILE_BYTE_LIMIT;
                    let mut page = crate::host_platform::output::decode_page(
                        &range.bytes,
                        cursor,
                        limit,
                        truncated,
                    )?;
                    page.total_bytes = range.total_bytes;
                    return Ok(page);
                }
                crate::host_platform::output::page_file(
                    std::path::Path::new(&output_path),
                    cursor,
                    limit,
                )
                .await
            }
            MountTarget::Remote(_) => {
                let remote =
                    RemotePlatformClient::resolve(&self.inner.ctx, &target).map_err(|_| {
                        OutputPageError::EnvOffline {
                            target: target.as_str().to_owned(),
                        }
                    })?;
                if let Some(host_task_id) = host_task_id {
                    match remote
                        .output(&OutputRequest {
                            task_id: host_task_id,
                            cursor: Some(cursor),
                            limit: Some(limit as u64),
                        })
                        .await
                    {
                        Ok(page) => return Ok(output_page_from_reply(page)),
                        Err(error) if error.is_disconnected() => {
                            return Err(OutputPageError::EnvOffline {
                                target: target.as_str().to_owned(),
                            });
                        }
                        Err(RemoteEnvError::CallFailed {
                            code: Some(code), ..
                        }) if matches!(code.as_str(), "task_unknown" | "output_unavailable") => {}
                        Err(error) => {
                            return Err(OutputPageError::Read(AgentError::fault(
                                "BackgroundExec",
                                error.to_string(),
                            )));
                        }
                    }
                }
                let page = remote
                    .output_file(&OutputFileRequest {
                        path: output_path,
                        cursor: Some(cursor),
                        limit: Some(limit as u64),
                    })
                    .await
                    .map_err(|error| match error {
                        error if error.is_disconnected() => OutputPageError::EnvOffline {
                            target: target.as_str().to_owned(),
                        },
                        RemoteEnvError::CallFailed {
                            code: Some(code), ..
                        } if code == "output_unavailable" => OutputPageError::Unavailable,
                        error => OutputPageError::Read(AgentError::fault(
                            "BackgroundExec",
                            error.to_string(),
                        )),
                    })?;
                Ok(output_page_from_reply(page))
            }
        }
    }

    pub async fn wait(&self, task_id: String, timeout_ms: u64) -> Result<ExecEndedData, WaitError> {
        let current = {
            let state = self.inner.state.lock().unwrap();
            if state.closed {
                return Err(WaitError::Closed);
            }
            state.tasks.get(&task_id).map(|task| task.ended.subscribe())
        };
        let Some(mut ended) = current else {
            let through = self.inner.timeline.committed();
            if self
                .started(&task_id, through)
                .await
                .map_err(WaitError::Read)?
                .is_none()
            {
                return Err(WaitError::Unknown);
            }
            let ended = self
                .terminal(&task_id, through)
                .await
                .map_err(WaitError::Read)?;
            if self.inner.state.lock().unwrap().closed {
                return Err(WaitError::Closed);
            }
            return ended.ok_or_else(|| {
                WaitError::Read(AgentError::fault(
                    "BackgroundExec",
                    "owned task has no terminal or live resource",
                ))
            });
        };
        if let Some(done) = ended.borrow().clone() {
            return Ok(done);
        }
        match tokio::time::timeout(
            std::time::Duration::from_millis(timeout_ms),
            ended.wait_for(Option::is_some),
        )
        .await
        {
            Ok(Ok(done)) => Ok(done.clone().expect("waited for Some")),
            Ok(Err(_)) => Err(WaitError::Closed),
            Err(_) => Err(WaitError::Timeout),
        }
    }

    fn pending_stop(&self, task_id: &str) -> Option<watch::Sender<bool>> {
        self.inner
            .state
            .lock()
            .unwrap()
            .tasks
            .get(task_id)
            .map(|task| task.pending_stop.clone())
    }

    pub async fn stop(&self, task_id: String) -> Result<ExecEndedData, TaskError> {
        let current = {
            let mut state = self.inner.state.lock().unwrap();
            if state.closed {
                return Err(TaskError::Closed);
            }
            state.tasks.get_mut(&task_id).map(|task| {
                if task.ended.borrow().is_none() {
                    task.cancel.cancel();
                }
                (task.ended.subscribe(), task.pending_stop.subscribe())
            })
        };
        let Some((mut ended, mut pending)) = current else {
            if self
                .started(&task_id, self.inner.timeline.committed())
                .await
                .map_err(TaskError::Read)?
                .is_none()
            {
                return Err(TaskError::Unknown);
            }
            let ended = self
                .terminal(&task_id, self.inner.timeline.committed())
                .await
                .map_err(TaskError::Read)?;
            if self.inner.state.lock().unwrap().closed {
                return Err(TaskError::Closed);
            }
            return ended.ok_or_else(|| {
                TaskError::Read(AgentError::fault(
                    "BackgroundExec",
                    "owned task has no terminal or live resource",
                ))
            });
        };
        if let Some(done) = ended.borrow().clone() {
            return Ok(done);
        }
        if *pending.borrow() {
            return Err(TaskError::Running);
        }
        let waited = tokio::time::timeout(STOP_REPLY_TIMEOUT, async {
            tokio::select! {
                result = ended.wait_for(Option::is_some) => result
                    .map(|done| done.clone().expect("waited for Some"))
                    .map_err(|_| TaskError::Closed),
                _ = pending.wait_for(|pending| *pending) => Err(TaskError::Running),
            }
        })
        .await;
        match waited {
            Ok(result) => result,
            Err(_) => Err(TaskError::Running),
        }
    }

    fn consume(
        self: &Arc<Self>,
        event: Arc<AgentEvent>,
    ) -> BoxFuture<'static, dim_agent_runtime::Result<()>> {
        match &event.kind {
            EventKind::StopInterrupt(data) if data.scope == InterruptScope::Branch => {
                self.inner.state.lock().unwrap().closing = true;
                self.inner.lifecycle.cancel();
            }
            EventKind::ExecEnded(data) => {
                let this = self.clone();
                let data = data.clone();
                return Box::pin(async move { this.ended(&event.id, data).await });
            }
            _ => {}
        }
        Box::pin(async { Ok(()) })
    }

    async fn ended(&self, event_id: &str, data: ExecEndedData) -> dim_agent_runtime::Result<()> {
        let (task_info, done) = {
            let state = self.inner.state.lock().unwrap();
            let task = state.tasks.get(&data.task_id);
            (
                task.map(|task| {
                    (
                        task.description.clone(),
                        task.env_label.clone(),
                        task.output_path.clone(),
                    )
                }),
                task.map(|task| task.ended.clone()),
            )
        };
        if wakes(&data) {
            let (name, env, output_path) = match task_info {
                Some(info) => info,
                None => match self
                    .started(&data.task_id, self.inner.timeline.committed())
                    .await?
                {
                    Some(start) => (start.description, start.env, start.output_path),
                    None => (data.task_id.clone(), None, String::new()),
                },
            };
            let closing = self.inner.state.lock().unwrap().closing;
            if !closing
                && let Err(error) = self
                    .wake(event_id, &data, name, env.as_deref(), &output_path)
                    .await
            {
                tracing::warn!(%error, task_id = data.task_id, "exec wake was not posted");
            }
        }
        if let Some(done) = done {
            done.send_replace(Some(data));
        }
        Ok(())
    }

    async fn wake(
        &self,
        event_id: &str,
        data: &ExecEndedData,
        name: String,
        env: Option<&str>,
        output_path: &str,
    ) -> dim_agent_runtime::Result<()> {
        match self.inner.timeline.append(wake_input(
            event_id,
            data,
            name,
            env,
            (!output_path.is_empty()).then_some(output_path),
        )) {
            Err(AgentError::Closed(_)) => Ok(()),
            result => result.map(|_| ()),
        }
    }

    fn query(&self, through: u64, filter: QueryFilter) -> TimelineQuery {
        TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: self.inner.from.clone(),
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(filter),
                select: QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: std::num::NonZeroU64::new(128).unwrap(),
                after: None,
            }),
        }
    }

    async fn task_event(
        &self,
        task_id: &str,
        through: u64,
        kind: &str,
    ) -> dim_agent_runtime::Result<Option<AgentEvent>> {
        let mut query = self.query(
            through,
            QueryFilter::And {
                conditions: vec![
                    in_field("kind", &[kind]),
                    in_field("data.task_id", &[task_id]),
                ],
            },
        );
        query.from = self.inner.imported_from.clone();
        query.query.pick = Some(QueryPick::First);
        query.page = Some(QueryPage {
            limit: std::num::NonZeroU64::MIN,
            after: None,
        });
        let QueryOutput::Events { events } = self.inner.timeline.query(query).await?.result else {
            unreachable!("task event selection");
        };
        Ok(events
            .into_iter()
            .next()
            .map(|row| Arc::unwrap_or_clone(row.event)))
    }

    async fn started(
        &self,
        task_id: &str,
        through: u64,
    ) -> dim_agent_runtime::Result<Option<ExecStartedData>> {
        Ok(self
            .task_event(task_id, through, "exec/started")
            .await?
            .map(|event| {
                let EventKind::ExecStarted(data) = event.kind else {
                    unreachable!("task start selection");
                };
                data
            }))
    }

    async fn foreground_output(
        &self,
        task_id: &str,
        through: u64,
    ) -> dim_agent_runtime::Result<Option<(MountTarget, String)>> {
        let mut query = self.query(
            through,
            QueryFilter::And {
                conditions: vec![
                    in_field("kind", &["step/tool-result"]),
                    QueryFilter::Any {
                        field: "data.results".into(),
                        condition: Box::new(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::Compare {
                                    left: QueryOperand::Element {
                                        path: "result.structuredContent.taskId".into(),
                                    },
                                    comparison: QueryComparison::Eq,
                                    right: QueryOperand::Value {
                                        value: task_id.into(),
                                    },
                                },
                                QueryFilter::Present {
                                    value: QueryOperand::Element {
                                        path: "result.structuredContent.outputPath".into(),
                                    },
                                },
                            ],
                        }),
                    },
                ],
            },
        );
        query.from = self.inner.imported_from.clone();
        query.query.pick = Some(QueryPick::Last);
        query.page = Some(QueryPage {
            limit: std::num::NonZeroU64::MIN,
            after: None,
        });
        let QueryOutput::Events { events } = self.inner.timeline.query(query).await?.result else {
            unreachable!("foreground tool result selection");
        };
        let Some(row) = events.into_iter().next() else {
            return Ok(None);
        };
        let EventKind::ToolResult(data) = &row.event.kind else {
            unreachable!("foreground tool result kind");
        };
        for call in &data.results {
            let Some(fields) = &call.result.structured_content else {
                continue;
            };
            if fields.get("taskId").and_then(serde_json::Value::as_str) != Some(task_id) {
                continue;
            }
            let Some(output_path) = fields
                .get("outputPath")
                .and_then(serde_json::Value::as_str)
                .filter(|path| !path.is_empty())
            else {
                continue;
            };
            let target = fields
                .get("env")
                .and_then(serde_json::Value::as_str)
                .and_then(|value| MountTarget::parse(value).ok())
                .unwrap_or(MountTarget::Local);
            return Ok(Some((target, output_path.to_owned())));
        }
        Ok(None)
    }

    async fn terminal(
        &self,
        task_id: &str,
        through: u64,
    ) -> dim_agent_runtime::Result<Option<ExecEndedData>> {
        Ok(self
            .task_event(task_id, through, "exec/ended")
            .await?
            .map(|event| {
                let EventKind::ExecEnded(data) = event.kind else {
                    unreachable!("task terminal selection");
                };
                data
            }))
    }
}

pub(crate) async fn adopt_target(
    background: &BackgroundExec,
    request: AdoptRequest,
    target: MountTarget,
    on_demand: bool,
    launched_on: Option<RemotePlatformClient>,
) -> Result<AdoptedTask, AdoptRefusal> {
    background
        .adopt_target(request, target, on_demand, launched_on)
        .await
}

struct UnpostedWake {
    event_id: String,
    data: ExecEndedData,
    name: String,
    env: Option<String>,
    output_path: String,
}

impl BackgroundExec {
    async fn adopt_target(
        &self,
        request: AdoptRequest,
        target: MountTarget,
        on_demand: bool,
        launched_on: Option<RemotePlatformClient>,
    ) -> Result<AdoptedTask, AdoptRefusal> {
        #[cfg(feature = "testing")]
        testing::pause(&request.output_path).await;
        let _handover = self.inner.tasks.token();
        let launched_on_remote = launched_on.is_some();
        let exec_platform = match launched_on {
            Some(remote) => ExecPlatform::Remote(remote),
            None => {
                match ExecPlatform::for_target(&self.inner.platform, &self.inner.ctx, &target) {
                    Ok(platform) => platform,
                    Err(_) => return Err(AdoptRefusal::Disconnected),
                }
            }
        };
        if self.inner.state.lock().unwrap().closing {
            let stop = stop_owner(&exec_platform, &request.host_task_id).await;
            return Err(AdoptRefusal::Closing { stop });
        }
        if launched_on_remote
            && !target.is_local()
            && let ExecPlatform::Remote(original) = &exec_platform
        {
            let current = match RemotePlatformClient::resolve(&self.inner.ctx, &target) {
                Ok(current) => current,
                Err(_) => return Err(AdoptRefusal::Disconnected),
            };
            if !original.same_dispatch(&current) {
                return Err(AdoptRefusal::Disconnected);
            }
        }
        let (recorded_output_path, local_spill_path) = if target.is_local()
            && let Some(files) = self
                .inner
                .ctx
                .get::<crate::host::SessionFiles>()
                .filter(|files| {
                    AsRef::<dyn crate::host::SessionFilesService>::as_ref(files.as_ref())
                        .uses_blob_store()
                }) {
            match AsRef::<dyn crate::host::SessionFilesService>::as_ref(&*files)
                .reserve_output(
                    self.inner.scope.session_id(),
                    format!("{}.log", request.task_id),
                )
                .await
            {
                Ok(Some(blob_ref)) => (
                    blob_ref,
                    Some(std::path::PathBuf::from(&request.output_path)),
                ),
                Ok(None) => (request.output_path.clone(), None),
                Err(error) => {
                    let stop = stop_owner(&exec_platform, &request.host_task_id).await;
                    return Err(AdoptRefusal::Timeline {
                        reason: error.to_string(),
                        stop,
                    });
                }
            }
        } else {
            (request.output_path.clone(), None)
        };
        let (acquired_tx, acquired_rx) = oneshot::channel::<()>();
        let release_hold = CancellationToken::new();
        let wait_hold = release_hold.clone();
        let release_hold = release_hold.drop_guard();
        let hold_scope = self.inner.scope.clone();
        let hold_ctx = self.inner.ctx.clone();
        let hold_task = self.inner.tasks.spawn(async move {
            let _ = hold_scope
                .keep(&hold_ctx, move || {
                    Box::pin(async move {
                        let _ = acquired_tx.send(());
                        wait_hold.cancelled().await;
                        Ok(serde_json::Value::Null)
                    })
                })
                .await;
        });
        if acquired_rx.await.is_err() {
            drop(release_hold);
            let _ = hold_task.await;
            let stop = stop_owner(&exec_platform, &request.host_task_id).await;
            return Err(AdoptRefusal::Closing { stop });
        }
        let cancel = self.inner.lifecycle.child_token();
        let description = request.description.clone();
        let host_task_id = request.host_task_id.clone();
        let env_label = request.env.clone();
        let committed = {
            let mut state = self.inner.state.lock().unwrap();
            if state.closing {
                Err(AgentError::Closed("BackgroundExec".into()))
            } else {
                let committed = self.inner.timeline.append(
                    EventKind::ExecStarted(ExecStartedData {
                        turn_id: request.turn_id,
                        request_id: request.request_id,
                        call_id: request.call_id,
                        task_id: request.task_id,
                        description: request.description,
                        title: request.title,
                        output_path: recorded_output_path,
                        env: env_label.clone(),
                    })
                    .into(),
                );
                if let Ok(event) = &committed {
                    let EventKind::ExecStarted(data) = &event.kind else {
                        unreachable!("exec/started kind is preserved")
                    };
                    state.tasks.insert(
                        data.task_id.clone(),
                        Task::new(
                            description.clone(),
                            cancel.clone(),
                            Some(host_task_id.clone()),
                            target.clone(),
                            data.env.clone(),
                            data.output_path.clone(),
                        ),
                    );
                }
                committed
            }
        };
        let event = match committed {
            Ok(event) => event,
            Err(error) => {
                let stop = stop_owner(&exec_platform, &host_task_id).await;
                drop(release_hold);
                let _ = hold_task.await;
                #[cfg(feature = "testing")]
                testing::pause_failed_commit(&request.output_path).await;
                return Err(match error {
                    AgentError::Closed(_) => AdoptRefusal::Closing { stop },
                    error => AdoptRefusal::Timeline {
                        reason: error.to_string(),
                        stop,
                    },
                });
            }
        };
        let EventKind::ExecStarted(data) = &event.kind else {
            unreachable!("exec/started kind is preserved")
        };
        let task_id = data.task_id.clone();
        let output_path = data.output_path.clone();
        let returned_output_path = output_path.clone();
        let owner = Arc::clone(&self.inner);
        let platform = exec_platform;
        let supervised = task_id.clone();
        let parent = dim_agent_runtime::core::current_parent_call_id();
        let pending = self.pending_stop(&supervised);
        self.inner.tasks.spawn(async move {
            let run = async {
                let outcome = wait_owner(&platform, &host_task_id, &cancel, pending.as_ref()).await;
                if let OwnerWait::Ended(reply) = &outcome {
                    let mut state = owner.state.lock().unwrap();
                    if let Some(task) = state.tasks.get_mut(&supervised) {
                        task.final_preview = Some(reply.preview.clone());
                    }
                }
                let (status, result) = match outcome {
                    OwnerWait::Ended(mut reply) => {
                        if let Some(local_path) = local_spill_path.as_ref() {
                            if owner.lifecycle.is_cancelled() {
                                reply.output_path = None;
                            } else if let Some(files) = owner.ctx.get::<crate::host::SessionFiles>()
                                && local_path.exists()
                            {
                                let upload_cancel = owner.lifecycle.child_token();
                                match AsRef::<dyn crate::host::SessionFilesService>::as_ref(&*files)
                                    .store_output(
                                        owner.scope.session_id(),
                                        format!("{supervised}.log"),
                                        local_path.clone(),
                                        upload_cancel,
                                    )
                                    .await
                                {
                                    Ok(Some(blob_ref)) => {
                                        reply.output_path = Some(blob_ref);
                                    }
                                    Ok(None) => {}
                                    Err(error) => {
                                        reply.output_path = None;
                                        if !owner.lifecycle.is_cancelled() {
                                            reply.failure = Some(TaskFailure::OutputWriteFailed {
                                                message: error.to_string(),
                                            });
                                        }
                                    }
                                }
                            } else {
                                reply.output_path = None;
                            }
                        }
                        background_result(&supervised, env_label.as_deref(), &reply)
                    }
                    OwnerWait::Disconnected => disconnected_background_result(
                        &target,
                        on_demand,
                        &supervised,
                        &output_path,
                    ),
                    OwnerWait::Failed => background_result(
                        &supervised,
                        env_label.as_deref(),
                        &missing_reply(&output_path),
                    ),
                };
                let mut ended = owner.timeline.append(
                    EventKind::ExecEnded(ExecEndedData {
                        task_id: supervised.clone(),
                        status,
                        result,
                    })
                    .into(),
                );
                let _ = platform.settle(&host_task_id).await;
                if let Some(local_path) = local_spill_path {
                    let _ = tokio::fs::remove_file(local_path).await;
                }
                drop(release_hold);
                let _ = hold_task.await;
                if let Ok(event) = &ended {
                    let published = owner.timeline.published(event.sequence).await.is_ok()
                        || owner.timeline.publication_state().published >= event.sequence;
                    if !published
                        && let Some(error) = owner.timeline.failure().map(AgentError::from)
                    {
                        ended = Err(error);
                    }
                }
                let mut state = owner.state.lock().unwrap();
                if let Err(error) = ended {
                    tracing::warn!(%error, task_id = supervised, "exec/ended was not written");
                    state.tasks.remove(&supervised);
                } else if let Some(task) = state.tasks.get_mut(&supervised) {
                    task.host_task_id = None;
                }
            };
            if let Some(parent) = parent {
                dim_agent_runtime::core::with_parent_call_id(parent, run).await
            } else {
                run.await
            }
        });
        Ok(AdoptedTask {
            task_id,
            output_path: returned_output_path,
        })
    }

    async fn rebuild(&self) -> dim_agent_runtime::Result<(u64, Vec<UnpostedWake>)> {
        let through = self.inner.timeline.committed();
        let mut pending = self.query(
            through,
            QueryFilter::And {
                conditions: vec![
                    in_field("kind", &["exec/started"]),
                    QueryFilter::Not {
                        condition: Box::new(QueryFilter::Exists {
                            condition: Box::new(QueryFilter::And {
                                conditions: vec![
                                    in_field("kind", &["exec/ended"]),
                                    QueryFilter::Compare {
                                        left: QueryOperand::Field {
                                            path: "data.task_id".into(),
                                        },
                                        comparison: QueryComparison::Eq,
                                        right: QueryOperand::Outer {
                                            path: "data.task_id".into(),
                                        },
                                    },
                                ],
                            }),
                        }),
                    },
                ],
            },
        );
        loop {
            let reply = self.inner.timeline.query(pending.clone()).await?;
            let QueryOutput::Events { events } = reply.result else {
                unreachable!("unfinished task selection");
            };
            for row in events {
                let EventKind::ExecStarted(data) = Arc::unwrap_or_clone(row.event).kind else {
                    unreachable!("unfinished task start");
                };
                let target = data
                    .env
                    .as_deref()
                    .and_then(|value| MountTarget::parse(value).ok())
                    .unwrap_or(MountTarget::Local);
                self.inner.state.lock().unwrap().tasks.insert(
                    data.task_id.clone(),
                    Task::new(
                        data.description,
                        CancellationToken::new(),
                        None,
                        target,
                        data.env.clone(),
                        data.output_path.clone(),
                    ),
                );
                self.inner.timeline.append(
                    EventKind::ExecEnded(ExecEndedData {
                        result: recovered_result(
                            data.env.as_deref(),
                            &data.task_id,
                            &data.output_path,
                        ),
                        task_id: data.task_id,
                        status: ExecStatus::Failed,
                    })
                    .into(),
                )?;
            }
            let Some(next) = reply.next else {
                break;
            };
            pending.page.as_mut().unwrap().after = Some(next);
        }
        let mut unposted = Vec::new();
        let mut pending = self.query(through, unposted_filter());
        loop {
            let reply = self.inner.timeline.query(pending.clone()).await?;
            let QueryOutput::Events { events } = reply.result else {
                unreachable!("unposted task result selection");
            };
            for row in events {
                let event = Arc::unwrap_or_clone(row.event);
                let EventKind::ExecEnded(data) = event.kind else {
                    unreachable!("unposted task terminal");
                };
                let (name, env, output_path) = match self.started(&data.task_id, through).await? {
                    Some(start) => (start.description, start.env, start.output_path),
                    None => (data.task_id.clone(), None, String::new()),
                };
                unposted.push(UnpostedWake {
                    event_id: event.id,
                    data,
                    name,
                    env,
                    output_path,
                });
            }
            let Some(next) = reply.next else {
                break;
            };
            pending.page.as_mut().unwrap().after = Some(next);
        }
        Ok((through, unposted))
    }

    fn repost(&self, unposted: Vec<UnpostedWake>) {
        for wake in unposted {
            if let Err(error) = self.inner.timeline.append(wake_input(
                &wake.event_id,
                &wake.data,
                wake.name,
                wake.env.as_deref(),
                (!wake.output_path.is_empty()).then_some(wake.output_path.as_str()),
            )) {
                tracing::warn!(%error, task_id = wake.data.task_id, "lost exec wake was not posted");
            }
        }
    }

    async fn unload(&self) {
        self.inner.state.lock().unwrap().closing = true;
        self.inner.lifecycle.cancel();
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
        let mut state = self.inner.state.lock().unwrap();
        state.closed = true;
        state.tasks.clear();
    }
}

fn in_field(path: &str, values: &[&str]) -> QueryFilter {
    QueryFilter::In {
        value: QueryOperand::Field { path: path.into() },
        values: values.iter().map(|value| (*value).into()).collect(),
    }
}

pub fn unposted_filter() -> QueryFilter {
    let mut conditions = vec![in_field("kind", &["exec/ended"])];
    conditions.extend(vec![
        in_field("data.status", &["completed", "failed"]),
        QueryFilter::Not {
            condition: Box::new(QueryFilter::Exists {
                condition: Box::new(QueryFilter::And {
                    conditions: vec![
                        in_field("kind", &["stop/interrupt"]),
                        in_field("data.scope", &["branch"]),
                        QueryFilter::Compare {
                            left: QueryOperand::Field {
                                path: "position.sequence".into(),
                            },
                            comparison: QueryComparison::Le,
                            right: QueryOperand::Outer {
                                path: "position.sequence".into(),
                            },
                        },
                        QueryFilter::Not {
                            condition: Box::new(QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        in_field(
                                            "kind",
                                            &["branch/start", "branch/resume", "session/forked"],
                                        ),
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "position.sequence".into(),
                                            },
                                            comparison: QueryComparison::Gt,
                                            right: QueryOperand::Outer {
                                                path: "position.sequence".into(),
                                            },
                                        },
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "position.sequence".into(),
                                            },
                                            comparison: QueryComparison::Le,
                                            right: QueryOperand::Root {
                                                path: "position.sequence".into(),
                                            },
                                        },
                                    ],
                                }),
                            }),
                        },
                    ],
                }),
            }),
        },
    ]);
    conditions.push(QueryFilter::Not {
        condition: Box::new(QueryFilter::Exists {
            condition: Box::new(QueryFilter::And {
                conditions: vec![
                    in_field("kind", &["input/message"]),
                    QueryFilter::Any {
                        field: "tags".into(),
                        condition: Box::new(QueryFilter::Compare {
                            left: QueryOperand::Element {
                                path: String::new(),
                            },
                            comparison: QueryComparison::Eq,
                            right: QueryOperand::Concat {
                                parts: vec![
                                    QueryOperand::Value {
                                        value: WAKE_RESULT_TAG.into(),
                                    },
                                    QueryOperand::Outer { path: "id".into() },
                                ],
                            },
                        }),
                    },
                ],
            }),
        }),
    });
    QueryFilter::And { conditions }
}

pub const WAKE_TASK_TAG: &str = "exec-wake-task:";
pub const WAKE_RESULT_TAG: &str = "exec-wake-result:";

pub fn tagged<'a>(event: &'a AgentEvent, prefix: &str) -> Option<&'a str> {
    event
        .tags
        .iter()
        .flatten()
        .find_map(|tag| tag.strip_prefix(prefix))
}

pub(crate) fn wake_input(
    event_id: &str,
    data: &ExecEndedData,
    name: String,
    env: Option<&str>,
    output_path: Option<&str>,
) -> EventDraft {
    let preview: Vec<&str> = match &data.result.content {
        ToolContent::Text(text) => vec![text.as_str()],
        ToolContent::Blocks(blocks) => blocks.iter().filter_map(ToolContentBlock::text).collect(),
    };
    let status = match data.status {
        ExecStatus::Completed => "completed",
        ExecStatus::Failed => "failed",
        ExecStatus::Cancelled => "cancelled",
    };
    let text = match env {
        Some(env) => {
            let output_line = output_path
                .map(|path| format!("\nOutput: {path}"))
                .unwrap_or_default();
            context_block::element(
                "dim-notification",
                &[("source", "exec"), ("task", &data.task_id), ("env", env)],
                &format!(
                    "Background command \"{}\" {status}.\nEnv: {env}{output_line}\nOutput preview:\n{}",
                    context_block::text(&name),
                    context_block::preview(&preview),
                ),
            )
        }
        None => context_block::element(
            "dim-notification",
            &[("source", "exec"), ("task", &data.task_id)],
            &format!(
                "Background command \"{}\" {status}.\nOutput preview:\n{}\nFull result: see the output path in the command result.",
                context_block::text(&name),
                context_block::preview(&preview),
            ),
        ),
    };
    let mut draft = EventDraft::from(EventKind::InputMessage(InputMessageData {
        blocks: vec![context_block::raw(text, None)],
        mode: Some(InputMode::Steer),
        ..Default::default()
    }));
    draft.tags = Some(vec![
        format!("{WAKE_TASK_TAG}{}", data.task_id),
        format!("{WAKE_RESULT_TAG}{event_id}"),
    ]);
    draft
}

pub(crate) fn wakes(data: &ExecEndedData) -> bool {
    data.status != ExecStatus::Cancelled
}

const EXEC_ENTRY: &str = r#"<dim-notification source="exec" task="exec-7f2">: something you started has finished, failed or been cancelled, such as a background command. It is information, not a new request. The output preview belongs to that command. Open the output path with an available file reader. If the work it belongs to is no longer wanted, note the result and do not restart that work."#;

pub struct BackgroundExecPlugin {
    platform: Key<crate::host_platform::HostPlatform>,
    exec: Key<BackgroundExec>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    scope: Key<dim_agent_runtime::SessionScope>,
    guide: Key<GuideEntries>,
    lifecycle: Key<BranchLifecycle>,
}
impl BackgroundExecPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            platform: names.key()?,
            exec: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            scope: names.key()?,
            guide: names.key()?,
            lifecycle: names.key()?,
        })
    }
}
impl DynPlugin for BackgroundExecPlugin {
    fn name(&self) -> &str {
        "BackgroundExec"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.platform.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.scope.erase(),
            self.guide.erase(),
            self.lifecycle.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let scope = ctx.require_at(&self.scope)?;
            let guide = ctx.require_at(&self.guide)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            guide.register(
                ctx,
                GuideScope::Branch(lifecycle.identity().branch_id),
                GuideEntry {
                    markers: vec!["dim-notification".into()],
                    order: 10,
                    text: EXEC_ENTRY.into(),
                },
            )?;
            let QueryOutput::Rows { rows } = timeline
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: None,
                    through: Some(timeline.committed()),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(in_field("kind", &["session/forked"])),
                        select: QuerySelect::Fields {
                            fields: vec!["position".into()],
                        },
                        group_by: vec![],
                        pick: Some(QueryPick::Last),
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: std::num::NonZeroU64::MIN,
                        after: None,
                    }),
                })
                .await?
                .result
            else {
                unreachable!("local fork boundary");
            };
            let from = rows.into_iter().next().map(|row| {
                let [QueryValue::Value { value }] =
                    <[_; 1]>::try_from(row.values).expect("fork boundary position")
                else {
                    unreachable!("fork boundary field");
                };
                let position: TimelinePosition =
                    serde_json::from_value(value).expect("Timeline position contract");
                position
            });
            let QueryOutput::Rows { rows: import_rows } = timeline
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: None,
                    through: Some(timeline.committed()),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(in_field("kind", &["import/imported"])),
                        select: QuerySelect::Fields {
                            fields: vec!["position".into()],
                        },
                        group_by: vec![],
                        pick: Some(QueryPick::Last),
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: std::num::NonZeroU64::MIN,
                        after: None,
                    }),
                })
                .await?
                .result
            else {
                unreachable!("local import boundary");
            };
            let imported_from = import_rows.into_iter().next().map(|row| {
                let [QueryValue::Value { value }] =
                    <[_; 1]>::try_from(row.values).expect("import boundary position")
                else {
                    unreachable!("import boundary field");
                };
                let position: TimelinePosition =
                    serde_json::from_value(value).expect("Timeline position contract");
                position
            });
            let service = Arc::new(BackgroundExec {
                inner: Arc::new(Inner {
                    platform: ctx.require_at(&self.platform)?,
                    timeline,
                    from,
                    imported_from,
                    scope,
                    ctx: ctx.clone(),
                    lifecycle: CancellationToken::new(),
                    tasks: TaskTracker::new(),
                    state: Mutex::new(State::default()),
                }),
            });
            let owner = service.clone();
            ctx.effect(move || async move {
                owner.unload().await;
                Ok(())
            })?;
            let consumer = service.clone();
            let read = service.clone();
            dispatcher
                .consume(
                    ctx,
                    "BackgroundExec".into(),
                    ["exec/ended", "stop/interrupt"].map(String::from).to_vec(),
                    Arc::new(move || {
                        let read = read.clone();
                        Box::pin(async move {
                            let (through, unposted) = read.rebuild().await?;
                            read.repost(unposted);
                            Ok(through)
                        })
                    }),
                    Arc::new(move |event| consumer.consume(event)),
                )
                .await?;
            ctx.provide_at(
                rutis::host::Key::<BackgroundExec>::of()
                    .instance(rutis::host::CtxHost::instance(ctx)),
                service.clone(),
            )?;
            ctx.provide_at(self.exec.clone(), service)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(feature = "testing")]
pub mod testing {
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };
    use tokio::sync::oneshot;

    pub fn completion_watches(background: &super::BackgroundExec, task_id: &str) -> usize {
        background.inner.state.lock().unwrap().tasks[task_id]
            .ended
            .receiver_count()
    }

    type Hold = (PathBuf, oneshot::Sender<()>, oneshot::Receiver<()>);
    static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());
    static FAILED_COMMIT_HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

    type RetainHold = (String, oneshot::Sender<()>, oneshot::Receiver<()>);
    static RETAIN_HOLDS: Mutex<Vec<RetainHold>> = Mutex::new(Vec::new());

    pub struct HeldStart {
        arrived: oneshot::Receiver<()>,
        _release: oneshot::Sender<()>,
    }
    impl HeldStart {
        pub async fn arrived(&mut self) {
            let _ = (&mut self.arrived).await;
        }
    }

    fn hold_in(holds: &Mutex<Vec<Hold>>, dir: &Path) -> HeldStart {
        let (arrive, arrived) = oneshot::channel();
        let (release, released) = oneshot::channel();
        holds
            .lock()
            .unwrap()
            .push((dir.to_owned(), arrive, released));
        HeldStart {
            arrived,
            _release: release,
        }
    }

    async fn pause_in(holds: &Mutex<Vec<Hold>>, output_path: &str) {
        let hold = {
            let mut holds = holds.lock().unwrap();
            let index = holds
                .iter()
                .position(|(dir, ..)| Path::new(output_path).starts_with(dir));
            index.map(|index| holds.swap_remove(index))
        };
        if let Some((_, arrive, released)) = hold {
            let _ = arrive.send(());
            let _ = released.await;
        }
    }

    pub fn hold_start(dir: &Path) -> HeldStart {
        hold_in(&HOLDS, dir)
    }

    pub(super) async fn pause(output_path: &str) {
        pause_in(&HOLDS, output_path).await;
    }

    pub fn hold_failed_commit(dir: &Path) -> HeldStart {
        hold_in(&FAILED_COMMIT_HOLDS, dir)
    }

    pub(super) async fn pause_failed_commit(output_path: &str) {
        pause_in(&FAILED_COMMIT_HOLDS, output_path).await;
    }

    pub async fn closing(background: &super::BackgroundExec) {
        background.inner.lifecycle.cancelled().await;
    }

    pub struct HeldRetain {
        arrived: oneshot::Receiver<()>,
        _release: oneshot::Sender<()>,
    }
    impl HeldRetain {
        pub async fn arrived(&mut self) {
            let _ = (&mut self.arrived).await;
        }
    }

    pub fn hold_retain(command: &str) -> HeldRetain {
        let (arrive, arrived) = oneshot::channel();
        let (release, released) = oneshot::channel();
        RETAIN_HOLDS
            .lock()
            .unwrap()
            .push((command.to_owned(), arrive, released));
        HeldRetain {
            arrived,
            _release: release,
        }
    }

    pub(in crate::workspace_tools) async fn pause_retain(command: &str) {
        let hold = {
            let mut holds = RETAIN_HOLDS.lock().unwrap();
            let index = holds
                .iter()
                .position(|(held, ..)| command.contains(held.as_str()));
            index.map(|index| holds.swap_remove(index))
        };
        if let Some((_, arrive, released)) = hold {
            let _ = arrive.send(());
            let _ = released.await;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::host_platform::{
        ExecShellRuntime, OutputEncoding, ShellEdition, ShellSource, ShellStatus, SpawnConfine,
        SpawnRequest, SpawnStdin, StderrSink, StdoutSink, testing,
    };
    use std::path::{Path, PathBuf};

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dim-stop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn local_platform() -> HostPlatform {
        testing::current(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Fallback,
            output_encoding: OutputEncoding::Utf8,
        }))
    }

    fn local_request(task_id: &str, command: &str, dir: &Path) -> SpawnRequest {
        let dir = dir.to_string_lossy().into_owned();
        SpawnRequest {
            task_id: task_id.into(),
            command: command.into(),
            cwd: dir.clone(),
            workspace: dir.clone(),
            roots: vec![dir.clone()],
            grants: Vec::new(),
            output_dir: dir,
            timeout_ms: None,
            confine: SpawnConfine::None,
            program: None,
            args: Vec::new(),
            stdin: SpawnStdin::Null,
            stdout: StdoutSink::Capture,
            stderr: StderrSink::Merge,
            env: Default::default(),
            remove_env_prefixes: Vec::new(),
            temp_scope: None,
        }
    }

    #[tokio::test]
    async fn local_stop_counts_only_a_cancelled_terminal_as_stopped() {
        let dir = temp_dir();

        let host = local_platform();
        host.spawn(
            local_request("stopped", "sleep 30", &dir),
            never_cancelled(),
        )
        .await
        .unwrap();
        let stopped = stop_owner(&ExecPlatform::Local(Arc::new(host)), "stopped").await;
        assert!(matches!(stopped, StopReport::Stopped));

        let host = local_platform();
        host.spawn(local_request("ended", "true", &dir), never_cancelled())
            .await
            .unwrap();
        let ended = host
            .wait(
                WaitRequest {
                    task_id: "ended".into(),
                    timeout_ms: None,
                },
                never_cancelled(),
            )
            .await
            .unwrap();
        assert_eq!(ended.status, WaitStatus::Exited);
        let report = stop_owner(&ExecPlatform::Local(Arc::new(host)), "ended").await;
        assert!(matches!(report, StopReport::Ended));

        let host = local_platform();
        host.spawn(local_request("gone", "true", &dir), never_cancelled())
            .await
            .unwrap();
        host.wait(
            WaitRequest {
                task_id: "gone".into(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
        host.settle(TaskRequest {
            task_id: "gone".into(),
        })
        .await
        .unwrap();
        let report = stop_owner(&ExecPlatform::Local(Arc::new(host)), "gone").await;
        assert!(matches!(report, StopReport::Unconfirmed));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod stop_report_tests {
    use super::*;

    fn test_reply(status: WaitStatus, failure: Option<TaskFailure>) -> WaitReply {
        WaitReply {
            status,
            text: None,
            exit_code: None,
            signal: None,
            duration_ms: 0,
            output_path: None,
            output_bytes: 0,
            output_truncated: false,
            preview: String::new(),
            preview_truncated: false,
            failure,
            failure_note: None,
        }
    }

    fn stopped_with(
        killed: KillReport,
        status: WaitStatus,
        failure: Option<TaskFailure>,
    ) -> StopReport {
        stop_report(killed, OwnerWait::Ended(test_reply(status, failure)))
    }

    #[test]
    fn local_stop_combinations_match_previous_results() {
        for killed in [
            KillReport::Accepted,
            KillReport::TaskUnknown,
            KillReport::TaskEnded,
            KillReport::Failed,
            KillReport::Disconnected,
        ] {
            let cancelled = if matches!(killed, KillReport::Accepted) {
                StopReport::Stopped
            } else {
                StopReport::Ended
            };
            assert_eq!(stopped_with(killed, WaitStatus::Cancelled, None), cancelled);
            assert_eq!(
                stopped_with(
                    killed,
                    WaitStatus::Cancelled,
                    Some(TaskFailure::OwnerUnloaded)
                ),
                StopReport::Unconfirmed
            );
            assert_eq!(
                stopped_with(killed, WaitStatus::Running, None),
                StopReport::Unconfirmed
            );
            assert_eq!(
                stopped_with(
                    killed,
                    WaitStatus::Failed,
                    Some(TaskFailure::TerminateFailed {
                        message: "kill failed".into()
                    })
                ),
                StopReport::Unconfirmed
            );
        }
        assert_eq!(
            stop_report(KillReport::TaskEnded, OwnerWait::Failed),
            StopReport::Ended
        );
        assert_eq!(
            stop_report(KillReport::Failed, OwnerWait::Failed),
            StopReport::Unconfirmed
        );
        assert_eq!(
            stop_report(KillReport::Disconnected, OwnerWait::Failed),
            StopReport::Unconfirmed
        );
    }
}
