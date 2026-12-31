use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const PAUSED: usize = 1 << (usize::BITS - 1);

pub struct ProcessActivity {
    ready: watch::Sender<bool>,
    shutdown: CancellationToken,
    force: AtomicBool,
    fault: Mutex<Option<ProcessFault>>,
    count: Arc<AtomicUsize>,
    requested: AtomicBool,
    settled: watch::Sender<Option<bool>>,
}

struct AdmissionGuard(Arc<AtomicUsize>);

impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Default for ProcessActivity {
    fn default() -> Self {
        Self::observing(watch::channel(true).0, CancellationToken::new())
    }
}

impl ProcessActivity {
    fn new() -> Self {
        Self::observing(watch::channel(false).0, CancellationToken::new())
    }

    fn observing(ready: watch::Sender<bool>, shutdown: CancellationToken) -> Self {
        let (settled, _) = watch::channel(None);
        Self {
            ready,
            shutdown,
            force: AtomicBool::new(false),
            fault: Mutex::new(None),
            count: Arc::new(AtomicUsize::new(0)),
            requested: AtomicBool::new(false),
            settled,
        }
    }

    fn enter(&self) -> Option<AdmissionGuard> {
        self.count
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count & PAUSED == 0).then_some(count + 1)
            })
            .ok()?;
        Some(AdmissionGuard(self.count.clone()))
    }

    pub async fn keep_typed<T, Fut>(
        activity: &Self,
        caller: &Ctx,
        work: impl FnOnce() -> Fut,
    ) -> std::result::Result<T, ProcessActivityError>
    where
        Fut: std::future::Future<Output = T>,
    {
        let hold = activity
            .enter()
            .ok_or_else(|| ProcessActivityError::Paused {
                message: "Process admission is paused".into(),
            })?;
        let caller_cancel = caller.cancellation_token();
        if caller_cancel.is_cancelled() {
            drop(hold);
            return Err(ProcessActivityError::Cancelled {
                message: "caller row unloaded".into(),
            });
        }
        let outcome = tokio::select! {
            biased;
            _ = caller_cancel.cancelled() => {
                Err(ProcessActivityError::Cancelled {
                    message: "caller row unloaded".into(),
                })
            }
            result = work() => Ok(result),
        };
        drop(hold);
        outcome
    }
}

#[cfg(feature = "testing")]
pub fn process_activity_with_shutdown(shutdown: CancellationToken) -> Arc<ProcessActivity> {
    Arc::new(ProcessActivity::observing(
        watch::channel(false).0,
        shutdown,
    ))
}

pub struct ProcessPublication(Arc<ProcessActivity>);

impl ProcessPublication {
    pub fn pending() -> (Arc<ProcessActivity>, Self) {
        let activity = Arc::new(ProcessActivity::new());
        (activity.clone(), Self(activity))
    }

    pub fn new_pending() -> Arc<ProcessActivity> {
        Arc::new(ProcessActivity::new())
    }

    pub fn publish(&self) {
        open(&self.0);
    }

    pub fn close(&self) {
        let _ = request_shutdown(&self.0, false);
    }
}

pub fn open(activity: &ProcessActivity) {
    activity.ready.send_replace(true);
}

pub fn is_ready(activity: &ProcessActivity) -> bool {
    *activity.ready.borrow() && !activity.shutdown.is_cancelled()
}

pub fn try_pause(activity: &ProcessActivity) -> bool {
    activity
        .count
        .compare_exchange(0, PAUSED, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

pub fn request_shutdown(activity: &ProcessActivity, force: bool) -> bool {
    if force {
        if activity.force.swap(true, Ordering::AcqRel) {
            return false;
        }
        activity.requested.store(true, Ordering::Release);
        activity.count.fetch_or(PAUSED, Ordering::AcqRel);
        activity.shutdown.cancel();
        return true;
    }
    if activity.requested.swap(true, Ordering::AcqRel) {
        return false;
    }
    activity.count.fetch_or(PAUSED, Ordering::AcqRel);
    activity.shutdown.cancel();
    true
}

pub async fn shutdown_requested(activity: &ProcessActivity) {
    activity.shutdown.cancelled().await;
}

pub fn closing_token(activity: &ProcessActivity) -> CancellationToken {
    activity.shutdown.clone()
}

pub fn is_shutdown_requested(activity: &ProcessActivity) -> bool {
    activity.requested.load(Ordering::Acquire) || activity.shutdown.is_cancelled()
}

pub fn forced(activity: &ProcessActivity) -> bool {
    activity.force.load(Ordering::Acquire)
}

pub fn settle_shutdown(activity: &ProcessActivity, success: bool) {
    activity.settled.send_replace(Some(success));
}

pub fn take_fault(activity: &ProcessActivity) -> Option<ProcessFault> {
    activity.fault.lock().expect("process fault").take()
}

pub async fn settled(activity: &ProcessActivity) -> bool {
    let mut settled = activity.settled.subscribe();
    settled
        .wait_for(|success| success.is_some())
        .await
        .map(|success| success.unwrap_or(false))
        .unwrap_or(false)
}

#[rutis::service]
impl ProcessActivity {
    pub async fn activated(&self) -> bool {
        let mut ready = self.ready.subscribe();
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => false,
            result = ready.wait_for(|ready| *ready) => result.is_ok(),
        }
    }

    pub async fn closing(&self) {
        self.shutdown.cancelled().await;
    }

    pub async fn keep<F>(
        &self,
        caller: &Ctx,
        work: F,
    ) -> std::result::Result<serde_json::Value, ProcessActivityError>
    where
        F: FnOnce() -> BoxFuture<
            'static,
            std::result::Result<serde_json::Value, ProcessActivityError>,
        >,
    {
        Self::keep_typed(self, caller, work).await?
    }

    pub fn holds(&self) -> usize {
        self.count.load(Ordering::Acquire) & !PAUSED
    }

    pub async fn shutdown(
        &self,
        request: ShutdownRequest,
    ) -> std::result::Result<ShutdownReply, ShutdownError> {
        if !request_shutdown(self, request.force) {
            return Err(ShutdownError::Conflict {
                message: "Shutdown already requested".into(),
            });
        }
        Ok(ShutdownReply {
            success: settled(self).await,
        })
    }

    pub fn fault(&self, fault: ProcessFault) {
        self.fault
            .lock()
            .expect("process fault")
            .get_or_insert(fault);
        self.count.fetch_or(PAUSED, Ordering::AcqRel);
        self.shutdown.cancel();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ProcessActivityError {
    #[error("{message}")]
    Paused { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    #[serde(rename_all = "camelCase")]
    WorkFailed {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause_data: Option<serde_json::Value>,
    },
}

impl From<rutis::host::CallError> for ProcessActivityError {
    fn from(error: rutis::host::CallError) -> Self {
        if let Some(remote) = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
        {
            return match remote {
                rutis_bridge::session::Error::Remote { message, .. } => Self::WorkFailed {
                    message: message.clone(),
                    cause_code: remote.code().map(str::to_owned),
                    cause_data: remote.data(),
                },
                other => Self::WorkFailed {
                    message: other.to_string(),
                    cause_code: other.code().map(str::to_owned),
                    cause_data: other.data(),
                },
            };
        }
        Self::WorkFailed {
            message: error.to_string(),
            cause_code: None,
            cause_data: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShutdownRequest {
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownReply {
    pub success: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ShutdownError {
    #[error("{message}")]
    Conflict { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessFault {
    pub code: String,
    pub message: String,
}

impl ProcessFault {
    pub fn io(error: std::io::Error) -> Self {
        Self {
            code: "io".into(),
            message: error.to_string(),
        }
    }

    pub fn join(error: tokio::task::JoinError) -> Self {
        Self {
            code: "join".into(),
            message: error.to_string(),
        }
    }
}
