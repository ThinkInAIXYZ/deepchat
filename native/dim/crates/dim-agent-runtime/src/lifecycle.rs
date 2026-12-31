use crate::{AgentError, Result};
use futures_util::FutureExt;
use std::{
    future::Future,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct CloseOnce<T = ()> {
    started: AtomicBool,
    result: watch::Sender<Option<Result<T>>>,
}
impl<T: Clone + Send + Sync + 'static> CloseOnce<T> {
    pub fn finished(&self) -> bool {
        self.result.borrow().is_some()
    }
    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
    pub fn start(
        &self,
        handle: &tokio::runtime::Handle,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> rutis::host::BoxFuture<'static, Result<T>> {
        if !self.started.swap(true, Ordering::AcqRel) {
            let send = self.result.clone();
            handle.spawn(async move {
                let result = AssertUnwindSafe(work)
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| Err(AgentError::fault("close", "cleanup task panicked")));
                send.send_replace(Some(result));
            });
        }
        self.wait()
    }
    pub fn wait(&self) -> rutis::host::BoxFuture<'static, Result<T>> {
        let mut result = self.result.subscribe();
        Box::pin(async move {
            loop {
                if let Some(done) = result.borrow().clone() {
                    return done;
                }
                result
                    .changed()
                    .await
                    .map_err(|_| AgentError::fault("close", "close result channel ended"))?;
            }
        })
    }
}
pub const CAPABILITY_RELOADING: &str = "capability reloading";

pub type CancelledFn = Arc<
    dyn Fn() -> rutis::host::BoxFuture<'static, std::result::Result<(), rutis::Error>>
        + Send
        + Sync,
>;

pub fn cancelled_on(token: &CancellationToken) -> CancelledFn {
    let token = token.clone();
    Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

pub async fn call_until_cancelled<'a, T, E, F>(
    cancelled: CancelledFn,
    cancel: CancellationToken,
    call: F,
) -> std::result::Result<T, E>
where
    F: Future<Output = std::result::Result<T, E>> + Send + 'a,
{
    tokio::pin!(call);
    tokio::select! {
        biased;
        _ = cancelled() => {
            cancel.cancel();
            call.await
        }
        result = &mut call => result,
    }
}

pub async fn read_until_cancelled<'a, T, E, F>(
    cancelled: CancelledFn,
    on_cancel: impl FnOnce() -> E,
    read: impl FnOnce(CancellationToken) -> F,
) -> std::result::Result<T, E>
where
    F: Future<Output = std::result::Result<T, E>> + Send + 'a,
{
    let mut wait = cancelled();
    let already_cancelled =
        std::future::poll_fn(|cx| std::task::Poll::Ready(wait.as_mut().poll(cx).is_ready())).await;
    if already_cancelled {
        return Err(on_cancel());
    }
    let cancel = CancellationToken::new();
    let abandoned = cancel.clone().drop_guard();
    let call = read(cancel.clone());
    tokio::pin!(call);
    tokio::select! {
        biased;
        _ = &mut wait => {
            cancel.cancel();
            Err(on_cancel())
        }
        result = &mut call => {
            abandoned.disarm();
            result
        }
    }
}

#[derive(Clone, Default)]
pub struct FaultReporter(Arc<Faults>);
#[derive(Default)]
struct Faults {
    current: Mutex<Option<AgentError>>,
    changed: watch::Sender<Option<AgentError>>,
}
impl FaultReporter {
    pub fn report(&self, error: AgentError) {
        let mut current = self.0.current.lock().unwrap();
        let taken = match &*current {
            None => true,
            Some(held) => error.is_storage() && !held.is_storage(),
        };
        if !taken {
            return;
        }
        *current = Some(error);
        self.0.changed.send_replace(current.clone());
    }
    pub fn watch(&self) -> watch::Receiver<Option<AgentError>> {
        self.0.changed.subscribe()
    }
    pub fn failure(&self) -> Option<AgentError> {
        self.0.current.lock().unwrap().clone()
    }
    pub(crate) fn hold(&self) -> HeldFaults<'_> {
        HeldFaults(self.0.current.lock().unwrap())
    }
}
pub(crate) struct HeldFaults<'a>(MutexGuard<'a, Option<AgentError>>);
impl HeldFaults<'_> {
    pub(crate) fn failure(&self) -> Option<&AgentError> {
        self.0.as_ref()
    }
}

pub(crate) async fn guarded<T>(
    component: &'static str,
    work: impl Future<Output = Result<T>> + Send,
) -> Result<T> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(AgentError::fault(component, "operation panicked")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    fn a_report_waits_for_the_decision_that_reads_the_faults() {
        let faults = FaultReporter::default();
        let held = faults.hold();
        assert!(held.failure().is_none());
        let changed = faults.watch();
        let (started, arriving) = mpsc::channel();
        let reporter = faults.clone();
        let report = thread::spawn(move || {
            started.send(()).unwrap();
            reporter.report(AgentError::fault("probe", "reported during the decision"));
        });
        arriving.recv().unwrap();
        thread::sleep(Duration::from_millis(50));
        assert!(
            changed.borrow().is_none(),
            "a report landed while the decision held the faults"
        );
        drop(held);
        report.join().unwrap();
        assert!(matches!(faults.failure(), Some(AgentError::Fault { .. })));
    }

    #[test]
    fn the_decision_reads_a_report_that_completed_first() {
        let faults = FaultReporter::default();
        faults.report(AgentError::fault("probe", "first"));
        faults.report(AgentError::Storage("store failed".into()));
        assert!(matches!(
            faults.hold().failure(),
            Some(AgentError::Storage(_))
        ));
        faults.report(AgentError::fault("probe", "later"));
        assert!(
            matches!(faults.hold().failure(), Some(AgentError::Storage(_))),
            "the storage fault stays the winner"
        );
    }
}
