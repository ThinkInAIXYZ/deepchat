use super::keys::KeyFilter;
use crate::{AgentError, BoxFuture, Result, Timeline, panic_message};
use dim_agent_types::{AgentEvent, EventDraft};
use futures_util::FutureExt;
use rutis::host::{ErrorKind, InstanceId};
use rutis::service;
use rutis::{Ctx, Error, Event};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Committed {
    #[serde(skip)]
    name: String,
    event: Arc<AgentEvent>,
}
impl Event for Committed {
    const NAME: &'static str = "";
    type Value = ();
    fn name(&self) -> &str {
        &self.name
    }
}

fn committed_name(instance: InstanceId) -> String {
    format!("dim/timeline/{instance}/committed")
}

type Handler = dyn Fn(Arc<AgentEvent>) -> BoxFuture<'static, Result<()>> + Send + Sync;
pub type Listener = Arc<
    dyn Fn(Arc<AgentEvent>) -> BoxFuture<'static, std::result::Result<(), Error>> + Send + Sync,
>;

struct SubscriptionListener {
    name: String,
    keys: KeyFilter,
    handler: Arc<Handler>,
    progress: DispatchProgress,
}
impl SubscriptionListener {
    async fn on_event(
        &self,
        ctx: &Ctx,
        event: &Committed,
    ) -> std::result::Result<Option<()>, Error> {
        if !self.keys.matches(event.event.kind.key()) {
            return Ok(None);
        }
        let (name, failures) = (&self.name, &self.progress);
        let cancelled = ctx.cancelled();
        let future = match catch_unwind(AssertUnwindSafe(|| (self.handler)(event.event.clone()))) {
            Ok(future) => future,
            Err(panic) => return Err(self::panic(failures, name, panic)),
        };
        tokio::select! {
            _ = cancelled => {}
            result = AssertUnwindSafe(future).catch_unwind() => match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failures.fail(error),
                Err(panic) => return Err(self::panic(failures, name, panic)),
            },
        }
        Ok(None)
    }
}

fn panic(failures: &DispatchProgress, name: &str, payload: Box<dyn std::any::Any + Send>) -> Error {
    failures.fail(AgentError::fault(name, panic_message(payload)));
    rutis::Error::from(ErrorKind::PluginFailed(
        format!("{name} handler panicked").into(),
    ))
}

enum Held {
    Holding(Vec<Arc<AgentEvent>>),
    Live(u64),
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct DispatchState {
    pub sequence: u64,
    pub failure: Option<AgentError>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchSnapshot {
    pub sequence: u64,
    pub failure: Option<crate::SessionFault>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DispatchProgress {
    state: Arc<watch::Sender<DispatchState>>,
}

impl DispatchProgress {
    pub(crate) fn new(sequence: u64) -> Self {
        Self {
            state: Arc::new(
                watch::channel(DispatchState {
                    sequence,
                    failure: None,
                })
                .0,
            ),
        }
    }

    pub(crate) fn fail(&self, error: AgentError) {
        self.state.send_modify(|s| {
            if s.failure.is_none() {
                s.failure = Some(error);
            }
        });
    }

    pub(super) fn admission(&self) -> Result<watch::Ref<'_, DispatchState>> {
        let state = self.state.borrow();
        if let Some(error) = &state.failure {
            return Err(error.clone());
        }
        Ok(state)
    }

    pub(crate) fn failure(&self) -> Option<AgentError> {
        self.state.borrow().failure.clone()
    }

    pub(crate) fn sequence(&self) -> u64 {
        self.state.borrow().sequence
    }

    pub(crate) fn watch(&self) -> watch::Receiver<DispatchState> {
        self.state.subscribe()
    }

    pub(crate) fn snapshot(&self) -> DispatchSnapshot {
        let state = self.state.borrow();
        DispatchSnapshot {
            sequence: state.sequence,
            failure: state.failure.clone().map(Into::into),
        }
    }

    pub(crate) fn notify(&self) {
        self.state.send_modify(|_| {});
    }
}

#[derive(Clone)]
pub struct Dispatcher {
    progress: DispatchProgress,
    instance: InstanceId,
    timeline: Timeline,
}

pub fn append_at_dispatch(
    dispatcher: &Dispatcher,
    expected: u64,
    drafts: Vec<EventDraft>,
) -> Result<Option<Vec<Arc<AgentEvent>>>> {
    dispatcher
        .timeline
        .append_at_guarded(expected, drafts, Some(&dispatcher.progress))
}

#[service]
impl Dispatcher {
    pub(crate) fn new(
        progress: DispatchProgress,
        instance: InstanceId,
        timeline: Timeline,
    ) -> Self {
        Self {
            progress,
            instance,
            timeline,
        }
    }
    pub async fn consume(
        &self,
        ctx: &Ctx,
        name: String,
        keys: Vec<String>,
        rebuild: Arc<dyn Fn() -> BoxFuture<'static, Result<u64>> + Send + Sync>,
        handler: Arc<dyn Fn(Arc<AgentEvent>) -> BoxFuture<'static, Result<()>> + Send + Sync>,
    ) -> Result<()> {
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let held = Arc::new(std::sync::Mutex::new(Held::Holding(Vec::new())));
        struct ReleaseHeld(Arc<std::sync::Mutex<Held>>);
        impl Drop for ReleaseHeld {
            fn drop(&mut self) {
                let mut held = self.0.lock().unwrap();
                if matches!(*held, Held::Holding(_)) {
                    *held = Held::Failed;
                }
            }
        }
        let _guard = ReleaseHeld(held.clone());
        let live = handler.clone();
        let staging = held.clone();
        self.subscribe(ctx, name.clone(), &keys, move |event| {
            let live = live.clone();
            let staging = staging.clone();
            Box::pin(async move {
                {
                    let mut held = staging.lock().unwrap();
                    match &mut *held {
                        Held::Holding(events) => {
                            events.push(event);
                            return Ok(());
                        }
                        Held::Live(covered) if event.sequence <= *covered => return Ok(()),
                        Held::Live(_) => {}
                        Held::Failed => return Ok(()),
                    }
                }
                live(event).await
            })
        })?;
        let through = rebuild().await?;
        loop {
            let batch = {
                let mut held = held.lock().unwrap();
                let Held::Holding(events) = &mut *held else {
                    break;
                };
                if events.is_empty() {
                    *held = Held::Live(through);
                    break;
                }
                std::mem::take(events)
            };
            for event in batch {
                if event.sequence > through {
                    let future = catch_unwind(AssertUnwindSafe(|| handler(event)))
                        .map_err(|payload| AgentError::fault(&name, panic_message(payload)))?;
                    match AssertUnwindSafe(future).catch_unwind().await {
                        Ok(result) => result?,
                        Err(payload) => {
                            return Err(AgentError::fault(&name, panic_message(payload)));
                        }
                    }
                }
            }
        }
        Ok(())
    }
    #[allow(
        clippy::type_complexity,
        reason = "rutis::service parses the raw callback type syntax"
    )]
    pub fn listen(
        &self,
        ctx: &Ctx,
        name: String,
        keys: Vec<String>,
        handler: Listener,
    ) -> Result<()> {
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        self.subscribe(ctx, name, &keys, move |event| {
            let handler = handler.clone();
            Box::pin(async move { handler(event).await.map_err(AgentError::from) })
        })
    }
    pub fn committed(&self) -> u64 {
        self.timeline.committed()
    }
    pub fn sequence(&self) -> u64 {
        self.progress.sequence()
    }
    pub fn fail(&self, fault: crate::SessionFault) {
        self.progress.fail(fault.into());
    }
    pub fn notify(&self) {
        self.progress.notify();
    }
    pub fn dispatch(&self) -> DispatchSnapshot {
        self.progress.snapshot()
    }
    pub async fn reached(&self, sequence: u64) -> std::result::Result<(), crate::SessionFault> {
        let mut state = self.progress.watch();
        loop {
            {
                let current = state.borrow_and_update();
                if let Some(failure) = &current.failure {
                    return Err(failure.clone().into());
                }
                if current.sequence >= sequence {
                    return Ok(());
                }
            }
            if state.changed().await.is_err() {
                return Err(crate::AgentError::Closed("branch dispatch".into()).into());
            }
        }
    }
    pub(crate) async fn run(&self, timeline: Timeline, ctx: Ctx, stop: CancellationToken) {
        let mut reader = timeline.read(timeline.restored_sequence());
        let mut changed = self.progress.watch();
        loop {
            if self.progress.failure().is_some() {
                return;
            }
            let event = tokio::select! {
                _ = stop.cancelled() => return,
                _ = changed.changed() => continue,
                value = reader.next() => match value {
                    Ok(Some(event)) => event,
                    Ok(None) => return,
                    Err(error) => {
                        self.progress.fail(error);
                        return;
                    }
                },
            };
            let sequence = event.sequence;
            let committed = Committed {
                name: committed_name(self.instance),
                event,
            };
            if let Err(error) = ctx.serial(committed).await {
                self.progress.fail(AgentError::from(error));
                return;
            }
            timeline.dispatched(sequence);
            self.progress.state.send_modify(|s| s.sequence = sequence);
        }
    }
}

impl Dispatcher {
    fn subscribe(
        &self,
        ctx: &Ctx,
        name: impl Into<String>,
        keys: &[&str],
        handler: impl Fn(Arc<AgentEvent>) -> BoxFuture<'static, Result<()>> + Send + Sync + 'static,
    ) -> Result<()> {
        let keys = KeyFilter::new(keys)?;
        let handler: Arc<Handler> = Arc::new(handler);
        let listener = Arc::new(SubscriptionListener {
            name: name.into(),
            keys,
            handler,
            progress: self.progress.clone(),
        });
        ctx.listen::<Committed>()
            .name(committed_name(self.instance))
            .on(move |event, call| {
                let listener = listener.clone();
                async move { listener.on_event(call.ctx(), &event).await }
            })
            .map_err(AgentError::from)?;
        Ok(())
    }
}
