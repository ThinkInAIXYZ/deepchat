use dim_agent_capabilities::host::session_broadcast::{
    SessionBroadcast, SessionBroadcastEvent, session_channel,
};
use dim_agent_runtime::Session;
use dim_agent_runtime::testing::branch_events;
use dim_agent_types::AgentEvent;
use rutis::Ctx;
use rutis::Disposer;
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::mpsc;

pub async fn held_writers(
    held: &mut dim_agent_capabilities::timeline_tree::testing::HeldWriters,
    lines: &[&str],
) {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut seen = std::collections::BTreeSet::new();
        while !lines.iter().all(|line| seen.contains(*line)) {
            seen.insert(held.arrived().await);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the writers of {lines:?} never stopped at the test seam"));
}

pub struct Events {
    history: VecDeque<Arc<AgentEvent>>,
    live: mpsc::UnboundedReceiver<Option<Arc<AgentEvent>>>,
    last: u64,
    ended: bool,
    _listener: Disposer,
}
impl Events {
    pub async fn follow(ctx: &Ctx, session: &Session, branch: &str, after: u64) -> Self {
        let (sender, live) = mpsc::unbounded_channel();
        let branch = branch.to_owned();
        let listener = ctx
            .listen::<SessionBroadcast>()
            .name(session_channel(session.id()))
            .on({
                let branch = branch.clone();
                move |event, _| {
                    match &event.record {
                        SessionBroadcastEvent::Event { branch_id, event }
                            if *branch_id == branch =>
                        {
                            let _ = sender.send(Some(event.clone()));
                        }
                        SessionBroadcastEvent::Event { .. } => {}
                        SessionBroadcastEvent::ApprovalResolved { .. }
                        | SessionBroadcastEvent::Notice(_)
                        | SessionBroadcastEvent::Fence { .. } => {}
                        SessionBroadcastEvent::Closed => {
                            let _ = sender.send(None);
                        }
                    }
                    async { Ok(None) }
                }
            })
            .unwrap();
        let history: VecDeque<_> = branch_events(session, &branch, ..)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event.sequence > after)
            .collect();
        Self {
            history,
            live,
            last: after,
            ended: false,
            _listener: listener,
        }
    }
    pub async fn next(&mut self) -> Option<Arc<AgentEvent>> {
        loop {
            let event = match self.history.pop_front() {
                Some(event) => event,
                None if self.ended => return None,
                None => match self.live.recv().await.flatten() {
                    Some(event) => event,
                    None => {
                        self.ended = true;
                        return None;
                    }
                },
            };
            if event.sequence > self.last {
                self.last = event.sequence;
                return Some(event);
            }
        }
    }
}

pub struct Committed {
    session: Session,
    branch: String,
    last: u64,
}
impl Committed {
    pub fn after(session: &Session, branch: &str, after: u64) -> Self {
        Self {
            session: session.clone(),
            branch: branch.to_owned(),
            last: after,
        }
    }
    pub async fn next(&mut self) -> Arc<AgentEvent> {
        loop {
            let next = branch_events(&self.session, &self.branch, ..)
                .await
                .unwrap()
                .into_iter()
                .find(|event| event.sequence > self.last);
            if let Some(event) = next {
                self.last = event.sequence;
                return event;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }
}

pub type Record = Option<(String, Arc<AgentEvent>)>;
pub struct Broadcast {
    records: Arc<std::sync::Mutex<Vec<Record>>>,
    changed: Arc<tokio::sync::Notify>,
    _listener: Disposer,
}
impl Broadcast {
    pub fn listen(ctx: &Ctx, session_id: &str) -> Self {
        let records: Arc<std::sync::Mutex<Vec<Record>>> = Arc::default();
        let changed = Arc::new(tokio::sync::Notify::new());
        let listener = ctx
            .listen::<SessionBroadcast>()
            .name(session_channel(session_id))
            .on({
                let records = Arc::clone(&records);
                let changed = changed.clone();
                move |event, _| {
                    let record = match &event.record {
                        SessionBroadcastEvent::Event { branch_id, event } => {
                            Some(Some((branch_id.clone(), event.clone())))
                        }
                        SessionBroadcastEvent::Closed => Some(None),
                        SessionBroadcastEvent::ApprovalResolved { .. }
                        | SessionBroadcastEvent::Notice(_)
                        | SessionBroadcastEvent::Fence { .. } => None,
                    };
                    if let Some(record) = record {
                        records.lock().unwrap().push(record);
                        changed.notify_waiters();
                    }
                    async { Ok(None) }
                }
            })
            .unwrap();
        Self {
            records,
            changed,
            _listener: listener,
        }
    }
    pub async fn ended(&self) -> Vec<Record> {
        loop {
            let notified = self.changed.notified();
            {
                let records = self.records.lock().unwrap();
                if records.last().is_some_and(Option::is_none) {
                    return records.clone();
                }
            }
            notified.await;
        }
    }
}

pub struct ProgressWatch {
    rx: tokio::sync::watch::Receiver<dim_agent_capabilities::model_provider::ModelProgress>,
    _stop: tokio_util::sync::DropGuard,
}

impl std::ops::Deref for ProgressWatch {
    type Target =
        tokio::sync::watch::Receiver<dim_agent_capabilities::model_provider::ModelProgress>;
    fn deref(&self) -> &Self::Target {
        &self.rx
    }
}

impl std::ops::DerefMut for ProgressWatch {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.rx
    }
}

pub async fn observe_progress(session: &Session, branch: &str) -> ProgressWatch {
    let provider = session
        .line(branch)
        .and_then(|owner| owner.service::<dim_agent_capabilities::model_provider::ModelProvider>())
        .unwrap();
    let (tx, rx) = tokio::sync::watch::channel(provider.progress());
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let ready = Arc::new(std::sync::Mutex::new(Some(ready_tx)));
    let stop = tokio_util::sync::CancellationToken::new();
    let observe_stop = stop.clone();
    tokio::spawn(async move {
        let listener = Arc::new(
            move |next: dim_agent_capabilities::model_provider::ModelProgress| {
                tx.send_if_modified(|current| {
                    if *current != next {
                        *current = next;
                        true
                    } else {
                        false
                    }
                });
                if let Some(signal) = ready.lock().unwrap().take() {
                    let _ = signal.send(());
                }
                Box::pin(async { Ok(()) })
                    as rutis::host::BoxFuture<'static, Result<(), rutis::Error>>
            },
        );
        provider
            .observe(listener, dim_agent_runtime::cancelled_on(&observe_stop))
            .await;
    });
    let _ = ready_rx.await;
    ProgressWatch {
        rx,
        _stop: stop.drop_guard(),
    }
}

pub fn model_progress(
    session: &Session,
    branch: &str,
) -> dim_agent_capabilities::model_provider::ModelProgress {
    session
        .line(branch)
        .and_then(|owner| owner.service::<dim_agent_capabilities::model_provider::ModelProvider>())
        .unwrap()
        .progress()
}

pub(crate) struct IdleLoopFace {
    unloading: tokio_util::sync::CancellationToken,
}

#[rutis::service(name = "agentLoop")]
impl IdleLoopFace {
    pub fn state(&self) -> dim_agent_runtime::LoopSnapshot {
        dim_agent_runtime::LoopSnapshot::default()
    }

    #[allow(
        clippy::type_complexity,
        reason = "rutis::service parses the raw callback type syntax"
    )]
    pub async fn observe(
        &self,
        listener: Arc<
            dyn Fn(
                    dim_agent_runtime::LoopSnapshot,
                )
                    -> rutis::host::BoxFuture<'static, std::result::Result<(), rutis::Error>>
                + Send
                + Sync,
        >,
        cancelled: Arc<
            dyn Fn() -> rutis::host::BoxFuture<'static, std::result::Result<(), rutis::Error>>
                + Send
                + Sync,
        >,
    ) {
        let cancel = cancelled();
        tokio::pin!(cancel);
        tokio::select! {
            biased;
            _ = self.unloading.cancelled() => return,
            _ = &mut cancel => return,
            result = listener(dim_agent_runtime::LoopSnapshot::default()) => {
                if result.is_err() {
                    return;
                }
            }
        }
        tokio::select! {
            biased;
            _ = self.unloading.cancelled() => {}
            _ = &mut cancel => {}
        }
    }
}

pub fn provide_idle_loop_face(
    ctx: &rutis::Ctx,
    branch: rutis::host::InstanceId,
) -> rutis::Result<()> {
    use rutis::host::{CtxHost, Key};
    ctx.provide_at(
        Key::<IdleLoopFace>::of().instance(branch),
        Arc::new(IdleLoopFace {
            unloading: ctx.cancellation_token(),
        }),
    )?;
    Ok(())
}
