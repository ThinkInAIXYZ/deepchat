use jiff::Timestamp;
use rutis::host::BoxFuture;
use tokio_util::sync::CancellationToken;

pub(crate) trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;

    fn wait_until<'a>(
        &'a self,
        until: Timestamp,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, bool>;
}

pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn wait_until<'a>(
        &'a self,
        until: Timestamp,
        stop: &'a CancellationToken,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let delay = std::time::Duration::try_from(until.duration_since(Timestamp::now()))
                .unwrap_or_default();
            tokio::select! {
                _ = stop.cancelled() => false,
                _ = tokio::time::sleep(delay) => true,
            }
        })
    }
}
