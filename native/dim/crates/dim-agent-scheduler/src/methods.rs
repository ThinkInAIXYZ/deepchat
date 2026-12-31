use crate::{
    clock::Clock,
    document::{
        Job, JobView, MAX_TOOL_JOBS_PER_SESSION, Mode, Origin, Schedule, Target, canonical_instant,
    },
    loops::{Lookup, LoopView, Loops, wire_loop},
    runs::{self, Delivery, DeliveryState, SchedulerError, SessionOrigin, stamp},
};
use dim_agent_capabilities::{
    LaunchModelRequest, ProcessActivity, ProcessActivityError, SessionRequest, Sessions,
    SessionsErrorKind,
    file_storage::plugin_files::PluginFiles,
    methods::ManagementMethods,
    settings::{Settings, SettingsChanged, settings_changes},
};
use dim_agent_capabilities::{
    methods::{
        Caller as RpcCaller, Handler, Interruption, MethodCall, MethodDecl, NotifyError, RpcError,
        params, reply,
    },
    settings::SettingsScope,
};
use dim_agent_runtime::{
    CancelledFn, Names, PartRegistry, PartScope, cancelled_on, read_until_cancelled,
};
use dim_agent_types::{InputMode, ModelId, PermissionPreset};
use jiff::{SignedDuration, Timestamp};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const NAMESPACE: &str = "schedule";
const CHANGED_NOTIFICATION: &str = "schedule.changed";
const LOOP_NAMESPACE: &str = "loop";
const DEFAULT_HISTORY_LIMIT: u32 = 20;
const MAX_HISTORY_LIMIT: u32 = 50;

struct SubscriberEntry {
    entry_id: u64,
    caller: RpcCaller,
    replaced: CancellationToken,
}

#[derive(Default)]
struct SubscriberState {
    seq: u64,
    closed: bool,
    next_entry: u64,
    entries: HashMap<String, SubscriberEntry>,
    draining: HashMap<String, (u64, RpcCaller)>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ScheduleChanged<'a> {
    Jobs {
        seq: u64,
    },
    Run {
        seq: u64,
        job_id: &'a str,
        run_id: &'a str,
        state: DeliveryState,
        terminal: bool,
    },
    Reset {
        seq: u64,
    },
}

fn encode_notification(event: ScheduleChanged<'_>) -> Map<String, Value> {
    let Value::Object(map) = serde_json::to_value(event).expect("schedule notification serializes")
    else {
        unreachable!("ScheduleChanged serializes to a JSON object");
    };
    map
}

fn fan_out(entries: &mut HashMap<String, SubscriberEntry>, params: Map<String, Value>) {
    entries.retain(
        |_, entry| match entry.caller.notify(CHANGED_NOTIFICATION, params.clone()) {
            Ok(()) => true,
            Err(NotifyError::Gone) => {
                entry.replaced.cancel();
                false
            }
            Err(NotifyError::TooLarge) => {
                tracing::warn!("schedule.changed notification exceeded frame limit");
                true
            }
            Err(NotifyError::Undeclared) => {
                debug_assert!(false, "schedule.changed must be declared on MethodDecl");
                true
            }
        },
    );
}

#[derive(Clone, Default)]
pub(crate) struct DeliveryHolds {
    inner: Arc<DeliveryHoldsInner>,
}

#[derive(Default)]
struct DeliveryHoldsInner {
    host: std::sync::Mutex<Option<(Ctx, Arc<ProcessActivity>)>>,
    entries: std::sync::Mutex<std::collections::HashMap<String, Arc<DeliveryEntry>>>,
    tasks: TaskTracker,
}

pub(crate) struct DeliveryEntry {
    release: tokio_util::sync::DropGuard,
    task: tokio::task::JoinHandle<()>,
}

impl DeliveryEntry {
    async fn release(self) {
        let Self { release, task } = self;
        drop(release);
        let _ = task.await;
    }
}

pub(crate) struct PendingDelivery {
    entry: Option<DeliveryEntry>,
}

impl PendingDelivery {
    pub(crate) async fn release(mut self) {
        if let Some(entry) = self.entry.take() {
            entry.release().await;
        }
    }
}

impl DeliveryHolds {
    fn bind(&self, ctx: Ctx, activity: Arc<ProcessActivity>) {
        *self.inner.host.lock().expect("delivery host") = Some((ctx, activity));
    }

    async fn clear(&self) {
        *self.inner.host.lock().expect("delivery host") = None;
        let entries: Vec<Arc<DeliveryEntry>> = self
            .inner
            .entries
            .lock()
            .expect("delivery admission")
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        drop(entries);
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
    }

    pub(crate) async fn begin(
        &self,
        fallback_ctx: &Ctx,
        fallback_activity: &Arc<ProcessActivity>,
    ) -> Option<PendingDelivery> {
        let (ctx, activity) = self
            .inner
            .host
            .lock()
            .expect("delivery host")
            .clone()
            .unwrap_or_else(|| (fallback_ctx.clone(), fallback_activity.clone()));
        let (admitted_tx, admitted_rx) = tokio::sync::oneshot::channel::<bool>();
        let token = CancellationToken::new();
        let wait = token.clone();
        let release = token.drop_guard();
        let task = self.inner.tasks.spawn(async move {
            let _ = ProcessActivity::keep_typed(&activity, &ctx, move || async move {
                let _ = admitted_tx.send(true);
                wait.cancelled().await;
            })
            .await;
        });
        if !admitted_rx.await.unwrap_or(false) {
            drop(release);
            let _ = task.await;
            return None;
        }
        Some(PendingDelivery {
            entry: Some(DeliveryEntry { release, task }),
        })
    }

    pub(crate) async fn attach(
        &self,
        run_id: String,
        mut pending: PendingDelivery,
    ) -> Arc<DeliveryEntry> {
        let entry = pending.entry.take().expect("pending delivery");
        let (kept, extra) = {
            let mut holds = self.inner.entries.lock().expect("delivery admission");
            if let Some(existing) = holds.get(&run_id) {
                (existing.clone(), Some(entry))
            } else {
                let entry = Arc::new(entry);
                holds.insert(run_id, entry.clone());
                (entry, None)
            }
        };
        if let Some(extra) = extra {
            extra.release().await;
        }
        kept
    }

    pub(crate) async fn reconcile(
        &self,
        active: &[Delivery],
        fallback_ctx: &Ctx,
        fallback_activity: &Arc<ProcessActivity>,
    ) {
        let stale: Vec<Arc<DeliveryEntry>> = {
            let mut holds = self.inner.entries.lock().expect("delivery admission");
            let remove: Vec<String> = holds
                .keys()
                .filter(|id| {
                    !active
                        .iter()
                        .any(|run| run.run_id == **id && run.state == DeliveryState::Delivering)
                })
                .cloned()
                .collect();
            remove
                .into_iter()
                .filter_map(|id| holds.remove(&id))
                .collect()
        };
        for entry in stale {
            release_delivery_entry(entry).await;
        }
        for run in active
            .iter()
            .filter(|run| run.state == DeliveryState::Delivering)
        {
            let present = self
                .inner
                .entries
                .lock()
                .expect("delivery admission")
                .contains_key(&run.run_id);
            if !present && let Some(pending) = self.begin(fallback_ctx, fallback_activity).await {
                self.attach(run.run_id.clone(), pending).await;
            }
        }
    }

    pub(crate) async fn settle(&self, run_id: &str) {
        let removed = self
            .inner
            .entries
            .lock()
            .expect("delivery admission")
            .remove(run_id);
        if let Some(entry) = removed {
            release_delivery_entry(entry).await;
        }
    }
}

pub(crate) async fn release_delivery_entry(entry: Arc<DeliveryEntry>) {
    if let Ok(entry) = Arc::try_unwrap(entry) {
        entry.release().await;
    }
}

pub(crate) struct SchedulerDeliveryHost {
    activity: Key<ProcessActivity>,
    deliveries: DeliveryHolds,
}

impl SchedulerDeliveryHost {
    pub(crate) fn new(names: &Names<'_>, deliveries: DeliveryHolds) -> rutis::Result<Self> {
        Ok(Self {
            activity: names.key()?,
            deliveries,
        })
    }
}

impl DynPlugin for SchedulerDeliveryHost {
    fn name(&self) -> &str {
        "SchedulerDeliveryHost"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.activity.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let activity = ctx.require_at(&self.activity)?;
            self.deliveries.bind(ctx.clone(), activity);
            let deliveries = self.deliveries.clone();
            ctx.effect(move || async move {
                deliveries.clear().await;
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}

pub struct SchedulerPlugin {
    activity: Key<ProcessActivity>,
    pub(crate) deliveries: DeliveryHolds,
    settings: Key<Settings>,
    files: Key<dim_agent_capabilities::file_storage::plugin_files::PluginFiles>,
    methods: Key<ManagementMethods>,
    sessions: Key<Sessions>,
    parts: Key<PartRegistry>,
    texts: Arc<crate::SchedulerTexts>,
    clock: Arc<dyn Clock>,
    #[cfg(feature = "testing")]
    testing: Option<crate::testing::TestingOptions>,
}

impl SchedulerPlugin {
    pub fn new(names: &Names<'_>, texts: Arc<crate::SchedulerTexts>) -> rutis::Result<Self> {
        Ok(Self {
            activity: names.key()?,
            deliveries: Default::default(),
            settings: names.key()?,
            files: names.key()?,
            methods: names.key()?,
            sessions: names.key()?,
            parts: names.key()?,
            texts,
            clock: Arc::new(crate::clock::SystemClock),
            #[cfg(feature = "testing")]
            testing: None,
        })
    }

    #[cfg(feature = "testing")]
    pub fn new_with_testing(
        names: &Names<'_>,
        texts: Arc<crate::SchedulerTexts>,
        testing: crate::testing::TestingOptions,
    ) -> rutis::Result<Self> {
        Ok(Self {
            clock: testing.clock.clone(),
            testing: Some(testing),
            ..Self::new(names, texts)?
        })
    }
}

impl DynPlugin for SchedulerPlugin {
    fn name(&self) -> &str {
        "Scheduler"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.activity.erase(),
            self.settings.erase(),
            self.files.erase(),
            self.methods.erase(),
            self.sessions.erase(),
            self.parts.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let activity = ctx.require_at(&self.activity)?;
            let settings = ctx.require_at(&self.settings)?;
            let files = ctx.require_at(&self.files)?;
            let methods = ctx.require_at(&self.methods)?;
            let sessions = ctx.require_at(&self.sessions)?;
            let parts = ctx.require_at(&self.parts)?;
            let apply_ctx = ctx.clone();
            let apply_activity = activity.clone();
            let clock = self.clock.clone();
            let deliveries = self.deliveries.clone();
            let texts = self.texts.clone();
            #[cfg(feature = "testing")]
            let testing = self.testing.clone();
            ProcessActivity::keep_typed(&activity, ctx, || async move {
                dim_agent_capabilities::settings::register_private_checked(
                    &settings,
                    &apply_ctx,
                    crate::document::source_declaration(),
                    crate::document::check_document,
                )?;
                let shared = Arc::new(Shared {
                    ctx: apply_ctx.clone(),
                    activity: apply_activity.clone(),
                    clock,
                    deliveries,
                    sessions,
                    settings,
                    files,
                    pruning: tokio::sync::Mutex::new(()),
                    settling: tokio::sync::Mutex::new(()),
                    loops: tokio::sync::Mutex::new(()),
                    live_loops: std::sync::atomic::AtomicBool::new(false),
                    loop_lookup: std::sync::atomic::AtomicBool::new(false),
                    stop: apply_ctx.cancellation_token(),
                    tasks: TaskTracker::new(),
                    retention: Default::default(),
                    subscribers: Mutex::default(),
                    #[cfg(feature = "testing")]
                    holds: testing.as_ref().map(|testing| testing.holds.clone()),
                    #[cfg(feature = "testing")]
                    signals: testing.as_ref().map(|testing| testing.signals.clone()),
                });
                let cleanup = shared.clone();
                apply_ctx.effect(move || async move {
                    cleanup.stop.cancel();
                    cleanup.tasks.close();
                    cleanup.tasks.wait().await;
                    Ok(())
                })?;
                let jobs = Arc::new(ScheduleJobs {
                    shared: shared.clone(),
                });
                apply_ctx.provide_as::<ScheduleJobs>(jobs.clone())?;
                let loops = Arc::new(crate::loops::Loops {
                    shared: shared.clone(),
                });
                apply_ctx.provide_as::<crate::loops::Loops>(loops.clone())?;
                ManagementMethods::register_handler(
                    &methods,
                    &apply_ctx,
                    NAMESPACE,
                    vec![
                        MethodDecl::new("schedule.list", false, Interruption::Report),
                        MethodDecl::new("schedule.save", true, Interruption::Drain),
                        MethodDecl::new("schedule.delete", true, Interruption::Drain),
                        MethodDecl::new("schedule.set_enabled", true, Interruption::Drain),
                        MethodDecl::new("schedule.history", false, Interruption::Report),
                        MethodDecl::new("schedule.run_now", true, Interruption::Drain),
                        MethodDecl {
                            name: "schedule.subscribe".into(),
                            mutating: false,
                            interruption: Interruption::Drain,
                            progress: false,
                            notifications: vec![CHANGED_NOTIFICATION.into()],
                        },
                        MethodDecl::new("schedule.unsubscribe", false, Interruption::Drain),
                    ],
                    handler(shared.clone()),
                )?;
                ManagementMethods::register_handler(
                    &methods,
                    &apply_ctx,
                    LOOP_NAMESPACE,
                    vec![MethodDecl::new("loop.list", false, Interruption::Report)],
                    loop_handler(loops.clone()),
                )?;
                let jobs_notifier = shared.clone();
                let settings_disposer = apply_ctx
                    .listen::<SettingsChanged>()
                    .name(settings_changes(crate::document::SCHEDULE_SOURCE))
                    .on(move |_, _| {
                        jobs_notifier.notify_jobs();
                        async { Ok(None) }
                    })?;
                let reset_subscribers = shared.clone();
                apply_ctx.effect(move || async move {
                    if let Err(error) = settings_disposer.dispose().await {
                        tracing::warn!(%error, "scheduler settings listener disposal failed");
                    }
                    reset_subscribers.close_subscribers_with_reset();
                    Ok(())
                })?;
                let active = runs::read(&shared.files, &shared.stop)
                    .await
                    .map_err(|error| {
                        rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                            format!("scheduler delivery history: {error}").into(),
                        ))
                    })?;
                shared
                    .deliveries
                    .reconcile(&active, &apply_ctx, &apply_activity)
                    .await;
                let looped = crate::loops::read(&shared.files, &shared.stop)
                    .await
                    .map_err(|error| {
                        rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                            format!("scheduler loops: {error}").into(),
                        ))
                    })?;
                loops.note_live(&looped);
                crate::engine::recover(
                    &shared,
                    active
                        .iter()
                        .filter(|run| run.has_stop_timer())
                        .cloned()
                        .collect(),
                );
                {
                    let startup = shared.clone();
                    let loops_startup = loops.clone();
                    shared.spawn(async move {
                        #[cfg(feature = "testing")]
                        if let Some(signals) = &startup.signals {
                            signals.startup_waiting();
                        }
                        if !startup.activated().await {
                            return;
                        }
                        crate::engine::settle_delivering(&startup).await;
                        note_loop_lookup(&startup, loops_startup.settle_delivering().await);
                    });
                }
                {
                    let owner = shared.clone();
                    shared.spawn(async move {
                        if !owner.activated().await {
                            return;
                        }
                        crate::engine::prune(owner).await;
                    });
                }
                parts.register(
                    &apply_ctx,
                    PartScope::Session,
                    "SchedulerSession",
                    move |mount| {
                        Ok(Some(Box::new(crate::SchedulerSession::new(
                            mount.names,
                            texts.description.clone(),
                        )?)))
                    },
                )?;
                let timer = shared.clone();
                shared.spawn(async move {
                    if !timer.activated().await {
                        return;
                    }
                    let mut ticks = 0u32;
                    loop {
                        let until = timer.now() + std::time::Duration::from_secs(1);
                        #[cfg(feature = "testing")]
                        if let Some(signals) = &timer.signals {
                            signals.timer_wait(u64::from(ticks), until);
                        }
                        if !timer.pause_until(until).await {
                            break;
                        }
                        if let Err(error) = crate::engine::tick(&timer).await {
                            tracing::warn!(%error, "scheduler tick failed");
                        }
                        if let Err(error) = loops.evaluate().await {
                            tracing::warn!(%error, "scheduler loop pass failed");
                        }
                        ticks += 1;
                        let minute = ticks.is_multiple_of(60);
                        if minute {
                            crate::engine::settle_delivering(&timer).await;
                        }
                        if minute || timer.loop_lookup_pending() {
                            note_loop_lookup(&timer, loops.settle_delivering().await);
                        }
                        if minute && timer.retention_pending() {
                            crate::engine::prune(timer.clone()).await;
                        }
                        #[cfg(feature = "testing")]
                        if let Some(signals) = &timer.signals {
                            signals.tick();
                        }
                    }
                });
                Ok(Effect::Done)
            })
            .await
            .map_err(|error| {
                rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                    error.to_string().into(),
                ))
            })?
        })
    }
}

pub(crate) struct Shared {
    pub(crate) ctx: Ctx,
    pub(crate) activity: Arc<ProcessActivity>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) deliveries: DeliveryHolds,
    pub(crate) sessions: Arc<Sessions>,
    pub(crate) settings: Arc<Settings>,
    pub(crate) files: Arc<PluginFiles>,
    pub(crate) pruning: tokio::sync::Mutex<()>,
    pub(crate) settling: tokio::sync::Mutex<()>,
    pub(crate) loops: tokio::sync::Mutex<()>,
    pub(crate) live_loops: std::sync::atomic::AtomicBool,
    pub(crate) loop_lookup: std::sync::atomic::AtomicBool,
    pub(crate) stop: CancellationToken,
    pub(crate) tasks: TaskTracker,
    pub(crate) retention: std::sync::atomic::AtomicBool,
    subscribers: Mutex<SubscriberState>,
    #[cfg(feature = "testing")]
    pub(crate) holds: Option<Arc<crate::testing::Holds>>,
    #[cfg(feature = "testing")]
    pub(crate) signals: Option<Arc<crate::testing::Signals>>,
}

pub(crate) fn admission_error(error: ProcessActivityError) -> SchedulerError {
    match error {
        ProcessActivityError::Paused { message } => SchedulerError::service_reloading(message),
        ProcessActivityError::Cancelled { message } => SchedulerError::cancelled(message),
        ProcessActivityError::WorkFailed { message, .. } => {
            SchedulerError::service_unavailable(message)
        }
    }
}

impl Shared {
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        if !self.stop.is_cancelled() {
            self.tasks.spawn(task);
        }
    }

    pub(crate) fn retention_pending(&self) -> bool {
        self.retention.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn loop_lookup_pending(&self) -> bool {
        self.loop_lookup.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) async fn default_branch(&self, session_id: &str) -> Result<String, SchedulerError> {
        self.sessions
            .default_branch_id(SessionRequest {
                session_id: session_id.to_owned(),
            })
            .await
            .map(|reply| reply.default_branch_id)
            .map_err(|error| {
                let kind = error.kind();
                sessions_error(
                    kind,
                    format!(
                        "the Session's default branch was not read: {}",
                        kind.as_str()
                    ),
                )
            })
    }

    pub(crate) async fn pause(&self, delay: std::time::Duration) -> bool {
        self.pause_until(self.now() + SignedDuration::try_from(delay).unwrap())
            .await
    }

    pub(crate) async fn pause_until(&self, until: Timestamp) -> bool {
        self.clock.wait_until(until, &self.stop).await
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.clock.now()
    }

    pub(crate) async fn activated(&self) -> bool {
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => false,
            activated = self.activity.activated() => activated,
        }
    }

    async fn subscribe(
        self: &Arc<Self>,
        caller: RpcCaller,
        cancel: &CancellationToken,
    ) -> Result<SubscribeReply, SchedulerError> {
        let connection_id = caller.id().to_owned();
        let (seq, entry_id, replaced) = loop {
            let wait_previous = {
                let mut state = self.subscribers.lock().expect("scheduler subscribers");
                if state.closed {
                    return Err(SchedulerError::service_reloading("Scheduler is closing"));
                }
                if caller.is_closed() {
                    return Ok(SubscribeReply { seq: state.seq });
                }
                if let Some(previous) = state.entries.get(&connection_id)
                    && !previous.caller.is_released()
                {
                    Some(previous.caller.released())
                } else if let Some((_, previous)) = state.draining.get(&connection_id)
                    && !previous.is_released()
                {
                    Some(previous.released())
                } else {
                    state.draining.remove(&connection_id);
                    let entry_id = state.next_entry;
                    state.next_entry = state.next_entry.wrapping_add(1);
                    let replaced = CancellationToken::new();
                    if let Some(previous) = state.entries.insert(
                        connection_id.clone(),
                        SubscriberEntry {
                            entry_id,
                            caller: caller.clone(),
                            replaced: replaced.clone(),
                        },
                    ) {
                        previous.replaced.cancel();
                    }
                    break (state.seq, entry_id, replaced);
                }
            };
            if let Some(previous_released) = wait_previous {
                tokio::select! {
                    biased;
                    _ = self.stop.cancelled() => {
                        return Err(SchedulerError::service_reloading("Scheduler is closing"));
                    }
                    _ = cancel.cancelled() => {
                        return Err(SchedulerError::cancelled("schedule.subscribe cancelled"));
                    }
                    _ = caller.closed() => {
                        let state = self.subscribers.lock().expect("scheduler subscribers");
                        return Ok(SubscribeReply { seq: state.seq });
                    }
                    _ = previous_released => {}
                }
            }
        };
        let owner = self.clone();
        let stop = self.stop.clone();
        self.spawn(async move {
            tokio::select! {
                biased;
                _ = stop.cancelled() => {}
                _ = replaced.cancelled() => {}
                _ = caller.closed() => {
                    owner.remove_subscriber_if_matches(&connection_id, entry_id);
                }
            }
        });
        Ok(SubscribeReply { seq })
    }

    fn unsubscribe(self: &Arc<Self>, caller: &RpcCaller) -> UnsubscribeReply {
        let connection_id = caller.id().to_owned();
        let (unsubscribed, draining) = {
            let mut state = self.subscribers.lock().expect("scheduler subscribers");
            match state.entries.remove(&connection_id) {
                Some(entry) => {
                    entry.replaced.cancel();
                    let draining = if !entry.caller.is_released() {
                        state.draining.insert(
                            connection_id.clone(),
                            (entry.entry_id, entry.caller.clone()),
                        );
                        Some((entry.entry_id, entry.caller))
                    } else {
                        None
                    };
                    (true, draining)
                }
                None => (false, None),
            }
        };
        if let Some((entry_id, previous)) = draining {
            let owner = self.clone();
            let stop = self.stop.clone();
            self.spawn(async move {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => {}
                    _ = previous.released() => {
                        owner.clear_draining_if_matches(&connection_id, entry_id);
                    }
                }
            });
        }
        UnsubscribeReply { unsubscribed }
    }

    fn clear_draining_if_matches(&self, connection_id: &str, entry_id: u64) {
        let mut state = self.subscribers.lock().expect("scheduler subscribers");
        if state
            .draining
            .get(connection_id)
            .is_some_and(|(draining_id, _)| *draining_id == entry_id)
        {
            state.draining.remove(connection_id);
        }
    }

    fn remove_subscriber_if_matches(&self, connection_id: &str, entry_id: u64) {
        let mut state = self.subscribers.lock().expect("scheduler subscribers");
        if state
            .entries
            .get(connection_id)
            .is_some_and(|entry| entry.entry_id == entry_id)
        {
            state.entries.remove(connection_id);
        }
    }

    pub(crate) fn notify_jobs(&self) {
        let mut state = self.subscribers.lock().expect("scheduler subscribers");
        if state.closed {
            return;
        }
        state.seq = state.seq.saturating_add(1);
        if state.entries.is_empty() {
            return;
        }
        let params = encode_notification(ScheduleChanged::Jobs { seq: state.seq });
        fan_out(&mut state.entries, params);
    }

    pub(crate) fn notify_run(&self, run: &Delivery) {
        let mut state = self.subscribers.lock().expect("scheduler subscribers");
        if state.closed {
            return;
        }
        state.seq = state.seq.saturating_add(1);
        if state.entries.is_empty() {
            return;
        }
        let params = encode_notification(ScheduleChanged::Run {
            seq: state.seq,
            job_id: &run.job_id,
            run_id: &run.run_id,
            state: run.state,
            terminal: run.state.is_terminal(),
        });
        fan_out(&mut state.entries, params);
    }

    fn close_subscribers_with_reset(&self) {
        let mut state = self.subscribers.lock().expect("scheduler subscribers");
        if state.closed {
            return;
        }
        state.closed = true;
        state.draining.clear();
        state.seq = state.seq.saturating_add(1);
        if state.entries.is_empty() {
            return;
        }
        let params = encode_notification(ScheduleChanged::Reset { seq: state.seq });
        for (_, entry) in state.entries.drain() {
            let _ = entry.caller.notify(CHANGED_NOTIFICATION, params.clone());
            entry.replaced.cancel();
        }
    }
}

fn sessions_error(kind: SessionsErrorKind, message: impl Into<String>) -> SchedulerError {
    match kind {
        SessionsErrorKind::SessionClosed => SchedulerError::session_closed(message),
        SessionsErrorKind::Reloading => SchedulerError::service_reloading(message),
        _ => SchedulerError::service_unavailable(message),
    }
}

fn note_loop_lookup(shared: &Shared, answer: Result<Lookup, SchedulerError>) {
    let tick = match answer {
        Ok(Lookup::NextTick) => true,
        Ok(Lookup::Settled | Lookup::NextMinute) => false,
        Err(error) => {
            tracing::warn!(%error, "scheduler loop lookup pass failed");
            false
        }
    };
    shared
        .loop_lookup
        .store(tick, std::sync::atomic::Ordering::Release);
    #[cfg(feature = "testing")]
    if let Some(signals) = &shared.signals {
        signals.loop_lookup_done();
    }
}

fn handler(shared: Arc<Shared>) -> Handler {
    Arc::new(move |call, cancel, _progress| {
        let MethodCall {
            method,
            params: value,
            origin,
        } = call;
        let shared = shared.clone();
        Box::pin(async move { dispatch(&shared, &method, value, origin.caller, &cancel).await })
    })
}

fn loop_handler(loops: Arc<Loops>) -> Handler {
    Arc::new(move |call, cancel, _progress| {
        let MethodCall {
            method,
            params: value,
            ..
        } = call;
        let loops = loops.clone();
        Box::pin(async move {
            match method.as_str() {
                "loop.list" => {
                    let input: LoopListAllParams = params(value)?;
                    let page = loops
                        .list_all(
                            input.cursor.as_deref(),
                            input.limit,
                            input.live_only,
                            &cancel,
                        )
                        .await?;
                    reply(LoopListAllReply {
                        loops: page.loops.iter().map(wire_loop).collect(),
                        next_cursor: page.next_cursor,
                    })
                }
                _ => Err(RpcError::unknown_method()),
            }
        })
    })
}

impl From<SchedulerError> for RpcError {
    fn from(error: SchedulerError) -> Self {
        RpcError::service(error.code(), error.message())
    }
}

fn read_failure(error: dim_agent_capabilities::settings::SettingsFaceError) -> SchedulerError {
    use dim_agent_capabilities::settings::SettingsFaceError;
    match error {
        SettingsFaceError::Invalid | SettingsFaceError::InvalidDocument { .. } => {
            SchedulerError::invalid_data(error.to_string())
        }
        error => SchedulerError::service_unavailable(error.to_string()),
    }
}

fn write_failure(error: dim_agent_capabilities::settings::SettingsFaceError) -> SchedulerError {
    use dim_agent_capabilities::settings::SettingsFaceError;
    match error {
        SettingsFaceError::Conflict => SchedulerError::schedule_conflict(error.to_string()),
        SettingsFaceError::Invalid | SettingsFaceError::InvalidDocument { .. } => {
            SchedulerError::schedule_invalid(error.to_string())
        }
        error => SchedulerError::service_unavailable(error.to_string()),
    }
}

pub(crate) async fn read_document(
    shared: &Shared,
    cancel: &CancellationToken,
) -> Result<
    dim_agent_capabilities::settings::SettingsSnapshot<crate::document::ScheduleDocument>,
    SchedulerError,
> {
    let snapshot = dim_agent_capabilities::settings::read_private(
        &shared.settings,
        crate::document::SCHEDULE_SOURCE,
        SettingsScope::User,
        cancel,
    )
    .await
    .map_err(dim_agent_capabilities::settings::SettingsFaceError::from)
    .map_err(read_failure)?;
    let document: crate::document::ScheduleDocument = serde_json::from_value(snapshot.document)
        .map_err(|error| SchedulerError::invalid_data(error.to_string()))?;
    Ok(dim_agent_capabilities::settings::SettingsSnapshot {
        revision: snapshot.revision,
        document,
    })
}

pub(crate) async fn replace_document(
    shared: &Shared,
    expected_revision: &str,
    document: crate::document::ScheduleDocument,
    cancel: &CancellationToken,
) -> Result<
    dim_agent_capabilities::settings::SettingsSnapshot<crate::document::ScheduleDocument>,
    dim_agent_capabilities::settings::SettingsFaceError,
> {
    let value = serde_json::to_value(&document).map_err(|error| {
        dim_agent_capabilities::settings::SettingsFaceError::InvalidDocument {
            message: error.to_string(),
        }
    })?;
    let snapshot = dim_agent_capabilities::settings::replace_private(
        &shared.settings,
        crate::document::SCHEDULE_SOURCE,
        SettingsScope::User,
        expected_revision,
        value,
        cancel,
    )
    .await?;
    let document: crate::document::ScheduleDocument = serde_json::from_value(snapshot.document)
        .map_err(
            |error| dim_agent_capabilities::settings::SettingsFaceError::InvalidDocument {
                message: error.to_string(),
            },
        )?;
    Ok(dim_agent_capabilities::settings::SettingsSnapshot {
        revision: snapshot.revision,
        document,
    })
}

async fn dispatch(
    shared: &Arc<Shared>,
    method: &str,
    value: Value,
    caller: Option<RpcCaller>,
    cancel: &CancellationToken,
) -> Result<Value, RpcError> {
    let jobs = ScheduleJobs {
        shared: shared.clone(),
    };
    fn encode(reply: &impl Serialize) -> Value {
        serde_json::to_value(reply).expect("reply serializes")
    }
    match method {
        "schedule.list" => {
            let _: ListParams = params(value)?;
            let reply = jobs
                .list(JobListRequest::default(), cancelled_on(cancel))
                .await?;
            Ok(encode(&reply))
        }
        "schedule.save" => {
            let input: SaveParams = params(value)?;
            let request = input.write_request();
            let reply = match request.job_id {
                Some(_) => jobs.update(request).await?,
                None => jobs.create(request).await?,
            };
            Ok(encode(&reply))
        }
        "schedule.delete" => {
            let input: DeleteParams = params(value)?;
            let reply = jobs
                .delete(JobRequest {
                    job_id: input.job_id,
                })
                .await?;
            Ok(encode(&reply))
        }
        "schedule.set_enabled" => {
            let input: SetEnabledParams = params(value)?;
            let reply = jobs
                .set_enabled(SetEnabledRequest {
                    job_id: input.job_id,
                    enabled: input.enabled,
                })
                .await?;
            Ok(encode(&reply))
        }
        "schedule.history" => {
            let input: HistoryParams = params(value)?;
            let reply = jobs
                .history(
                    JobHistoryRequest {
                        job_id: input.job_id,
                        limit: input.limit,
                    },
                    cancelled_on(cancel),
                )
                .await?;
            Ok(encode(&reply))
        }
        "schedule.run_now" => {
            let input: RunNowParams = params(value)?;
            let reply = jobs
                .run_now(JobRequest {
                    job_id: input.job_id,
                })
                .await?;
            Ok(encode(&reply))
        }
        "schedule.subscribe" => {
            let _: SubscribeParams = params(value)?;
            let caller = caller.ok_or_else(|| {
                RpcError::service(
                    "service_unavailable",
                    "schedule.subscribe requires a client connection",
                )
            })?;
            let reply = shared.subscribe(caller, cancel).await?;
            Ok(encode(&reply))
        }
        "schedule.unsubscribe" => {
            let _: UnsubscribeParams = params(value)?;
            let reply = match caller {
                Some(caller) => shared.unsubscribe(&caller),
                None => UnsubscribeReply {
                    unsubscribed: false,
                },
            };
            Ok(encode(&reply))
        }
        _ => Err(RpcError::unknown_method()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LoopListAllParams {
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    live_only: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoopListAllReply {
    loops: Vec<LoopView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscribeParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsubscribeParams {}

#[derive(Serialize)]
struct SubscribeReply {
    seq: u64,
}

#[derive(Serialize)]
struct UnsubscribeReply {
    unsubscribed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveParams {
    job: ManagementPatch,
    #[serde(default)]
    revision: Option<u64>,
}

impl SaveParams {
    fn write_request(self) -> JobWriteRequest {
        let ManagementPatch {
            id,
            enabled,
            name,
            schedule,
            prompt,
            target,
        } = self.job;
        JobWriteRequest {
            caller: None,
            job_id: id,
            revision: self.revision,
            name,
            schedule,
            prompt,
            input_mode: None,
            target,
            enabled,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagementPatch {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    schedule: Option<Schedule>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    target: Option<TargetInput>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TargetInput {
    Session {
        session_id: String,
        #[serde(default)]
        branch_id: Option<String>,
        #[serde(default)]
        input_mode: InputMode,
    },
    Launch {
        cwd: String,
        #[serde(default)]
        agent_id: Option<String>,
        #[serde(default, deserialize_with = "dim_agent_types::optional_non_null")]
        model: Option<ModelId>,
        #[serde(default, deserialize_with = "dim_agent_types::optional_non_null")]
        reasoning_effort: Option<String>,
        #[serde(default)]
        policy: Option<PermissionPreset>,
        #[serde(default = "crate::document::default_max_run_minutes")]
        max_run_minutes: u32,
    },
}

impl TargetInput {
    async fn resolve(self, shared: &Shared) -> Result<Target, SchedulerError> {
        Ok(match self {
            Self::Session {
                session_id,
                branch_id,
                input_mode,
            } => {
                if session_id.is_empty() {
                    return Err(invalid("a session target needs a Session and a branch"));
                }
                Target::Session {
                    branch_id: match branch_id {
                        Some(branch_id) => branch_id,
                        None => shared.default_branch(&session_id).await?,
                    },
                    session_id,
                    input_mode,
                }
            }
            Self::Launch {
                cwd,
                agent_id,
                model,
                reasoning_effort,
                policy,
                max_run_minutes,
            } => Target::Launch {
                cwd,
                agent_id,
                model,
                reasoning_effort,
                policy,
                max_run_minutes,
            },
        })
    }
}

struct JobInput {
    name: String,
    schedule: Schedule,
    prompt: String,
    target: Option<Target>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteParams {
    job_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetEnabledParams {
    job_id: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunNowParams {
    job_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryParams {
    job_id: String,
    #[serde(default)]
    limit: Option<u32>,
}

fn invalid(message: &str) -> SchedulerError {
    SchedulerError::schedule_invalid(message)
}

fn not_found(job_id: &str) -> SchedulerError {
    SchedulerError::schedule_not_found(format!("no job {job_id}"))
}

pub(crate) fn window_after(shared: &Shared, job: &Job, runs: &[Delivery]) -> Timestamp {
    let last = runs
        .iter()
        .filter(|run| run.job_id == job.id)
        .filter_map(|run| canonical_instant(&run.window))
        .max();
    if last.is_none() && matches!(job.schedule, Schedule::At(_)) {
        return Timestamp::MIN;
    }
    last.or_else(|| {
        job.enabled_at
            .as_deref()
            .and_then(canonical_instant)
            .map(|anchor| anchor - SignedDuration::from_millis(1))
    })
    .unwrap_or_else(|| shared.now())
}

async fn list(shared: &Shared, cancel: &CancellationToken) -> Result<JobListReply, SchedulerError> {
    let document = read_document(shared, cancel).await?.document;
    let runs = runs::read(&shared.files, cancel).await?;
    let jobs = document
        .jobs
        .iter()
        .map(|job| {
            let mut own: Vec<&Delivery> = runs.iter().filter(|run| run.job_id == job.id).collect();
            own.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then(b.run_id.cmp(&a.run_id))
            });
            let (next_window, schedule_error) =
                match job.next_window(window_after(shared, job, &runs)) {
                    Ok(next) => (next.map(stamp), None),
                    Err(error) => (None, Some(error)),
                };
            JobListItem {
                job: job.reported(),
                next_window,
                schedule_error,
                last_run: own.first().copied().cloned(),
            }
        })
        .collect();
    Ok(JobListReply {
        jobs,
        launch_model_overrides: true,
    })
}

fn build_job(
    input: JobInput,
    previous: Option<&Job>,
    origin: Origin,
    now: Timestamp,
) -> Result<Job, SchedulerError> {
    let target = input
        .target
        .or_else(|| previous.and_then(|before| before.target.clone()));
    let policy_cap = previous.and_then(|before| before.policy_cap.clone());
    let enabled = input
        .enabled
        .unwrap_or_else(|| previous.is_none_or(|before| before.enabled));
    let enabled_at = match (enabled, previous) {
        (false, _) => None,
        (true, Some(before)) if before.enabled => before.enabled_at.clone(),
        (true, _) => Some(stamp(now)),
    };
    let job = Job {
        id: previous
            .map(|before| before.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        name: input.name,
        schedule: input.schedule,
        prompt: input.prompt,
        target,
        disabled_reason: None,
        enabled,
        enabled_at,
        revision: previous.map_or(1, |before| before.revision + 1),
        created_by: previous
            .map(|before| before.created_by.clone())
            .unwrap_or(origin),
        mode: previous.and_then(|before| before.mode.clone()),
        session_id: previous.and_then(|before| before.session_id.clone()),
        cwd: previous.and_then(|before| before.cwd.clone()),
        model: previous.and_then(|before| before.model.clone()),
        agent_id: previous.and_then(|before| before.agent_id.clone()),
        policy: previous.and_then(|before| before.policy),
        policy_cap,
        max_run_minutes: previous.and_then(|before| before.max_run_minutes),
    };
    job.validate()
        .map_err(|error| SchedulerError::schedule_invalid(error.to_string()))?;
    Ok(job)
}

async fn release_owned_runs(shared: &Shared, job: &Job) -> Result<(), SchedulerError> {
    if job.mode != Some(Mode::Reuse) {
        return Ok(());
    }
    let Some(session_id) = job.session_id.clone() else {
        return Ok(());
    };
    #[cfg(feature = "testing")]
    if shared
        .holds
        .as_ref()
        .is_some_and(|holds| holds.take_release_failure())
    {
        return Err(SchedulerError::io("injected release failure"));
    }
    let job_id = job.id.clone();
    runs::update(&shared.files, &CancellationToken::new(), move |history| {
        let retire: HashSet<String> = history
            .iter()
            .filter(|run| {
                run.job_id == job_id
                    && run.session_origin == Some(SessionOrigin::Launch)
                    && run.session_id.as_deref() == Some(session_id.as_str())
            })
            .map(|run| run.run_id.clone())
            .collect();
        Ok((runs::retire_launch_ownership(history, &retire), ()))
    })
    .await?;
    Ok(())
}

async fn save_job(
    shared: &Shared,
    cancel: &CancellationToken,
    id: Option<&str>,
    expected: Option<u64>,
    origin: Origin,
    admit: impl FnOnce(&[Job]) -> Result<(), SchedulerError>,
    make: impl FnOnce(Option<&Job>) -> Result<JobInput, SchedulerError>,
) -> Result<(Job, Option<Job>), SchedulerError> {
    let snapshot = read_document(shared, cancel).await?;
    let mut document = snapshot.document;
    admit(&document.jobs)?;
    let position = id
        .map(|id| {
            document
                .jobs
                .iter()
                .position(|job| job.id == id)
                .ok_or_else(|| not_found(id))
        })
        .transpose()?;
    if let (Some(index), Some(expected)) = (position, expected)
        && document.jobs[index].revision != expected
    {
        return Err(SchedulerError::schedule_conflict(format!(
            "job revision is {}",
            document.jobs[index].revision
        )));
    }
    let previous = position.map(|index| document.jobs[index].clone());
    let input = make(previous.as_ref())?;
    let job = build_job(input, previous.as_ref(), origin, shared.now())?;
    if let Some(Target::Launch {
        cwd,
        agent_id,
        model,
        reasoning_effort,
        ..
    }) = &job.target
        && (model.is_some() || reasoning_effort.is_some())
    {
        let request = LaunchModelRequest {
            cwd: cwd.clone(),
            agent: agent_id.clone(),
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
        };
        let answer = tokio::select! {
            _ = cancel.cancelled() => return Err(SchedulerError::service_reloading("Launch model validation was interrupted")),
            answer = shared.sessions.validate_launch_model(request) => answer,
        };
        if let Err(error) = answer {
            let kind = error.kind();
            let message = error.to_string();
            return Err(match kind {
                SessionsErrorKind::Rejected | SessionsErrorKind::AgentUnknown => {
                    SchedulerError::schedule_invalid(message)
                }
                kind => sessions_error(kind, message),
            });
        }
    }
    match position {
        Some(index) => document.jobs[index] = job.clone(),
        None => document.jobs.push(job.clone()),
    }
    document.update_version();
    replace_document(shared, &snapshot.revision, document, cancel)
        .await
        .map_err(write_failure)?;
    Ok((job, previous))
}

fn merge(
    previous: Option<&Job>,
    request: JobWriteRequest,
    target: Option<Target>,
    caller: Option<&Caller>,
) -> Result<JobInput, SchedulerError> {
    let JobWriteRequest {
        name,
        schedule,
        prompt,
        input_mode,
        enabled,
        ..
    } = request;
    match (previous, caller) {
        (None, Some(caller)) => {
            let (Some(name), Some(schedule), Some(prompt)) = (name, schedule, prompt) else {
                return Err(invalid("a new job needs a name, a schedule and a prompt"));
            };
            Ok(JobInput {
                name,
                schedule,
                prompt,
                target: Some(Target::Session {
                    session_id: caller.session_id.clone(),
                    branch_id: caller.branch_id.clone(),
                    input_mode: input_mode.unwrap_or_default(),
                }),
                enabled: Some(true),
            })
        }
        (None, None) => {
            let (Some(name), Some(schedule), Some(prompt), Some(target)) =
                (name, schedule, prompt, target)
            else {
                return Err(invalid(
                    "a new job needs a name, a schedule, a prompt and a target",
                ));
            };
            Ok(JobInput {
                name,
                schedule,
                prompt,
                target: Some(target),
                enabled,
            })
        }
        (Some(before), Some(_)) => {
            let target = match (input_mode, before.effective_target()) {
                (
                    Some(input_mode),
                    Some(Target::Session {
                        session_id,
                        branch_id,
                        ..
                    }),
                ) => Some(Target::Session {
                    session_id,
                    branch_id,
                    input_mode,
                }),
                _ => before.target.clone(),
            };
            Ok(JobInput {
                name: name.unwrap_or_else(|| before.name.clone()),
                schedule: schedule.unwrap_or_else(|| before.schedule.clone()),
                prompt: prompt.unwrap_or_else(|| before.prompt.clone()),
                target,
                enabled: Some(before.enabled),
            })
        }
        (Some(before), None) => Ok(JobInput {
            name: name.unwrap_or_else(|| before.name.clone()),
            schedule: schedule.unwrap_or_else(|| before.schedule.clone()),
            prompt: prompt.unwrap_or_else(|| before.prompt.clone()),
            target: target.or_else(|| before.target.clone()),
            enabled,
        }),
    }
}

async fn delete(
    shared: &Arc<Shared>,
    input: DeleteParams,
    cancel: &CancellationToken,
) -> Result<DeleteJobReply, SchedulerError> {
    let snapshot = read_document(shared, cancel).await?;
    let mut document = snapshot.document;
    let index = document
        .jobs
        .iter()
        .position(|job| job.id == input.job_id)
        .ok_or_else(|| not_found(&input.job_id))?;
    let job = document.jobs[index].clone();
    if job.replaced_reuse_binding() {
        release_owned_runs(shared, &job).await?;
    }
    document.jobs.remove(index);
    document.update_version();
    replace_document(shared, &snapshot.revision, document, cancel)
        .await
        .map_err(write_failure)?;
    shared.spawn(crate::engine::prune(shared.clone()));
    Ok(DeleteJobReply {
        job_id: input.job_id,
    })
}

async fn set_enabled(
    shared: &Shared,
    input: SetEnabledParams,
    cancel: &CancellationToken,
) -> Result<Job, SchedulerError> {
    let snapshot = read_document(shared, cancel).await?;
    let mut document = snapshot.document;
    let index = document
        .jobs
        .iter()
        .position(|job| job.id == input.job_id)
        .ok_or_else(|| not_found(&input.job_id))?;
    let now = shared.now();
    let job = &mut document.jobs[index];
    job.enabled_at = match (input.enabled, job.enabled) {
        (false, _) => None,
        (true, true) => job.enabled_at.take(),
        (true, false) => Some(stamp(now)),
    };
    job.enabled = input.enabled;
    if input.enabled {
        job.disabled_reason = None;
    }
    job.revision += 1;
    let job = job.clone();
    replace_document(shared, &snapshot.revision, document, cancel)
        .await
        .map_err(write_failure)?;
    Ok(job)
}

async fn history(
    shared: &Shared,
    input: HistoryParams,
    cancel: &CancellationToken,
) -> Result<JobHistoryReply, SchedulerError> {
    let limit = input.limit.unwrap_or(DEFAULT_HISTORY_LIMIT);
    if !(1..=MAX_HISTORY_LIMIT).contains(&limit) {
        return Err(SchedulerError::schedule_invalid(format!(
            "limit must be between 1 and {MAX_HISTORY_LIMIT}"
        )));
    }
    let mut own: Vec<Delivery> = runs::read(&shared.files, cancel)
        .await?
        .into_iter()
        .filter(|run| run.job_id == input.job_id)
        .collect();
    own.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then(b.run_id.cmp(&a.run_id))
    });
    own.truncate(limit as usize);
    Ok(JobHistoryReply { runs: own })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobListItem {
    #[serde(flatten)]
    pub job: JobView,
    pub next_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_error: Option<String>,
    pub last_run: Option<Delivery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobListReply {
    pub jobs: Vec<JobListItem>,
    pub launch_model_overrides: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobReply {
    pub job: JobView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeleteJobReply {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobHistoryReply {
    pub runs: Vec<Delivery>,
}

pub struct ScheduleJobs {
    shared: Arc<Shared>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Caller {
    pub session_id: String,
    pub branch_id: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobListRequest {}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobRequest {
    pub job_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetEnabledRequest {
    pub job_id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobHistoryRequest {
    pub job_id: String,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobWriteRequest {
    #[serde(default)]
    pub caller: Option<Caller>,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub schedule: Option<Schedule>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub input_mode: Option<InputMode>,
    #[serde(default)]
    pub target: Option<TargetInput>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[rutis::service]
impl ScheduleJobs {
    pub async fn list(
        &self,
        _request: JobListRequest,
        cancelled: CancelledFn,
    ) -> Result<JobListReply, SchedulerError> {
        self.admitted(|| {
            read_until_cancelled(
                cancelled,
                || SchedulerError::cancelled("scheduleJobs.list cancelled"),
                |cancel| async move { list(&self.shared, &cancel).await },
            )
        })
        .await
    }

    pub async fn get(
        &self,
        request: JobRequest,
        cancelled: CancelledFn,
    ) -> Result<JobReply, SchedulerError> {
        self.admitted(|| {
            read_until_cancelled(
                cancelled,
                || SchedulerError::cancelled("scheduleJobs.get cancelled"),
                |cancel| async move {
                    let document = read_document(&self.shared, &cancel).await?.document;
                    let job = document
                        .jobs
                        .iter()
                        .find(|job| job.id == request.job_id)
                        .ok_or_else(|| not_found(&request.job_id))?;
                    Ok(JobReply {
                        job: job.reported(),
                    })
                },
            )
        })
        .await
    }

    pub async fn create(&self, request: JobWriteRequest) -> Result<JobReply, SchedulerError> {
        self.admitted(|| self.save(None, request)).await
    }

    pub async fn update(&self, request: JobWriteRequest) -> Result<JobReply, SchedulerError> {
        self.admitted(|| async move {
            let job_id = request
                .job_id
                .clone()
                .ok_or_else(|| invalid("update needs a jobId"))?;
            self.save(Some(job_id), request).await
        })
        .await
    }

    pub async fn delete(&self, request: JobRequest) -> Result<DeleteJobReply, SchedulerError> {
        self.admitted(|| async move {
            delete(
                &self.shared,
                DeleteParams {
                    job_id: request.job_id,
                },
                &CancellationToken::new(),
            )
            .await
        })
        .await
    }

    pub async fn set_enabled(
        &self,
        request: SetEnabledRequest,
    ) -> Result<JobReply, SchedulerError> {
        self.admitted(|| async move {
            let job = set_enabled(
                &self.shared,
                SetEnabledParams {
                    job_id: request.job_id,
                    enabled: request.enabled,
                },
                &CancellationToken::new(),
            )
            .await?;
            Ok(JobReply {
                job: job.reported(),
            })
        })
        .await
    }

    pub async fn run_now(&self, request: JobRequest) -> Result<Delivery, SchedulerError> {
        self.admitted(|| crate::engine::accept(self.shared.clone(), &request.job_id))
            .await
    }

    pub async fn history(
        &self,
        request: JobHistoryRequest,
        cancelled: CancelledFn,
    ) -> Result<JobHistoryReply, SchedulerError> {
        self.admitted(|| {
            read_until_cancelled(
                cancelled,
                || SchedulerError::cancelled("scheduleJobs.history cancelled"),
                |cancel| async move {
                    history(
                        &self.shared,
                        HistoryParams {
                            job_id: request.job_id,
                            limit: request.limit,
                        },
                        &cancel,
                    )
                    .await
                },
            )
        })
        .await
    }
}

impl ScheduleJobs {
    async fn admitted<T, F>(&self, work: impl FnOnce() -> F) -> Result<T, SchedulerError>
    where
        F: Future<Output = Result<T, SchedulerError>>,
    {
        if self.shared.stop.is_cancelled() {
            return Err(SchedulerError::service_reloading("Scheduler is closing"));
        }
        ProcessActivity::keep_typed(&self.shared.activity, &self.shared.ctx, work)
            .await
            .map_err(admission_error)?
    }

    async fn save(
        &self,
        job_id: Option<String>,
        request: JobWriteRequest,
    ) -> Result<JobReply, SchedulerError> {
        let shared = &*self.shared;
        let cancel = CancellationToken::new();
        let caller = request.caller.clone();
        let origin = match &caller {
            Some(caller) => Origin::Tool {
                session_id: caller.session_id.clone(),
                branch_id: caller.branch_id.clone(),
            },
            None => Origin::User,
        };
        let target = match (&caller, request.target.clone()) {
            (Some(_), Some(TargetInput::Launch { .. })) => {
                return Err(invalid("a Session may not save a launching job"));
            }
            (Some(_), _) => None,
            (None, target) => match target {
                Some(target) => Some(target.resolve(shared).await?),
                None => None,
            },
        };
        let session_id = caller.as_ref().map(|caller| caller.session_id.clone());
        let create = job_id.is_none();
        let patch = request;
        let (job, previous) = save_job(
            shared,
            &cancel,
            job_id.as_deref(),
            patch.revision,
            origin,
            move |jobs| {
                if !create {
                    return Ok(());
                }
                let Some(session_id) = session_id else {
                    return Ok(());
                };
                let own = jobs
                    .iter()
                    .filter(|job| {
                        matches!(
                            &job.created_by,
                            Origin::Tool { session_id: saved, .. } if *saved == session_id
                        )
                    })
                    .count();
                if own >= MAX_TOOL_JOBS_PER_SESSION {
                    return Err(invalid("a Session may save at most 16 jobs"));
                }
                Ok(())
            },
            move |previous| merge(previous, patch, target, caller.as_ref()),
        )
        .await?;
        if job.replaced_reuse_binding()
            && previous
                .as_ref()
                .is_none_or(|before| before.target != job.target)
            && let Err(error) = release_owned_runs(shared, &job).await
        {
            tracing::warn!(%error, "scheduler ownership release failed");
            shared.spawn(crate::engine::prune(self.shared.clone()));
        }
        Ok(JobReply {
            job: job.reported(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_capabilities::methods::{CallSite, CallerConnection, Callers, MethodProvider};
    use std::sync::atomic::{AtomicBool, Ordering};

    type Frames = Vec<(String, Map<String, Value>)>;

    struct TestConnection {
        id: String,
        closed: AtomicBool,
        fail_gone: AtomicBool,
        received: Arc<Mutex<Frames>>,
        notify_closed: CancellationToken,
    }

    impl TestConnection {
        fn new(id: &str) -> Arc<Self> {
            Arc::new(Self {
                id: id.to_owned(),
                closed: AtomicBool::new(false),
                fail_gone: AtomicBool::new(false),
                received: Arc::new(Mutex::new(Vec::new())),
                notify_closed: CancellationToken::new(),
            })
        }
    }

    impl CallerConnection for TestConnection {
        fn id(&self) -> &str {
            &self.id
        }
        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
        fn notify(&self, method: &str, params: Map<String, Value>) -> Result<(), NotifyError> {
            if self.fail_gone.load(Ordering::SeqCst) {
                return Err(NotifyError::Gone);
            }
            self.received
                .lock()
                .unwrap()
                .push((method.to_owned(), params));
            Ok(())
        }
        fn closed(&self) -> BoxFuture<'static, ()> {
            let token = self.notify_closed.clone();
            Box::pin(async move { token.cancelled().await })
        }
    }

    #[tokio::test]
    async fn fan_out_removes_gone_subscriber_without_affecting_healthy_subscribers() {
        let root = Ctx::root().unwrap();
        let captured: Arc<Mutex<Vec<RpcCaller>>> = Arc::new(Mutex::new(Vec::new()));
        let capture = captured.clone();
        let provider = MethodProvider::new(
            &root,
            NAMESPACE,
            vec![MethodDecl {
                name: "schedule.subscribe".into(),
                mutating: false,
                interruption: Interruption::Drain,
                progress: false,
                notifications: vec![CHANGED_NOTIFICATION.into()],
            }],
            Arc::new(move |call, _, _| {
                if let Some(caller) = call.origin.caller {
                    capture.lock().unwrap().push(caller);
                }
                Box::pin(async { Ok(Value::Null) })
            }),
            false,
        )
        .unwrap();

        let callers = Arc::new(Callers::default());
        let slow = TestConnection::new("slow-a");
        let healthy = TestConnection::new("healthy-b");
        for connection in [&slow, &healthy] {
            let site = CallSite {
                connection: connection.clone(),
                direct: connection.clone(),
                callers: callers.clone(),
                closed: CancellationToken::new(),
            };
            let accepted = provider
                .accept(
                    "schedule.subscribe".into(),
                    serde_json::json!({}),
                    Some(site),
                    CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            accepted.reply.await.unwrap().unwrap();
        }
        let taken: Vec<RpcCaller> = captured.lock().unwrap().drain(..).collect();
        let mut entries = HashMap::new();
        let slow_replaced = CancellationToken::new();
        let healthy_replaced = CancellationToken::new();
        entries.insert(
            "slow-a".into(),
            SubscriberEntry {
                entry_id: 1,
                caller: taken[0].clone(),
                replaced: slow_replaced.clone(),
            },
        );
        entries.insert(
            "healthy-b".into(),
            SubscriberEntry {
                entry_id: 2,
                caller: taken[1].clone(),
                replaced: healthy_replaced.clone(),
            },
        );

        slow.fail_gone.store(true, Ordering::SeqCst);
        fan_out(
            &mut entries,
            encode_notification(ScheduleChanged::Jobs { seq: 1 }),
        );
        assert!(
            !entries.contains_key("slow-a"),
            "Gone subscriber is pruned immediately"
        );
        assert!(slow_replaced.is_cancelled());
        assert!(entries.contains_key("healthy-b"));
        assert!(!healthy_replaced.is_cancelled());

        fan_out(
            &mut entries,
            encode_notification(ScheduleChanged::Jobs { seq: 2 }),
        );
        {
            let healthy_frames = healthy.received.lock().unwrap();
            assert_eq!(healthy_frames.len(), 2);
            assert_eq!(healthy_frames[0].0, CHANGED_NOTIFICATION);
            assert_eq!(healthy_frames[0].1["seq"], serde_json::json!(1));
            assert_eq!(healthy_frames[1].1["seq"], serde_json::json!(2));
            assert!(slow.received.lock().unwrap().is_empty());
        }

        root.shutdown().await.unwrap();
    }
}
