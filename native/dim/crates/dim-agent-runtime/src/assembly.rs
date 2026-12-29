use crate::*;
use futures_util::FutureExt;
use rutis::host::{
    BoxFuture as RutisFuture, CtxHost, DynPlugin, Effect, ErrorKind, FiberState,
    FiberStatusChanged, FiberView, Key, PluginFactory, PluginId, TypeKey,
};
use rutis::{Ctx, Error};
use rutis_loader::edit::{CreateInstance, InstanceResult};
use rutis_loader::report::EntryInfo;
use rutis_loader::resolve::Build;
use rutis_loader::resolve::{Resolved, ScopedFactory};
use rutis_loader::{Builtins, Loader, LoaderError, Resolver};
use serde_json::{Value, json};
use std::time::Duration;
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, Weak},
};
use tokio_util::sync::CancellationToken;

pub const AGENT_GROUP: &str = "agent";
pub const SESSION_GROUP: &str = "session";
pub const BRANCH_GROUP: &str = "branch";

#[derive(Clone, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub(crate) enum OpeningAdvanced {
    Plugin(PluginId),
    Instance(String),
}
impl rutis::Event for OpeningAdvanced {
    const NAME: &'static str = "dim/opening-advanced";
    type Value = ();
}

pub fn opening_advanced(ctx: &Ctx) {
    if !ctx.cancellation_token().is_cancelled() {
        let _ = ctx.emit(OpeningAdvanced::Instance(ctx.instance().to_string()));
    }
}

pub struct OpeningReporter {
    ctx: Ctx,
    id: PluginId,
}

impl OpeningReporter {
    pub fn new(ctx: &Ctx) -> Option<Self> {
        let instance = ctx.instance();
        let id = ctx
            .diagnostics()
            .plugins
            .into_iter()
            .find(|plugin| plugin.instance == instance)
            .map(|plugin| plugin.id)?;
        Some(Self {
            ctx: ctx.clone(),
            id,
        })
    }

    pub fn report(&self) {
        let _ = self.ctx.emit(OpeningAdvanced::Plugin(self.id));
    }

    #[cfg(feature = "testing")]
    pub fn id(&self) -> PluginId {
        self.id
    }
}

type ProgressReport = Arc<dyn Fn() + Send + Sync>;

fn notify_progress(report: &Mutex<Option<ProgressReport>>) {
    let report = report.lock().unwrap().clone();
    if let Some(report) = report {
        report();
    }
}

#[derive(Clone, Default)]
struct StartupClockSlot {
    #[cfg(feature = "testing")]
    clock: Option<TestStartupClock>,
}

impl StartupClockSlot {
    #[cfg(feature = "testing")]
    fn testing(clock: &TestStartupClock) -> Self {
        Self {
            clock: Some(clock.clone()),
        }
    }

    #[cfg(feature = "testing")]
    fn test_clock(&self) -> Option<&TestStartupClock> {
        self.clock.as_ref()
    }
}

fn slot_now(slot: &StartupClockSlot) -> tokio::time::Instant {
    #[cfg(feature = "testing")]
    if let Some(clock) = slot.test_clock() {
        return clock.now_instant();
    }
    #[cfg(not(feature = "testing"))]
    let _ = slot;
    tokio::time::Instant::now()
}

fn slot_finish_judgment(slot: &StartupClockSlot) {
    #[cfg(feature = "testing")]
    if let Some(clock) = slot.test_clock() {
        clock.finish_judgment();
    }
    #[cfg(not(feature = "testing"))]
    let _ = slot;
}

fn slot_waiter_done(slot: &StartupClockSlot) {
    #[cfg(feature = "testing")]
    if let Some(clock) = slot.test_clock() {
        clock.waiter_done();
    }
    #[cfg(not(feature = "testing"))]
    let _ = slot;
}

async fn slot_sleep_until(slot: &StartupClockSlot, wake: tokio::time::Instant) {
    #[cfg(feature = "testing")]
    if let Some(clock) = slot.test_clock() {
        return clock.sleep_until(wake).await;
    }
    #[cfg(not(feature = "testing"))]
    let _ = slot;
    tokio::time::sleep_until(wake).await;
}

#[cfg(feature = "testing")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupTraceEvent {
    Report { at: Duration },
    CopyProgress { at: Duration },
    Lease { at: Duration, until: Duration },
    Release { at: Duration },
}

#[cfg(feature = "testing")]
#[derive(Debug, Default)]
struct TestClockState {
    elapsed: Duration,
    ticks: u64,
    judged: u64,
    subscribed: u64,
    waiter_done: bool,
    waiting_elapsed: Option<Duration>,
    copy_progress: u64,
    copy_blocking_armed: bool,
    leased: bool,
    trace: Vec<StartupTraceEvent>,
}

#[cfg(feature = "testing")]
struct TestClockInner {
    epoch: tokio::time::Instant,
    state: Mutex<TestClockState>,
    sync: std::sync::Condvar,
    wake: tokio::sync::watch::Sender<u64>,
}

#[cfg(feature = "testing")]
#[derive(Clone)]
pub struct TestStartupClock {
    inner: Arc<TestClockInner>,
}

#[cfg(feature = "testing")]
impl TestStartupClock {
    pub fn new() -> Self {
        let (wake, _) = tokio::sync::watch::channel(0u64);
        Self {
            inner: Arc::new(TestClockInner {
                epoch: tokio::time::Instant::now(),
                state: Mutex::new(TestClockState::default()),
                sync: std::sync::Condvar::new(),
                wake,
            }),
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.inner.state.lock().unwrap().elapsed
    }

    pub fn advance(&self, step: Duration) {
        const SYNC_BOUND: Duration = Duration::from_secs(10);
        let tick = {
            let mut state = self.inner.state.lock().unwrap();
            let mut remaining = SYNC_BOUND;
            let started = std::time::Instant::now();
            while !state.waiter_done && state.subscribed == 0 && !remaining.is_zero() {
                let (next, _) = self.inner.sync.wait_timeout(state, remaining).unwrap();
                state = next;
                remaining = SYNC_BOUND.saturating_sub(started.elapsed());
            }
            if state.waiter_done {
                return;
            }
            state.elapsed += step;
            state.ticks += 1;
            let tick = state.ticks;
            let _ = self.inner.wake.send(tick);
            tick
        };
        let mut state = self.inner.state.lock().unwrap();
        let started = std::time::Instant::now();
        loop {
            if state.waiter_done || (state.judged >= tick && state.subscribed > 0) {
                return;
            }
            let remaining = SYNC_BOUND.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return;
            }
            let (next, _) = self.inner.sync.wait_timeout(state, remaining).unwrap();
            state = next;
        }
    }

    fn waiter_done(&self) {
        let mut state = self.inner.state.lock().unwrap();
        if state.waiting_elapsed.is_none() {
            state.waiting_elapsed = Some(state.elapsed);
        }
        state.waiter_done = true;
        self.inner.sync.notify_all();
    }

    pub fn waiting_elapsed(&self) -> Option<Duration> {
        self.inner.state.lock().unwrap().waiting_elapsed
    }

    fn finish_judgment(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.judged += 1;
        self.inner.sync.notify_all();
    }

    pub fn trace(&self) -> Vec<StartupTraceEvent> {
        self.inner.state.lock().unwrap().trace.clone()
    }

    pub fn trace_len(&self) -> usize {
        self.inner.state.lock().unwrap().trace.len()
    }

    pub fn wait_for_trace_events(&self, len: usize, bound: Duration) -> bool {
        let deadline = std::time::Instant::now() + bound;
        let mut state = self.inner.state.lock().unwrap();
        while state.trace.len() <= len {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.inner.sync.wait_timeout(state, remaining).unwrap();
            state = next;
        }
        true
    }

    pub fn count_copy_progress(&self) -> usize {
        self.inner.state.lock().unwrap().copy_progress as usize
    }

    pub fn wait_for_copy_progress(&self, count: u64, bound: Duration) -> bool {
        let deadline = std::time::Instant::now() + bound;
        let mut state = self.inner.state.lock().unwrap();
        state.copy_blocking_armed = true;
        while state.copy_progress < count && !state.waiter_done {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.inner.sync.wait_timeout(state, remaining).unwrap();
            state = next;
        }
        state.copy_progress >= count
    }

    pub fn record_report(&self) {
        self.record(StartupTraceEvent::Report { at: self.elapsed() });
    }

    pub fn record_copy_progress(&self) {
        let mut state = self.inner.state.lock().unwrap();
        let at = state.elapsed;
        state.copy_progress += 1;
        state.trace.push(StartupTraceEvent::CopyProgress { at });
        self.inner.sync.notify_all();
        while state.copy_blocking_armed
            && !state.leased
            && !state.waiter_done
            && state.judged < state.copy_progress
        {
            let next = self.inner.sync.wait(state).unwrap();
            state = next;
        }
    }

    pub fn is_leased(&self) -> bool {
        self.inner.state.lock().unwrap().leased
    }

    pub fn record_lease(&self, budget: Duration) {
        let at = self.elapsed();
        self.record(StartupTraceEvent::Lease {
            at,
            until: at + budget,
        });
    }

    pub fn record_release(&self) {
        self.record(StartupTraceEvent::Release { at: self.elapsed() });
    }

    fn record(&self, event: StartupTraceEvent) {
        let mut state = self.inner.state.lock().unwrap();
        match event {
            StartupTraceEvent::CopyProgress { .. } => state.copy_progress += 1,
            StartupTraceEvent::Lease { .. } => state.leased = true,
            StartupTraceEvent::Release { .. } => state.leased = false,
            StartupTraceEvent::Report { .. } => {}
        }
        state.trace.push(event);
        self.inner.sync.notify_all();
    }

    fn now_instant(&self) -> tokio::time::Instant {
        self.inner.epoch + self.elapsed()
    }

    async fn sleep_until(&self, deadline: tokio::time::Instant) {
        struct Disarm<'a> {
            clock: &'a TestStartupClock,
        }
        impl Drop for Disarm<'_> {
            fn drop(&mut self) {
                let mut state = self.clock.inner.state.lock().unwrap();
                state.subscribed = state.subscribed.saturating_sub(1);
                self.clock.inner.sync.notify_all();
            }
        }
        let mut rx = {
            let mut state = self.inner.state.lock().unwrap();
            let rx = self.inner.wake.subscribe();
            state.subscribed += 1;
            rx
        };
        self.inner.sync.notify_all();
        let _disarm = Disarm { clock: self };
        if self.now_instant() >= deadline {
            return;
        }
        let _ = rx.changed().await;
    }
}

#[cfg(feature = "testing")]
impl Default for TestStartupClock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "testing")]
impl std::fmt::Debug for TestStartupClock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TestStartupClock")
            .field("elapsed", &self.elapsed())
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct ExternalState {
    reported: Option<tokio::time::Instant>,
    lease_deadline: Option<tokio::time::Instant>,
    clock: StartupClockSlot,
    #[cfg(feature = "testing")]
    reports: Vec<tokio::time::Instant>,
}

#[derive(Clone)]
pub struct ExternalProgress(Arc<Mutex<ExternalState>>);

impl ExternalProgress {
    pub fn report(&self) {
        let mut state = self.0.lock().unwrap();
        let now = slot_now(&state.clock);
        state.reported = Some(now);
        #[cfg(feature = "testing")]
        state.reports.push(now);
    }

    pub fn lease(&self, budget: Duration) {
        let mut state = self.0.lock().unwrap();
        let now = slot_now(&state.clock);
        state.lease_deadline = Some(now + budget);
    }

    pub fn release(&self) {
        let mut state = self.0.lock().unwrap();
        let now = slot_now(&state.clock);
        state.lease_deadline = None;
        state.reported = Some(now);
        #[cfg(feature = "testing")]
        state.reports.push(now);
    }

    #[cfg(feature = "testing")]
    pub fn testing() -> Self {
        Self(Arc::new(Mutex::new(ExternalState::default())))
    }

    #[cfg(feature = "testing")]
    pub fn testing_with_clock(clock: &TestStartupClock) -> Self {
        Self(Arc::new(Mutex::new(ExternalState {
            clock: StartupClockSlot::testing(clock),
            ..Default::default()
        })))
    }

    #[cfg(feature = "testing")]
    pub fn testing_clock(&self) -> Option<TestStartupClock> {
        self.0.lock().unwrap().clock.test_clock().cloned()
    }

    #[cfg(feature = "testing")]
    pub fn last(&self) -> Option<tokio::time::Instant> {
        self.0.lock().unwrap().reported
    }

    #[cfg(feature = "testing")]
    pub fn reports(&self) -> Vec<tokio::time::Instant> {
        self.0.lock().unwrap().reports.clone()
    }
}

pub struct StartupProgress {
    ctx: Ctx,
    timeout: Duration,
    active: Arc<Mutex<HashMap<OpeningAdvanced, tokio::time::Instant>>>,
    report: Arc<Mutex<Option<ProgressReport>>>,
    external: Arc<Mutex<ExternalState>>,
    clock: StartupClockSlot,
    listeners: Vec<rutis::Disposer>,
}

impl StartupProgress {
    pub fn new(ctx: &Ctx, timeout: Duration) -> Result<Self> {
        Self::assemble(ctx, timeout, StartupClockSlot::default())
    }

    #[cfg(feature = "testing")]
    pub fn with_testing_clock(
        ctx: &Ctx,
        timeout: Duration,
        clock: &TestStartupClock,
    ) -> Result<Self> {
        Self::assemble(ctx, timeout, StartupClockSlot::testing(clock))
    }

    fn assemble(ctx: &Ctx, timeout: Duration, clock: StartupClockSlot) -> Result<Self> {
        let active = Arc::new(Mutex::new(HashMap::new()));
        let changes = active.clone();
        let report = Arc::new(Mutex::new(None));
        let reports = report.clone();
        let listener_clock = clock.clone();
        let listener = ctx.on_sync::<FiberStatusChanged>(move |event, _| {
            if event.to == FiberState::Active {
                let inserted = {
                    let mut changes = changes.lock().unwrap();
                    match changes.entry(OpeningAdvanced::Plugin(event.plugin_id)) {
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(slot_now(&listener_clock));
                            true
                        }
                        std::collections::hash_map::Entry::Occupied(_) => false,
                    }
                };
                if inserted {
                    #[cfg(feature = "testing")]
                    if let Some(clock) = listener_clock.test_clock() {
                        clock.record_report();
                    }
                    notify_progress(&reports);
                }
            }
            Ok(None)
        })?;
        let mut progress = Self {
            ctx: ctx.clone(),
            timeout,
            active,
            report,
            external: Arc::new(Mutex::new(ExternalState {
                clock: clock.clone(),
                ..Default::default()
            })),
            clock,
            listeners: vec![listener],
        };
        let changes = progress.active.clone();
        let reports = progress.report.clone();
        let event_clock = progress.clock.clone();
        progress
            .listeners
            .push(ctx.on_sync::<OpeningAdvanced>(move |event, _| {
                changes
                    .lock()
                    .unwrap()
                    .insert((*event).clone(), slot_now(&event_clock));
                #[cfg(feature = "testing")]
                if let Some(clock) = event_clock.test_clock() {
                    clock.record_report();
                }
                notify_progress(&reports);
                Ok(None)
            })?);
        Ok(progress)
    }

    pub fn on_progress(&mut self, report: impl Fn() + Send + Sync + 'static) {
        *self.report.lock().unwrap() = Some(Arc::new(report));
    }

    pub fn external(&self) -> ExternalProgress {
        ExternalProgress(self.external.clone())
    }

    pub async fn wait<F: std::future::Future>(
        &mut self,
        future: F,
        roots: impl Fn() -> Vec<PluginId>,
    ) -> Option<F::Output> {
        struct SignalDone(StartupClockSlot);
        impl Drop for SignalDone {
            fn drop(&mut self) {
                slot_waiter_done(&self.0);
            }
        }
        tokio::pin!(future);
        let _signal_done = SignalDone(self.clock.clone());
        let started = slot_now(&self.clock);
        let mut deadline = started + self.timeout;
        loop {
            let wake = deadline.min(slot_now(&self.clock) + self.timeout);
            tokio::select! {
                biased;
                result = &mut future => {
                    return Some(result);
                }
                _ = slot_sleep_until(&self.clock, wake) => {
                }
            }
            let snapshot = self.ctx.diagnostics();
            let members: HashSet<_> = roots()
                .into_iter()
                .flat_map(|id| subtree(&snapshot, id))
                .collect();
            let now = slot_now(&self.clock);
            let last = {
                let active = self.active.lock().unwrap();
                let by_plugin = members
                    .iter()
                    .filter_map(|&id| active.get(&OpeningAdvanced::Plugin(id)));
                let by_instance = snapshot
                    .plugins
                    .iter()
                    .filter(|plugin| members.contains(&plugin.id))
                    .filter_map(|plugin| {
                        active.get(&OpeningAdvanced::Instance(plugin.instance.to_string()))
                    });
                by_plugin
                    .chain(by_instance)
                    .copied()
                    .max()
                    .unwrap_or(started)
            };
            let external = self.external.lock().unwrap();
            deadline = last + self.timeout;
            if let Some(reported) = external.reported {
                deadline = deadline.max(reported + self.timeout);
            }
            if let Some(lease_deadline) = external.lease_deadline {
                deadline = deadline.max(lease_deadline);
            }
            drop(external);
            slot_finish_judgment(&self.clock);
            if deadline <= now {
                return None;
            }
        }
    }
}

impl Drop for StartupProgress {
    fn drop(&mut self) {
        let listeners = std::mem::take(&mut self.listeners);
        if !listeners.is_empty() {
            let sink = self.ctx.error_sink();
            self.ctx.handle().spawn(async move {
                for listener in listeners {
                    if let Err(error) = listener.dispose().await {
                        sink(error);
                    }
                }
            });
        }
    }
}

type PartResult = rutis::Result<Box<dyn DynPlugin>>;
type PartMake =
    Arc<dyn Fn(&Names<'_>) -> std::result::Result<Box<dyn DynPlugin>, Error> + Send + Sync>;
type ExtensionMake = Arc<
    dyn Fn(&Build, &Arc<rutis_loader::ServiceCatalog>) -> std::result::Result<ExtensionPart, Error>
        + Send
        + Sync,
>;
type ExtensionPart = Box<dyn Fn() -> std::result::Result<Box<dyn DynPlugin>, Error> + Send + Sync>;
type Provide = Arc<dyn Fn(&Ctx, &SessionScopeId) -> std::result::Result<(), Error> + Send + Sync>;
#[derive(Clone)]
struct ProcessValue {
    name: String,
    bind: BindValue,
}
type BindValue = Arc<dyn Fn(&Names<'_>) -> std::result::Result<ProvideValue, Error> + Send + Sync>;
type ProvideValue = Box<dyn Fn(&Ctx) -> std::result::Result<(), Error> + Send + Sync>;
const PROCESS_VALUES: &str = "ProcessValues";
#[derive(Default)]
struct RequiredRows {
    session: Arc<[String]>,
    branch: Arc<[String]>,
}
#[derive(Clone)]
pub(crate) struct Assembly {
    pub config: AgentConfig,
    pub startup_timeout: Duration,
    pub store: Arc<TimelineStoreBinding>,
    pub ephemeral_store: Option<Arc<MemoryTimelineStore>>,
    pub abandoned: tokio_util::task::TaskTracker,
    values: Vec<Provide>,
    value_names: Vec<(String, bool)>,
    process_values: Vec<ProcessValue>,
    plugins: Vec<PartMake>,
    features: std::collections::HashMap<String, usize>,
    optional_plugins: HashSet<usize>,
    pub parts: Arc<crate::parts::PartRegistry>,
    required_parts: Arc<HashSet<String>>,
    excluded_parts: Arc<HashSet<String>>,
    required_rows: Arc<Mutex<RequiredRows>>,
    extensions: Vec<(String, Vec<(String, ExtensionMake)>)>,
    pub catalog: Arc<rutis_loader::ServiceCatalog>,
    pub faces: Arc<Faces>,
}
pub const FACE_REASONS: [&str; 8] = [
    "object",
    "hot-path",
    "lock-callback",
    "secret",
    "owner-api",
    "control",
    "host-resource",
    "legacy-no-consumer",
];

#[derive(Clone, Debug, Default)]
pub struct Faces {
    reasons: HashMap<String, &'static str>,
}

impl Faces {
    pub fn reason(&self, name: &str) -> Option<&'static str> {
        self.reasons.get(name).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &'static str)> {
        self.reasons
            .iter()
            .map(|(name, reason)| (name.as_str(), *reason))
    }
}

#[derive(Clone)]
pub struct AgentBuilder {
    assembly: Assembly,
    custom_store: bool,
    catalog: rutis_loader::ServiceCatalog,
    faces: Faces,
}
impl AgentBuilder {
    pub fn new(config: AgentConfig) -> Self {
        Self {
            custom_store: false,
            catalog: crate::names::catalog(),
            faces: Faces::default(),
            assembly: Assembly {
                config,
                startup_timeout: Duration::from_secs(10),
                store: TimelineStoreBinding::new(Arc::new(MemoryTimelineStore::default())),
                ephemeral_store: None,
                abandoned: tokio_util::task::TaskTracker::new(),
                values: vec![],
                value_names: vec![],
                process_values: vec![],
                plugins: vec![],
                features: Default::default(),
                optional_plugins: Default::default(),
                parts: Arc::default(),
                required_parts: Arc::default(),
                excluded_parts: Arc::default(),
                required_rows: Arc::default(),
                extensions: vec![],
                catalog: Arc::default(),
                faces: Arc::default(),
            },
        }
    }
    pub fn timeline_store(&mut self, store: Arc<TimelineStoreBinding>) -> &mut Self {
        self.assembly.store = store;
        self.custom_store = true;
        self
    }
    pub fn startup_timeout(&mut self, timeout: Duration) -> &mut Self {
        self.assembly.startup_timeout = timeout;
        self
    }
    pub fn catalog(&self) -> &rutis_loader::ServiceCatalog {
        &self.catalog
    }
    pub fn catalog_mut(&mut self) -> &mut rutis_loader::ServiceCatalog {
        &mut self.catalog
    }
    pub fn internal<T: ?Sized + 'static>(&mut self, reason: &'static str) {
        assert!(
            FACE_REASONS.contains(&reason),
            "unknown internal reason {reason}"
        );
        self.faces
            .reasons
            .insert(crate::names::name_of::<T>(), reason);
    }
    pub fn internal_name(&mut self, name: &str, reason: &'static str) {
        assert!(
            FACE_REASONS.contains(&reason),
            "unknown internal reason {reason}"
        );
        self.faces.reasons.insert(name.to_owned(), reason);
    }
    pub fn faces(&self) -> &Faces {
        &self.faces
    }
    pub fn parts(&self) -> Arc<crate::PartRegistry> {
        self.assembly.parts.clone()
    }
    pub fn plugin(
        &mut self,
        make: impl Fn(&Names<'_>) -> std::result::Result<Box<dyn DynPlugin>, Error>
        + Send
        + Sync
        + 'static,
    ) -> &mut Self {
        self.assembly.plugins.push(Arc::new(make));
        self
    }
    pub fn optional_plugin(
        &mut self,
        make: impl Fn(&Names<'_>) -> std::result::Result<Box<dyn DynPlugin>, Error>
        + Send
        + Sync
        + 'static,
    ) -> &mut Self {
        self.assembly
            .optional_plugins
            .insert(self.assembly.plugins.len());
        self.plugin(make)
    }
    pub fn feature(&mut self, feature: crate::Feature) -> &mut Self {
        let name = feature.name().to_owned();
        let make: PartMake = Arc::new(move |names| feature.plugin(names));
        match self.assembly.features.get(&name) {
            Some(&index) => self.assembly.plugins[index] = make,
            None => {
                self.assembly
                    .features
                    .insert(name, self.assembly.plugins.len());
                self.assembly.plugins.push(make);
            }
        }
        self
    }
    pub fn require_feature(&mut self, feature: crate::Feature) -> &mut Self {
        for name in feature.part_names() {
            Arc::make_mut(&mut self.assembly.required_parts).insert(name.to_owned());
        }
        self.feature(feature)
    }
    pub async fn plugin_rows(&self, builtins: &mut Modules) -> Result<PluginRows> {
        let registry = self.assembly.parts.clone();
        let registry: PartMake = Arc::new(move |names| {
            Ok(Box::new(crate::parts::PartRegistryPlugin {
                registry: registry.clone(),
                key: names.key()?,
            }))
        });
        let mut rows = vec![];
        let mut optional_rows = vec![];
        let optional = std::iter::once(false).chain(
            (0..self.assembly.plugins.len())
                .map(|index| self.assembly.optional_plugins.contains(&index)),
        );
        for (make, optional) in std::iter::once(&registry)
            .chain(&self.assembly.plugins)
            .zip(optional)
        {
            let name = make(&Names::check(&self.catalog, &[], None))
                .map_err(|error| AgentError::Build(format!("a process plugin: {error}")))?
                .name()
                .to_owned();
            if builtins.contains(&name).await {
                return Err(AgentError::Build(format!(
                    "module {name} is registered already"
                )));
            }
            let make = make.clone();
            register_part(builtins, &self.catalog, move |names| make(names))?;
            if optional {
                optional_rows.push(name.clone());
            }
            rows.push(row(&name));
        }
        Ok(PluginRows {
            rows,
            optional: optional_rows,
        })
    }
    pub fn require_part(&mut self, name: impl Into<String>) -> &mut Self {
        let name = name.into();
        Arc::make_mut(&mut self.assembly.excluded_parts).remove(&name);
        Arc::make_mut(&mut self.assembly.required_parts).insert(name);
        self
    }
    pub fn exclude_part(&mut self, name: impl Into<String>) -> &mut Self {
        let name = name.into();
        Arc::make_mut(&mut self.assembly.required_parts).remove(&name);
        Arc::make_mut(&mut self.assembly.excluded_parts).insert(name);
        self
    }
    pub fn requires_part(&self, name: &str) -> bool {
        self.assembly.required_parts.contains(name)
    }
    pub fn session_extension_part<V: Send + Sync + 'static>(
        &mut self,
        group: impl Into<String>,
        name: impl Into<String>,
        make: impl Fn(&Names<'_>, &V) -> std::result::Result<Box<dyn DynPlugin>, Error>
        + Send
        + Sync
        + 'static,
    ) -> &mut Self {
        let make = Arc::new(make);
        let make: ExtensionMake = Arc::new(move |build, catalog| {
            let value = extension_value::<V>(build)?;
            let (make, catalog, build) = (make.clone(), catalog.clone(), build.clone());
            Ok(Box::new(move || {
                make(&Names::copy(&catalog, &build), &value)
            }))
        });
        self.extension(group.into(), name.into(), make)
    }
    fn extension(&mut self, group: String, name: String, make: ExtensionMake) -> &mut Self {
        match self
            .assembly
            .extensions
            .iter_mut()
            .find(|(g, _)| *g == group)
        {
            Some((_, makes)) => makes.push((name, make)),
            None => self.assembly.extensions.push((group, vec![(name, make)])),
        }
        self
    }
    pub fn session_value<T: ?Sized + Send + Sync + 'static>(&mut self, value: Arc<T>) -> &mut Self {
        self.assembly
            .value_names
            .push((crate::names::name_of::<T>(), false));
        self.assembly.values.push(Arc::new(move |ctx, scope| {
            ctx.provide_at::<T>(scope.key::<T>(), value.clone())?;
            Ok(())
        }));
        self
    }
    pub fn session_private_value<T: ?Sized + Send + Sync + 'static>(
        &mut self,
        name: &'static str,
        value: Arc<T>,
    ) -> &mut Self {
        self.assembly.values.push(Arc::new(move |ctx, scope| {
            ctx.provide_at::<T>(
                rutis::host::Key::named(name).instance(scope.instance),
                value.clone(),
            )?;
            Ok(())
        }));
        self
    }
    pub fn session_data_value<T>(&mut self, value: Arc<T>) -> &mut Self
    where
        T: rutis_bridge::session::HostDispatch + 'static,
    {
        let name = crate::names::name_of::<T>();
        self.assembly.value_names.push((name.clone(), true));
        self.assembly.values.push(Arc::new(move |ctx, scope| {
            ctx.provide_at::<T>(scope.key::<T>(), value.clone())?;
            ctx.provide_at(
                rutis_bridge::session::host_key_in(&name, scope.instance),
                value.clone() as Arc<dyn rutis_bridge::session::HostDispatch>,
            )?;
            Ok(())
        }));
        self
    }
    pub fn process_value<T: ?Sized + Send + Sync + 'static>(&mut self, value: Arc<T>) -> &mut Self {
        self.assembly.process_values.push(ProcessValue {
            name: crate::names::name_of::<T>(),
            bind: Arc::new(move |names| {
                let (key, value) = (names.key::<T>()?, value.clone());
                Ok(Box::new(move |ctx: &Ctx| {
                    ctx.provide_at(key.clone(), value.clone())?;
                    Ok(())
                }))
            }),
        });
        self
    }
    pub fn agent_row(&self, rows: impl IntoIterator<Item = Value>) -> Value {
        let values = &self.assembly.process_values;
        let provider = (!values.is_empty()).then(|| row(PROCESS_VALUES));
        let mut agent = group(AGENT_GROUP, provider.into_iter().chain(rows).collect());
        if !values.is_empty() {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let label = Value::String(format!("dim-agent-values/{number}"));
            agent["isolate"] = values
                .iter()
                .map(|value| (value.name.clone(), label.clone()))
                .collect::<serde_json::Map<_, _>>()
                .into();
        }
        agent
    }
    pub async fn install<'a>(
        &self,
        builtins: &mut Modules,
        reserved_names: impl IntoIterator<Item = &'a str>,
    ) -> Result<Value> {
        AssertUnwindSafe(async {
            let assembly = &self.assembly;
            let mut modules = ModuleNames(HashSet::from_iter(
                [
                    AGENT_GROUP,
                    SESSION_GROUP,
                    BRANCH_GROUP,
                    "AgentAnchor",
                    "AgentScope",
                    PROCESS_VALUES,
                ]
                .map(str::to_owned),
            ));
            modules
                .0
                .extend(reserved_names.into_iter().map(str::to_owned));
            for (name, _) in &assembly.extensions {
                if !modules.0.insert(name.clone()) || builtins.contains(name).await {
                    return Err(AgentError::Build(format!(
                        "reserved extension group: {name}"
                    )));
                }
            }
            let session_scope_module = modules.name("SessionScope", builtins).await;
            let branch_scope_module = modules.name("BranchScope", builtins).await;
            let mut session = vec![row(&session_scope_module)];
            let catalog = Arc::new(self.catalog.clone());
            for (name, requires_shared) in &assembly.value_names {
                crate::names::named_in_group(&catalog, name, SESSION_GROUP)
                    .map_err(|error| AgentError::Build(format!("a Session value: {error}")))?;
                if *requires_shared && !catalog.is_shared(name) {
                    return Err(AgentError::Build(format!(
                        "a Session data value: {name} is not a shared Session service"
                    )));
                }
            }
            if !assembly.process_values.is_empty() {
                register_process_values(&assembly.process_values, &catalog, builtins).await?;
            }
            let required_session: Arc<[String]> = [session_scope_module.clone()].into();
            let required_branch: Arc<[String]> = [branch_scope_module.clone()].into();
            let branch = vec![row(&branch_scope_module)];
            session.push(group(BRANCH_GROUP, branch));
            for (name, makes) in &assembly.extensions {
                let mut rows = vec![];
                for (plugin, make) in makes {
                    let module = modules.name(plugin, builtins).await;
                    rows.push(row(&module));
                    let (make, plugin, catalog) = (make.clone(), plugin.clone(), catalog.clone());
                    builtins.register(module, move |build| {
                        let make = make(build, &catalog)?;
                        let factory = Factory::try_new(make)?;
                        if factory.name != plugin {
                            return Err(rutis::Error::from(ErrorKind::PluginFailed(
                                format!("extension plugin {} registered as {plugin}", factory.name)
                                    .into(),
                            )));
                        }
                        Ok(factory)
                    });
                }
                session.push(group(name, rows));
            }
            *assembly.required_rows.lock().unwrap() = RequiredRows {
                session: required_session.clone(),
                branch: required_branch.clone(),
            };
            let extension_groups: Arc<[String]> = assembly
                .extensions
                .iter()
                .map(|(group, _)| group.clone())
                .collect();
            builtins.register(session_scope_module, move |build| {
                let owner = build.value::<Arc<SessionAssembly>>().ok_or_else(|| {
                    rutis::Error::from(ErrorKind::PluginFailed(
                        "Session created without its assembly".into(),
                    ))
                })?;
                let scope = session_scope(build)?;
                *owner.instance.lock().unwrap() = Some(scope.instance);
                let required = required_session.clone();
                let extension_groups = extension_groups.clone();
                let build = build.clone();
                Factory::new(move || {
                    Box::new(SessionScopePlugin {
                        owner: (*owner).clone(),
                        scope,
                        build: build.clone(),
                        extension_groups: extension_groups.clone(),
                        required: required.clone(),
                    }) as Box<dyn DynPlugin>
                })
            });
            builtins.register(branch_scope_module, move |build| {
                let owner = build.value::<Arc<BranchAssembly>>().ok_or_else(|| {
                    rutis::Error::from(ErrorKind::PluginFailed(
                        "branch created without its assembly".into(),
                    ))
                })?;
                let scope = branch_scope(build)?;
                *owner.instance.lock().unwrap() = Some(scope.instance);
                let required = required_branch.clone();
                let build = build.clone();
                Factory::new(move || {
                    Box::new(BranchScopePlugin {
                        owner: (*owner).clone(),
                        scope,
                        build: build.clone(),
                        required: required.clone(),
                    }) as Box<dyn DynPlugin>
                })
            });
            Ok(group(SESSION_GROUP, session))
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(AgentError::Build("plugin registration panicked".into())))
    }
    pub fn build(&self, loader: Loader, anchor: &Ctx) -> Agent {
        Agent::new(
            self.clone(),
            self.finished(anchor),
            Placement {
                loader,
                anchor: anchor.clone(),
            },
        )
    }
    pub(crate) fn with_own_registry(&self) -> Self {
        let mut builder = self.clone();
        builder.assembly.parts = Arc::default();
        builder
    }
    pub(crate) fn opening_timeout(&self) -> Duration {
        self.assembly.startup_timeout
    }
    fn finished(&self, anchor: &Ctx) -> Assembly {
        let mut assembly = self.assembly.clone();
        assembly.abandoned = tokio_util::task::TaskTracker::new();
        assembly.catalog = Arc::new(self.catalog.clone());
        assembly.faces = Arc::new(self.faces.clone());
        if !self.custom_store {
            let store = Arc::new(MemoryTimelineStore::default());
            assembly.store = TimelineStoreBinding::new(store.clone());
            assembly.ephemeral_store = Some(store);
        }
        assembly.store.install(&anchor.root_ctx());
        assembly
    }
}

#[derive(Debug, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoConfig {}

pub(crate) struct Factory {
    name: String,
    injects: Vec<TypeKey>,
    first: Mutex<Option<Box<dyn DynPlugin>>>,
    make: Box<dyn Fn() -> std::result::Result<Box<dyn DynPlugin>, Error> + Send + Sync>,
}
impl Factory {
    pub(crate) fn new(
        make: impl Fn() -> Box<dyn DynPlugin> + Send + Sync + 'static,
    ) -> std::result::Result<Self, Error> {
        Self::try_new(move || Ok(make()))
    }
    pub(crate) fn try_new(
        make: impl Fn() -> std::result::Result<Box<dyn DynPlugin>, Error> + Send + Sync + 'static,
    ) -> std::result::Result<Self, Error> {
        let make = Box::new(move || {
            catch_unwind(AssertUnwindSafe(&make)).map_err(|_| {
                rutis::Error::from(ErrorKind::PluginFailed("plugin factory panicked".into()))
            })?
        });
        let first = make()?;
        catch_unwind(AssertUnwindSafe(|| Self {
            name: first.name().to_owned(),
            injects: first.injects().to_vec(),
            first: Mutex::new(Some(first)),
            make,
        }))
        .map_err(|_| rutis::Error::from(ErrorKind::PluginFailed("plugin metadata panicked".into())))
    }
}
impl PluginFactory<Value> for Factory {
    fn name(&self) -> &str {
        &self.name
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.injects.to_vec()
    }
    fn validate_config(&self, config: &Value) -> std::result::Result<(), Error> {
        no_config(config)
    }
    fn build(&self, config: &Value) -> std::result::Result<Box<dyn DynPlugin>, Error> {
        no_config(config)?;
        match self.first.lock().unwrap().take() {
            Some(plugin) => Ok(plugin),
            None => (self.make)(),
        }
    }
}
fn no_config(config: &Value) -> std::result::Result<(), Error> {
    let decoded = match config {
        Value::Null => serde_json::from_value::<NoConfig>(json!({})),
        config => serde_json::from_value::<NoConfig>(config.clone()),
    };
    decoded.map(drop).map_err(|error| {
        rutis::Error::from(ErrorKind::Validation {
            issues: vec![error.to_string()],
        })
    })
}
struct Unscoped(String);
impl PluginFactory<Value> for Unscoped {
    fn name(&self) -> &str {
        &self.0
    }
    fn build(&self, _: &Value) -> std::result::Result<Box<dyn DynPlugin>, Error> {
        Err(rutis::Error::from(ErrorKind::PluginFailed(
            format!("{} runs only inside an instanced group", self.0).into(),
        )))
    }
}

#[derive(Default)]
pub struct Modules {
    pub builtins: Builtins,
    scoped: std::collections::HashMap<String, Arc<Resolved>>,
}
impl Modules {
    pub fn new() -> Self {
        Self::default()
    }
    pub async fn contains(&self, name: &str) -> bool {
        self.scoped.contains_key(name) || self.builtins.resolve(name).await.is_ok()
    }
    pub(crate) fn register(
        &mut self,
        name: impl Into<String>,
        build: impl Fn(&Build) -> std::result::Result<Factory, Error> + Send + Sync + 'static,
    ) {
        let name = name.into();
        let scoped: ScopedFactory = Arc::new(move |at: &Build| {
            let factory: Arc<dyn PluginFactory<Value>> = Arc::new(build(at)?);
            Ok(factory)
        });
        let resolved = Resolved::new(Arc::new(Unscoped(name.clone())))
            .with_schema(serde_json::to_value(schemars::schema_for!(NoConfig)).ok())
            .with_meta(json!({ "source": "builtin" }))
            .with_scoped(scoped);
        self.scoped.insert(name, Arc::new(resolved));
    }
}
impl Resolver for Modules {
    fn resolve<'a>(
        &'a self,
        name: &'a str,
    ) -> RutisFuture<'a, std::result::Result<Arc<Resolved>, LoaderError>> {
        match self.scoped.get(name) {
            Some(resolved) => {
                let resolved = resolved.clone();
                Box::pin(async move { Ok(resolved) })
            }
            None => self.builtins.resolve(name),
        }
    }
}

struct ModuleNames(HashSet<String>);
impl ModuleNames {
    async fn name(&mut self, plugin: &str, modules: &Modules) -> String {
        let mut name = plugin.to_owned();
        let mut suffix = 2;
        while self.0.contains(&name) || modules.contains(&name).await {
            name = format!("{plugin}#{suffix}");
            suffix += 1;
        }
        self.0.insert(name.clone());
        name
    }
}
async fn register_process_values(
    values: &[ProcessValue],
    catalog: &Arc<rutis_loader::ServiceCatalog>,
    builtins: &mut Modules,
) -> Result<()> {
    if builtins.contains(PROCESS_VALUES).await {
        return Err(AgentError::Build(format!(
            "reserved module: {PROCESS_VALUES}"
        )));
    }
    let values: Arc<[ProcessValue]> = values.into();
    let make = Arc::new(move |names: &Names<'_>| {
        let provides = values
            .iter()
            .map(|value| (value.bind)(names))
            .collect::<std::result::Result<_, _>>()?;
        Ok(Box::new(ProcessValuesPlugin(provides)) as Box<dyn DynPlugin>)
    });
    make(&Names::check(catalog, &[], None))
        .map_err(|error| AgentError::Build(format!("a process value: {error}")))?;
    let catalog = catalog.clone();
    builtins.register(PROCESS_VALUES, move |build| {
        let (make, catalog, build) = (make.clone(), catalog.clone(), build.clone());
        Factory::try_new(move || make(&Names::copy(&catalog, &build)))
    });
    Ok(())
}
struct ProcessValuesPlugin(Vec<ProvideValue>);
impl DynPlugin for ProcessValuesPlugin {
    fn name(&self) -> &str {
        PROCESS_VALUES
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> RutisFuture<'a, std::result::Result<Effect, Error>> {
        Box::pin(async move {
            for provide in &self.0 {
                provide(ctx)?;
            }
            Ok(Effect::Done)
        })
    }
}
pub fn register_part(
    builtins: &mut Modules,
    catalog: &rutis_loader::ServiceCatalog,
    make: impl Fn(&Names<'_>) -> PartResult + Send + Sync + 'static,
) -> Result<String> {
    let sample = make(&Names::check(catalog, &[], None))
        .map_err(|error| AgentError::Build(format!("a process part: {error}")))?;
    let name = sample.name().to_owned();
    let (make, catalog) = (Arc::new(make), Arc::new(catalog.clone()));
    builtins.register(name.clone(), move |build| {
        let (make, catalog, build) = (make.clone(), catalog.clone(), build.clone());
        Factory::try_new(move || make(&Names::copy(&catalog, &build)))
    });
    Ok(name)
}
fn extension_value<V: Send + Sync + 'static>(build: &Build) -> std::result::Result<Arc<V>, Error> {
    build.value::<V>().ok_or_else(|| {
        rutis::Error::from(ErrorKind::PluginFailed(
            "Session extension created without its value".into(),
        ))
    })
}
pub struct PluginRows {
    pub rows: Vec<Value>,
    pub optional: Vec<String>,
}

pub(crate) fn row(module: &str) -> Value {
    json!({ "id": module, "name": module })
}
fn group(id: &str, config: Vec<Value>) -> Value {
    json!({ "id": id, "group": true, "instanced": true, "config": config })
}
fn session_scope(build: &Build) -> std::result::Result<SessionScopeId, Error> {
    Ok(SessionScopeId {
        instance: build.instance(SESSION_GROUP)?,
    })
}
fn branch_scope(build: &Build) -> std::result::Result<BranchScope, Error> {
    Ok(BranchScope {
        session: session_scope(build)?,
        instance: build.instance(BRANCH_GROUP)?,
    })
}

#[derive(Clone)]
pub(crate) struct Placement {
    pub loader: Loader,
    pub anchor: Ctx,
}

#[derive(Clone, Default)]
pub(crate) struct Handed {
    pub required: Vec<FiberView>,
    pub optional: Vec<FiberView>,
}

impl Handed {
    fn all(&self) -> impl Iterator<Item = FiberView> {
        self.required.iter().chain(&self.optional).cloned()
    }
}

pub(crate) struct Loaded<S> {
    pub ctx: Ctx,
    pub scope: S,
    pub children: Vec<FiberView>,
    pub(crate) required: Arc<[String]>,
    pub(crate) awaited: Vec<FiberView>,
}

pub(crate) struct SessionAssembly {
    pub assembly: Assembly,
    extension: Mutex<Option<Extension>>,
    pub instance: Mutex<Option<rutis::host::InstanceId>>,
    pub loader: Loader,
    pub config: SessionConfig,
    pub id: String,
    pub restored: bool,
    pub unloading: CancellationToken,
    pub closing: CancellationToken,
    pub lifecycle: SessionLifecycle,
    pub activity: crate::config::SessionActivity,
    pub loaded: Mutex<Option<Arc<Loaded<SessionScopeId>>>>,
    pub(crate) mounted: Arc<Mutex<crate::parts::Opened>>,
    pub(crate) handed: Mutex<Handed>,
    pub(crate) copies: crate::parts::Copies,
}
impl SessionAssembly {
    pub(crate) fn loaded(&self) -> Result<Arc<Loaded<SessionScopeId>>> {
        self.loaded
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| AgentError::Closed(self.id.clone()))
    }

    pub(crate) fn session_face<T: ?Sized + PublicService>(&self) -> Result<Arc<T>> {
        crate::names::in_group::<T>(&self.assembly.catalog, SESSION_GROUP)?;
        let loaded = self.loaded()?;
        loaded
            .ctx
            .get_at::<T>(&loaded.scope.key::<T>())
            .ok_or_else(|| AgentError::Reloading(std::any::type_name::<T>().into()))
    }

    pub(crate) fn line(&self, id: &str) -> Option<Arc<BranchRuntime>> {
        let line = self.published_line(id)?;
        (!line.is_closing()).then_some(line)
    }

    pub(crate) fn published_line(&self, id: &str) -> Option<Arc<BranchRuntime>> {
        self.published_result(id).ok()
    }

    pub(crate) fn published_result(&self, id: &str) -> crate::Result<Arc<BranchRuntime>> {
        #[cfg(feature = "testing")]
        crate::testing::lifecycle(&self.id, id);
        let loaded = self.loaded()?;
        let tree = loaded
            .ctx
            .get_at::<dyn TimelineLifecycle>(&loaded.scope.key::<dyn TimelineLifecycle>())
            .ok_or_else(|| crate::AgentError::Closed(self.id.clone()))?;
        tree.published(id)
    }

    pub(crate) fn reach(&self) -> (&rutis_loader::ServiceCatalog, &Faces) {
        (&self.assembly.catalog, &self.assembly.faces)
    }
}

struct SessionScopePlugin {
    owner: Arc<SessionAssembly>,
    scope: SessionScopeId,
    build: Build,
    required: Arc<[String]>,
    extension_groups: Arc<[String]>,
}
impl DynPlugin for SessionScopePlugin {
    fn name(&self) -> &str {
        "SessionScope"
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> RutisFuture<'a, std::result::Result<Effect, Error>> {
        Box::pin(async move {
            let (owner, scope) = (&self.owner, self.scope);
            ctx.provide_at(
                scope.key::<crate::SessionLoader>(),
                Arc::new(crate::SessionLoader::new(
                    owner.loader.clone(),
                    ctx.clone(),
                    Some(SESSION_GROUP),
                    self.extension_groups.clone(),
                    owner.assembly.startup_timeout,
                    owner.closing.clone(),
                )),
            )?;
            ctx.provide_at(
                scope.key::<SessionLifecycle>(),
                Arc::new(owner.lifecycle.clone()),
            )?;
            ctx.provide_at(
                scope.key::<TimelineFactory>(),
                Arc::new(TimelineFactory(Arc::downgrade(owner))),
            )?;
            ctx.provide_at::<dyn TimelineStore>(
                scope.key::<dyn TimelineStore>(),
                owner.assembly.store.clone(),
            )?;
            ctx.provide_at(
                scope.key::<crate::TimelineStoreFace>(),
                Arc::new(crate::TimelineStoreFace::new(
                    (*owner.assembly.store).clone(),
                )),
            )?;
            for provide in &owner.assembly.values {
                provide(ctx, &scope)?;
            }
            let session_scope = Arc::new(crate::SessionScope::new(owner, scope.instance));
            crate::SessionScope::register(&session_scope, scope.instance);
            ctx.provide_at(scope.key::<crate::SessionScope>(), session_scope)?;
            {
                let mut loaded = owner.loaded.lock().unwrap();
                if loaded.is_some() {
                    return Err(rutis::Error::from(ErrorKind::PluginFailed(
                        "Session scope reloaded".into(),
                    )));
                }
                *loaded = Some(Arc::new(Loaded {
                    ctx: ctx.clone(),
                    scope,
                    children: vec![],
                    required: self.required.clone(),
                    awaited: vec![],
                }));
            }
            let site = Arc::new(crate::parts::MountSite {
                scope: crate::PartScope::Session,
                registry: owner.assembly.parts.clone(),
                required: owner.assembly.required_parts.clone(),
                excluded: owner.assembly.excluded_parts.clone(),
                catalog: owner.assembly.catalog.clone(),
                build: self.build.clone(),
                session: owner.config.clone(),
                session_id: owner.id.clone(),
                restored: owner.restored,
                branch_id: None,
                mounted: owner.mounted.clone(),
                copies: owner.copies.clone(),
            });
            let mut handed = Handed {
                required: vec![ctx.plugin(crate::parts::PartMounter {
                    site: site.clone(),
                    required: true,
                })],
                optional: vec![ctx.plugin(crate::parts::PartMounter {
                    site,
                    required: false,
                })],
            };
            let extension = owner.extension.lock().unwrap().take();
            if let Some(extension) = extension {
                let cancel = ctx.cancellation_token();
                let created = tokio::select! {
                    created = (extension.configure)(
                        owner.loader.create_instance(ctx, &extension.group),
                    ) => created
                        .map_err(|error| ErrorKind::PluginFailed(loader_error(error).into()))?,
                    _ = cancel.cancelled() => return Ok(Effect::Done),
                };
                let extension_rows: HashSet<String> = created
                    .report
                    .iter()
                    .filter(|(_, result)| !matches!(result, InstanceResult::Skipped))
                    .map(|(id, _)| id.clone())
                    .collect();
                let failures = created
                    .report
                    .into_iter()
                    .filter_map(|(_, result)| match result {
                        InstanceResult::Failed(error) => Some(loader_error(error)),
                        _ => None,
                    })
                    .collect();
                AgentError::aggregate(failures)
                    .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))?;
                handed.required.extend(
                    owner
                        .loader
                        .instance_rows(created.view.instance())
                        .into_iter()
                        .filter(|(id, _)| extension_rows.contains(id))
                        .map(|(_, view)| view),
                );
            }
            *owner.handed.lock().unwrap() = handed;
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone)]
pub struct TimelineFactory(Weak<SessionAssembly>);

pub struct TimelineBuildError {
    pub cause: AgentError,
    pub cleanup: Option<AgentError>,
}
impl From<AgentError> for TimelineBuildError {
    fn from(cause: AgentError) -> Self {
        Self {
            cause,
            cleanup: None,
        }
    }
}
impl From<TimelineBuildError> for AgentError {
    fn from(error: TimelineBuildError) -> Self {
        match error.cleanup {
            Some(cleanup) => error.cause.with_cleanup(cleanup),
            None => error.cause,
        }
    }
}

pub(crate) struct BranchAssembly {
    session: Arc<SessionAssembly>,
    instance: Mutex<Option<rutis::host::InstanceId>>,
    id: String,
    ancestors: Mutex<Option<Vec<(String, u64)>>>,
    sequence: u64,
    loaded: Mutex<Option<Arc<LoadedBranch>>>,
    mounted: Arc<Mutex<crate::parts::Opened>>,
    handed: Mutex<Handed>,
    copies: crate::parts::Copies,
}
struct LoadedBranch {
    scope: Loaded<BranchScope>,
    timeline: Timeline,
    dispatcher: Dispatcher,
    progress: crate::core::DispatchProgress,
    lifecycle: BranchLifecycle,
    opening: BranchOpening,
}
struct BranchScopePlugin {
    owner: Arc<BranchAssembly>,
    scope: BranchScope,
    build: Build,
    required: Arc<[String]>,
}
impl DynPlugin for BranchScopePlugin {
    fn name(&self) -> &str {
        "BranchScope"
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> RutisFuture<'a, std::result::Result<Effect, Error>> {
        Box::pin(async move {
            let (owner, scope) = (&self.owner, self.scope);
            let session = &owner.session;
            let ancestors = owner.ancestors.lock().unwrap().take().ok_or_else(|| {
                rutis::Error::from(ErrorKind::PluginFailed("Branch scope reloaded".into()))
            })?;
            let timeline = Timeline::branch(
                scope.instance,
                ctx.clone(),
                TimelineKey {
                    session_id: session.id.clone(),
                    branch_id: owner.id.clone(),
                },
                ancestors,
                session.assembly.store.clone(),
                owner.sequence,
                session.activity.faults().clone(),
            );
            let progress = crate::core::DispatchProgress::new(owner.sequence);
            let dispatcher = Dispatcher::new(progress.clone(), scope.instance, timeline.clone());
            ctx.provide_at(scope.key::<Timeline>(), Arc::new(timeline.clone()))?;
            ctx.provide_at(scope.key::<Dispatcher>(), Arc::new(dispatcher.clone()))?;
            let ended = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let lifecycle =
                BranchLifecycle::new(session.id.clone(), owner.id.clone(), ended.clone());
            ctx.provide_at(scope.key::<BranchLifecycle>(), Arc::new(lifecycle.clone()))?;
            let opening = BranchOpening::new(session.assembly.startup_timeout);
            ctx.provide_at(scope.key::<BranchOpening>(), Arc::new(opening.clone()))?;
            *owner.loaded.lock().unwrap() = Some(Arc::new(LoadedBranch {
                scope: Loaded {
                    ctx: ctx.clone(),
                    scope,
                    children: vec![],
                    required: self.required.clone(),
                    awaited: vec![],
                },
                timeline,
                dispatcher,
                progress,
                lifecycle,
                opening,
            }));
            let site = Arc::new(crate::parts::MountSite {
                scope: crate::PartScope::Branch,
                registry: session.assembly.parts.clone(),
                required: session.assembly.required_parts.clone(),
                excluded: session.assembly.excluded_parts.clone(),
                catalog: session.assembly.catalog.clone(),
                build: self.build.clone(),
                session: session.config.clone(),
                session_id: session.id.clone(),
                restored: session.restored,
                branch_id: Some(owner.id.clone()),
                mounted: owner.mounted.clone(),
                copies: owner.copies.clone(),
            });
            *owner.handed.lock().unwrap() = Handed {
                required: vec![ctx.plugin(crate::parts::PartMounter {
                    site: site.clone(),
                    required: true,
                })],
                optional: vec![ctx.plugin(crate::parts::PartMounter {
                    site,
                    required: false,
                })],
            };
            Ok(Effect::Done)
        })
    }
}

impl TimelineFactory {
    pub fn session_closing(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|parent| parent.closing.is_cancelled())
    }

    pub fn startup_timeout(&self) -> Duration {
        self.0
            .upgrade()
            .map(|parent| parent.assembly.startup_timeout)
            .unwrap_or_default()
    }

    pub fn build(
        &self,
        id: String,
        ancestors: Vec<(String, u64)>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, std::result::Result<Arc<BranchRuntime>, TimelineBuildError>> {
        Box::pin(async move {
            let parent = self
                .0
                .upgrade()
                .ok_or_else(|| AgentError::Closed("session".into()))?;
            if parent.closing.is_cancelled() || cancel.is_cancelled() {
                return Err(AgentError::Closed(parent.id.clone()).into());
            }
            let session = parent.loaded()?;
            let key = TimelineKey {
                session_id: parent.id.clone(),
                branch_id: id.clone(),
            };
            let head =
                tokio::time::timeout(self.startup_timeout(), parent.assembly.store.head(&key));
            let sequence = tokio::select! {
                result = head =>
                    result.map_err(|_| {
                        AgentError::Build("branch opening timed out during head read".into())
                    })??,
                _ = cancel.cancelled() => {
                    return Err(AgentError::Cancelled("branch creation".into()).into());
                }
            };
            let owner = Arc::new(BranchAssembly {
                session: parent.clone(),
                instance: Mutex::new(None),
                id: id.clone(),
                ancestors: Mutex::new(Some(ancestors)),
                sequence,
                loaded: Mutex::new(None),
                mounted: Arc::default(),
                handed: Mutex::default(),
                copies: Arc::default(),
            });
            let started = {
                let value = owner.clone();
                let required = parent.assembly.required_rows.lock().unwrap().branch.clone();
                create_instance(
                    &parent.loader,
                    &session.ctx,
                    BRANCH_GROUP.into(),
                    move |create| create.with(value),
                    self.startup_timeout(),
                    &cancel,
                    &parent.assembly.abandoned,
                    required,
                    {
                        let owner = owner.clone();
                        move || Opening {
                            instance: *owner.instance.lock().unwrap(),
                            handed: owner.handed.lock().unwrap().clone(),
                            parts: owner.mounted.lock().unwrap().clone(),
                        }
                    },
                )
                .await
            };
            let mounted = std::mem::take(&mut *owner.mounted.lock().unwrap());
            let handed = std::mem::take(&mut *owner.handed.lock().unwrap());
            let result = AssertUnwindSafe(async {
                let created = started.as_ref().map_err(|(error, _)| error.clone())?;
                let branch = owner
                    .loaded
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| AgentError::Build("branch scope did not load".into()))?;
                if parent.closing.is_cancelled() {
                    return Err(AgentError::Closed(parent.id.clone()));
                }
                let ctx = &branch.scope.ctx;
                let scope = branch.scope.scope;
                let context = BranchRuntime::start(
                    id.clone(),
                    ctx.clone(),
                    created.view.clone(),
                    created.children.clone(),
                    branch.scope.required.clone(),
                    handed
                        .required
                        .iter()
                        .chain(&mounted.required)
                        .cloned()
                        .collect(),
                    owner.copies.clone(),
                    scope,
                    branch.timeline.clone(),
                    branch.dispatcher.clone(),
                    branch.progress.clone(),
                    branch.lifecycle.ended_handle(),
                    branch.lifecycle.clone(),
                    branch.opening.clone(),
                    parent.activity.faults().clone(),
                    parent.assembly.catalog.clone(),
                    parent.assembly.faces.clone(),
                );
                ctx.provide_at(
                    scope.key::<crate::TimelineContext>(),
                    Arc::new(context.face()),
                )
                .map_err(|error| AgentError::fault("branch scope", error.to_string()))?;
                Ok(context)
            })
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(AgentError::Build("timeline assembly panicked".into())));
            match result {
                Ok(value) => {
                    owner.loaded.lock().unwrap().take();
                    Ok(value)
                }
                Err(error) => {
                    let branch = owner.loaded.lock().unwrap().take();
                    if let Some(branch) = &branch {
                        branch.lifecycle.advance(BranchPhase::Closing);
                    }
                    let created = match started {
                        Ok(created) => Some(created),
                        Err((_, created)) => created,
                    };
                    let cleanup = match &created {
                        Some(created) => {
                            shutdown_scope(
                                &created.view,
                                &with_copies(&created.children, &owner.copies),
                            )
                            .await
                        }
                        None => Ok(()),
                    };
                    if let Some(branch) = &branch {
                        let _ = branch.timeline.close().await;
                        branch.lifecycle.advance(BranchPhase::Closed);
                    }
                    Err(TimelineBuildError {
                        cause: error,
                        cleanup: cleanup.err(),
                    })
                }
            }
        })
    }
}

pub(crate) struct Created {
    pub view: FiberView,
    pub children: Vec<FiberView>,
}

pub(crate) struct Opening {
    pub instance: Option<rutis::host::InstanceId>,
    pub handed: Handed,
    pub parts: crate::parts::Opened,
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per input an instance creation waits on"
)]
async fn create_instance(
    loader: &Loader,
    ctx: &Ctx,
    group: String,
    configure: impl for<'a> FnOnce(CreateInstance<'a>) -> CreateInstance<'a> + Send + 'static,
    timeout: Duration,
    cancel: &CancellationToken,
    abandoned: &tokio_util::task::TaskTracker,
    required: Arc<[String]>,
    instance: impl Fn() -> Opening,
) -> std::result::Result<Created, (AgentError, Option<Created>)> {
    let mut progress = StartupProgress::new(ctx, timeout).map_err(|error| (error, None))?;
    let mut creation = {
        let (loader, ctx, group) = (loader.clone(), ctx.clone(), group.clone());
        tokio::spawn(async move { configure(loader.create_instance(&ctx, &group)).await })
    };
    let ended = progress
        .wait(
            async {
                tokio::select! {
                    joined = &mut creation => Some(joined),
                    _ = cancel.cancelled() => None,
                }
            },
            || {
                instance()
                    .instance
                    .and_then(|id| locate(loader, ctx, id))
                    .map(|created| vec![created.view.id])
                    .unwrap_or_default()
            },
        )
        .await
        .flatten();
    let created = match ended {
        Some(Ok(Ok(instance))) => instance,
        Some(Ok(Err(error))) => return Err((loader_error(error), None)),
        Some(Err(error)) => {
            return Err((
                AgentError::fault("instance creation", error.to_string()),
                None,
            ));
        }
        None => {
            let opening = instance();
            let found = opening
                .instance
                .and_then(|instance| locate(loader, ctx, instance));
            let error = match &found {
                _ if cancel.is_cancelled() => AgentError::Cancelled("initialization".into()),
                Some(created) => timed_out(ctx, &created.children, None),
                None => AgentError::Build(format!("initialization timed out: {group}")),
            };
            if found.is_none() {
                abandoned.spawn(async move {
                    if let Ok(Ok(instance)) = creation.await {
                        let _ = instance.view.shutdown().await;
                    }
                });
            }
            let found = found.map(|mut created| {
                extend_children(&mut created.children, opening.handed.all());
                created
            });
            return Err((error, found));
        }
    };
    let failures = created
        .report
        .into_iter()
        .filter(|(id, _)| required.contains(id))
        .filter_map(|(_, result)| match result {
            InstanceResult::Failed(error) => Some(loader_error(error)),
            _ => None,
        })
        .collect();
    let mut created = Created {
        children: Vec::new(),
        view: created.view,
    };
    if let Err(error) = AgentError::aggregate(failures) {
        created.children = rows(loader, &created.view);
        return Err((error, Some(created)));
    }
    let group = [created.view.clone()];
    let mut ready = progress
        .wait(active_rows(&group, cancel), || vec![created.view.id])
        .await
        .unwrap_or_else(|| Err(timed_out(ctx, &group, None)));
    let mut waiting: Vec<FiberView> = loader
        .instance_rows(created.view.instance())
        .into_iter()
        .filter(|(id, _)| required.contains(id))
        .map(|(_, view)| view)
        .collect();
    if ready.is_ok() {
        ready = progress
            .wait(active_rows(&waiting, cancel), || vec![created.view.id])
            .await
            .unwrap_or_else(|| Err(timed_out(ctx, &waiting, None)));
    }
    let mut handed = Handed::default();
    if ready.is_ok() {
        handed = instance().handed;
        waiting.extend(handed.required.iter().cloned());
        ready = progress
            .wait(active_rows(&handed.required, cancel), || {
                vec![created.view.id]
            })
            .await
            .unwrap_or_else(|| Err(timed_out(ctx, &handed.required, None)));
        if let Err(error) = &ready
            && failed_mounter(&handed.required).is_some()
        {
            ready = Err(AgentError::Build(error.to_string()));
        }
    }
    if ready.is_ok() {
        let parts = instance().parts.required;
        waiting.extend(parts.iter().cloned());
        ready = progress
            .wait(active_rows(&parts, cancel), || vec![created.view.id])
            .await
            .unwrap_or_else(|| Err(timed_out(ctx, &parts, None)));
    }
    created.children = rows(loader, &created.view);
    extend_children(&mut created.children, handed.all());
    if let Err(error) = ready {
        return Err((error, Some(created)));
    }
    let optional: Vec<FiberView> = created
        .children
        .iter()
        .filter(|view| !waiting.iter().any(|required| required.id == view.id))
        .cloned()
        .chain(instance().parts.optional)
        .collect();
    let settled = async {
        for view in waiting.iter().chain(&optional) {
            let _ = view.await;
        }
    };
    let settled = progress
        .wait(
            async {
                tokio::select! {
                    () = settled => Ok(()),
                    _ = cancel.cancelled() => Err(AgentError::Cancelled("initialization".into())),
                }
            },
            || vec![created.view.id],
        )
        .await
        .unwrap_or_else(|| Err(timed_out(ctx, &created.children, None)));
    match settled {
        Ok(()) => Ok(created),
        Err(error) => Err((error, Some(created))),
    }
}
fn failed_mounter(views: &[FiberView]) -> Option<&FiberView> {
    views.iter().find(|view| {
        view.state().state == FiberState::Failed
            && crate::parts::PartMounter::is_module(view.name())
    })
}
fn extend_children(children: &mut Vec<FiberView>, views: impl Iterator<Item = FiberView>) {
    let mut seen: HashSet<_> = children.iter().map(|view| view.id).collect();
    children.extend(views.filter(|view| seen.insert(view.id)));
}
fn rows(loader: &Loader, instance: &FiberView) -> Vec<FiberView> {
    loader
        .instance_rows(instance.instance())
        .into_iter()
        .map(|(_, view)| view)
        .collect()
}

fn scope_entries<'a>(
    entries: &'a [EntryInfo],
    instance: &FiberView,
    required: Option<&[String]>,
) -> Vec<&'a EntryInfo> {
    entries
        .iter()
        .filter(|entry| required.is_none_or(|rows| rows.iter().any(|id| id == &entry.id)))
        .filter(|entry| {
            entry
                .instance
                .as_ref()
                .is_some_and(|i| i.chain.iter().any(|(_, id)| *id == instance.instance()))
        })
        .filter(|entry| {
            entry
                .view
                .as_ref()
                .is_none_or(|view| view.id != instance.id)
        })
        .collect()
}
fn locate(loader: &Loader, ctx: &Ctx, instance: rutis::host::InstanceId) -> Option<Created> {
    let plugin = ctx
        .diagnostics()
        .plugins
        .into_iter()
        .find(|plugin| plugin.instance == instance)?
        .id;
    let view = ctx.view(plugin)?;
    Some(Created {
        children: rows(loader, &view),
        view,
    })
}
pub(crate) fn loader_error(error: rutis_loader::LoaderError) -> AgentError {
    match error {
        rutis_loader::LoaderError::Rejected { error, .. } => error.into(),
        error => AgentError::Build(error.to_string()),
    }
}

pub(crate) struct BuiltSession {
    pub owner: Arc<SessionAssembly>,
    pub view: FiberView,
    pub tree: Arc<dyn TimelineLifecycle>,
}

pub(crate) enum SessionInitialization {
    New,
    Prepared(Vec<StoredBranch>),
    Restore(Vec<StoredBranch>),
}

pub(crate) struct Extension {
    pub group: String,
    pub configure: Box<dyn for<'a> FnOnce(CreateInstance<'a>) -> CreateInstance<'a> + Send>,
}

pub(crate) async fn build_session(
    placement: &Placement,
    assembly: Assembly,
    id: String,
    config: SessionConfig,
    closing: CancellationToken,
    initialization: SessionInitialization,
    extension: Option<Extension>,
) -> Result<BuiltSession> {
    if let Some(extension) = &extension
        && !assembly
            .extensions
            .iter()
            .any(|(group, _)| group == &extension.group)
    {
        return Err(AgentError::Build(format!(
            "unknown Session extension: {}",
            extension.group
        )));
    }
    let startup_timeout = assembly.startup_timeout;
    let host = &placement.anchor;
    let unloading = CancellationToken::new();
    let activity = crate::config::SessionActivity::new(closing.clone());
    let owner = Arc::new(SessionAssembly {
        assembly,
        extension: Mutex::new(extension),
        instance: Mutex::new(None),
        loader: placement.loader.clone(),
        config,
        id,
        restored: matches!(initialization, SessionInitialization::Restore(_)),
        unloading: unloading.clone(),
        lifecycle: SessionLifecycle::new(activity.clone(), unloading),
        activity,
        closing,
        loaded: Mutex::new(None),
        mounted: Arc::default(),
        handed: Mutex::default(),
        copies: Arc::default(),
    });
    let instance = |owner: &Arc<SessionAssembly>| {
        let owner = owner.clone();
        move || Opening {
            instance: *owner.instance.lock().unwrap(),
            handed: owner.handed.lock().unwrap().clone(),
            parts: owner.mounted.lock().unwrap().clone(),
        }
    };
    let started = {
        let value = owner.clone();
        let required = owner.assembly.required_rows.lock().unwrap().session.clone();
        create_instance(
            &placement.loader,
            host,
            SESSION_GROUP.into(),
            move |create| create.with(value),
            startup_timeout,
            &owner.closing,
            &owner.assembly.abandoned,
            required,
            instance(&owner),
        )
        .await
    };
    let mounted = std::mem::take(&mut *owner.mounted.lock().unwrap());
    let handed = std::mem::take(&mut *owner.handed.lock().unwrap());
    let result = AssertUnwindSafe(async {
        let created = started.as_ref().map_err(|(error, _)| error.clone())?;
        let current = owner.loaded()?;
        let session = Arc::new(Loaded {
            ctx: current.ctx.clone(),
            scope: current.scope,
            children: created.children.clone(),
            required: current.required.clone(),
            awaited: handed
                .required
                .iter()
                .chain(&mounted.required)
                .cloned()
                .collect(),
        });
        *owner.loaded.lock().unwrap() = Some(session.clone());
        let tree = required::<dyn TimelineLifecycle>(
            &session.ctx,
            session.scope.key::<dyn TimelineLifecycle>(),
        )?;
        let phase = match &initialization {
            SessionInitialization::Prepared(_) | SessionInitialization::Restore(_) => {
                Some("restore")
            }
            SessionInitialization::New => None,
        };
        let initialize = async {
            match initialization {
                SessionInitialization::Prepared(branches)
                | SessionInitialization::Restore(branches) => tree.restore(branches).await,
                SessionInitialization::New => tree.create_main().await,
            }
        };
        tokio::pin!(initialize);
        let mut progress = StartupProgress::new(host, startup_timeout)?;
        let initialize = tokio::select! {
            result = progress.wait(&mut initialize, || vec![created.view.id]) => {
                match result {
                    Some(result) => result,
                    None => {
                        let error = timed_out(host, std::slice::from_ref(&created.view), phase);
                        tree.begin_close();
                        let settled = initialize
                            .await
                            .err()
                            .and_then(AgentError::without_cancellation);
                        Err(settled.unwrap_or(error))
                    }
                }
            },
            _ = owner.closing.cancelled() => {
                tree.begin_close();
                let _ = initialize.await;
                Err(AgentError::Cancelled("session initialization".into()))
            }
        };
        let failure = match (initialize, owner.activity.faults().failure()) {
            (Ok(()), recorded) => recorded,
            (Err(error), Some(fault)) if fault.is_storage() || !error.is_storage() => Some(fault),
            (Err(error), _) => Some(error),
        };
        if let Some(error) = failure {
            owner.closing.cancel();
            return match tree.close().await {
                Ok(()) => Err(error),
                Err(cleanup) => Err(error.with_cleanup(cleanup)),
            };
        }
        Ok((created.view.clone(), tree.clone()))
    })
    .catch_unwind()
    .await
    .unwrap_or_else(|_| Err(AgentError::Build("session assembly panicked".into())));
    match result {
        Ok((view, tree)) => Ok(BuiltSession { owner, view, tree }),
        Err(error) => {
            owner.lifecycle.advance(SessionPhase::Closed);
            let rollback = match started {
                Ok(created) => Some(created),
                Err((_, created)) => created,
            };
            let _session = owner.loaded.lock().unwrap().take();
            let cleanup = match &rollback {
                Some(created) => {
                    shutdown_scope(
                        &created.view,
                        &with_copies(&created.children, &owner.copies),
                    )
                    .await
                }
                None => Ok(()),
            };
            match cleanup {
                Ok(()) => Err(error),
                Err(cleanup) => Err(error.with_cleanup(cleanup)),
            }
        }
    }
}
fn required<T: ?Sized + Send + Sync + 'static>(ctx: &Ctx, key: Key<T>) -> Result<Arc<T>> {
    ctx.get_at(&key).ok_or_else(|| {
        AgentError::Build(format!(
            "required service missing: {}",
            key.erase().describe()
        ))
    })
}
pub async fn mount_active(ctx: &Ctx, child: impl DynPlugin) -> Result<FiberView> {
    let view = ctx.plugin(child);
    active_rows(std::slice::from_ref(&view), &ctx.cancellation_token()).await?;
    Ok(view)
}
pub async fn wait_active(
    ctx: &Ctx,
    views: &[FiberView],
    timeout: std::time::Duration,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut progress = StartupProgress::new(ctx, timeout)?;
    progress
        .wait(active_rows(views, cancel), || {
            views.iter().map(|view| view.id).collect()
        })
        .await
        .unwrap_or_else(|| Err(timed_out(ctx, views, None)))
}

pub async fn active_rows(views: &[FiberView], cancel: &CancellationToken) -> Result<()> {
    let mut waiting: Vec<_> = views.iter().map(|view| (view, view.watch())).collect();
    loop {
        let mut index = 0;
        while index < waiting.len() {
            let (view, state) = &mut waiting[index];
            let snapshot = state.borrow_and_update().clone();
            match snapshot.state {
                FiberState::Active => {
                    waiting.swap_remove(index);
                    continue;
                }
                FiberState::Failed => {
                    return Err(snapshot
                        .error
                        .map(AgentError::from)
                        .unwrap_or_else(|| AgentError::Build(format!("{}: Failed", view.name()))));
                }
                FiberState::Disposed => {
                    return Err(AgentError::Build(format!("{}: Disposed", view.name())));
                }
                FiberState::Pending | FiberState::Loading | FiberState::Unloading => index += 1,
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        let changed = futures_util::future::select_all(
            waiting
                .iter_mut()
                .map(|(_, state)| Box::pin(state.changed())),
        );
        let ended = tokio::select! {
            _ = cancel.cancelled() => return Err(AgentError::Cancelled("initialization".into())),
            (changed, index, _) = changed => changed.is_err().then_some(index),
        };
        if let Some(index) = ended {
            let name = waiting[index].0.name();
            return Err(AgentError::Build(format!(
                "{name} ended during initialization"
            )));
        }
    }
}
fn timed_out(ctx: &Ctx, views: &[FiberView], phase: Option<&str>) -> AgentError {
    let snapshot = ctx.diagnostics();
    let ids: HashSet<_> = views
        .iter()
        .flat_map(|view| subtree(&snapshot, view.id))
        .collect();
    let pending: Vec<_> = snapshot
        .plugins
        .into_iter()
        .filter(|p| ids.contains(&p.id) && p.state != FiberState::Active)
        .map(|p| {
            let unmet: Vec<_> = p
                .injects
                .iter()
                .filter(|d| d.status != rutis::host::diagnostics::DependencyStatus::Ready)
                .map(|d| format!("{} {:?}", d.key.describe(), d.status))
                .collect();
            format!("{} {:?} [{}]", p.name, p.state, unmet.join(", "))
        })
        .collect();
    if pending.is_empty()
        && let Some(phase) = phase
    {
        return AgentError::Build(format!(
            "initialization timed out: no pending row in this wait; still running: {phase}"
        ));
    }
    AgentError::Build(format!("initialization timed out: {}", pending.join("; ")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AssemblyRule {
    Ready,
    UndeclaredRead,
    Generation,
    InstanceKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AssemblyFinding {
    pub session: String,
    pub branch: Option<String>,
    pub plugin: String,
    pub rule: AssemblyRule,
    pub detail: String,
}
impl std::fmt::Display for AssemblyFinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "session {}", self.session)?;
        if let Some(branch) = &self.branch {
            write!(f, " branch {branch}")?;
        }
        write!(f, ": ")?;
        match self.rule {
            AssemblyRule::Ready => write!(
                f,
                "{} is not Active after its scope became ready: {}",
                self.plugin, self.detail
            ),
            AssemblyRule::UndeclaredRead => {
                write!(f, "{} read undeclared service {}", self.plugin, self.detail)
            }
            AssemblyRule::Generation => write!(
                f,
                "{} read a service generation absent from resolved dependencies: {}",
                self.plugin, self.detail
            ),
            AssemblyRule::InstanceKey => write!(
                f,
                "scoped service provided without an instance key: {}",
                self.detail
            ),
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per part of the scope snapshot `check_scope` compares"
)]
pub(crate) fn check_scope(
    snapshot: &rutis::host::diagnostics::RuntimeDiagnostics,
    rows: &std::collections::HashMap<rutis::host::InstanceId, Vec<EntryInfo>>,
    view: &FiberView,
    required: &[String],
    awaited: &[FiberView],
    nested: &[FiberView],
    scope: (&str, Option<&str>),
    findings: &mut Vec<AssemblyFinding>,
) {
    let (session, branch) = scope;
    let mut report = |plugin: String, rule: AssemblyRule, detail: String| {
        findings.push(AssemblyFinding {
            session: session.to_string(),
            branch: branch.map(str::to_string),
            plugin,
            rule,
            detail,
        });
    };
    let mut absent =
        |id: String| report(id, AssemblyRule::Ready, "absent from the snapshot".into());
    let entries = rows.get(&view.instance()).map(Vec::as_slice);
    let required_rows = scope_entries(entries.unwrap_or_default(), view, Some(required));
    for entry in &required_rows {
        if !entry
            .view
            .as_ref()
            .is_some_and(|row| snapshot.plugins.iter().any(|plugin| plugin.id == row.id))
        {
            absent(entry.id.clone());
        }
    }
    for awaited in awaited {
        if !snapshot
            .plugins
            .iter()
            .any(|plugin| plugin.id == awaited.id)
        {
            absent(awaited.name().to_owned());
        }
    }
    let excluded: HashSet<_> = nested
        .iter()
        .flat_map(|nested| subtree(snapshot, nested.id))
        .collect();
    let members: HashSet<_> = subtree(snapshot, view.id)
        .into_iter()
        .filter(|id| !excluded.contains(id))
        .collect();
    let required: HashSet<_> = required_rows
        .iter()
        .filter_map(|entry| entry.view.as_ref().map(|row| row.id))
        .chain(
            awaited
                .iter()
                .flat_map(|awaited| subtree(snapshot, awaited.id)),
        )
        .collect();
    for plugin in snapshot.plugins.iter().filter(|p| members.contains(&p.id)) {
        if required.contains(&plugin.id) && plugin.state != FiberState::Active {
            report(
                plugin.name.clone(),
                AssemblyRule::Ready,
                format!("{:?}", plugin.state),
            );
        }
        for access in &plugin.accesses {
            if access.strict && access.failure == Some(rutis::host::ServiceReadFailure::Undeclared)
            {
                report(
                    plugin.name.clone(),
                    AssemblyRule::UndeclaredRead,
                    access.key.describe(),
                );
            }
            if access.external
                && access.provider.is_some()
                && access.declared
                && !plugin.resolved_dependencies.iter().any(|r| {
                    r.key == access.key
                        && r.scope == access.scope
                        && Some(r.provider) == access.provider
                        && Some(r.generation) == access.generation
                })
            {
                report(
                    plugin.name.clone(),
                    AssemblyRule::Generation,
                    access.key.describe(),
                );
            }
        }
    }
    for binding in snapshot
        .bindings
        .iter()
        .filter(|b| members.contains(&b.provider) && b.key.instance_id().is_none())
    {
        report(
            snapshot
                .plugins
                .iter()
                .find(|p| p.id == binding.provider)
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            AssemblyRule::InstanceKey,
            binding.key.describe(),
        );
    }
}

pub(crate) fn scope_rows(
    loader: &Loader,
) -> std::collections::HashMap<rutis::host::InstanceId, Vec<EntryInfo>> {
    let mut rows: std::collections::HashMap<_, Vec<EntryInfo>> = Default::default();
    for entry in loader.entries() {
        let Some(instance) = &entry.instance else {
            continue;
        };
        for (_, id) in &instance.chain {
            rows.entry(*id).or_default().push(entry.clone());
        }
    }
    rows
}

pub(crate) fn subtree(
    snapshot: &rutis::host::diagnostics::RuntimeDiagnostics,
    root: PluginId,
) -> HashSet<PluginId> {
    let mut members = HashSet::from([root]);
    let mut grown = true;
    while grown {
        grown = false;
        for plugin in &snapshot.plugins {
            if let Some(parent) = plugin.parent
                && members.contains(&parent)
                && members.insert(plugin.id)
            {
                grown = true;
            }
        }
    }
    members
}

pub(crate) fn scope_diagnostics(
    ctx: &Ctx,
    scope: PluginId,
    children: &[FiberView],
) -> rutis::host::diagnostics::RuntimeDiagnostics {
    let rows: HashSet<_> = children.iter().map(|view| view.id).collect();
    let mut snapshot = ctx.diagnostics();
    retain_scope(&mut snapshot, scope, |plugin| rows.contains(&plugin));
    snapshot
}
pub(crate) fn retain_scope(
    snapshot: &mut rutis::host::diagnostics::RuntimeDiagnostics,
    scope: PluginId,
    row: impl Fn(PluginId) -> bool,
) {
    let mut members: HashSet<_> = snapshot
        .plugins
        .iter()
        .filter(|p| p.id == scope || row(p.id))
        .map(|p| p.id)
        .collect();
    let mounters: HashSet<_> = snapshot
        .plugins
        .iter()
        .filter(|p| members.contains(&p.id) && crate::parts::PartMounter::is_module(&p.name))
        .map(|p| p.id)
        .collect();
    members.extend(
        snapshot
            .plugins
            .iter()
            .filter(|p| p.parent.is_some_and(|parent| mounters.contains(&parent)))
            .map(|p| p.id),
    );
    snapshot.plugins.retain(|p| members.contains(&p.id));
    snapshot.bindings.retain(|b| members.contains(&b.provider));
}

pub(crate) fn with_copies(children: &[FiberView], copies: &crate::parts::Copies) -> Vec<FiberView> {
    let mut members = children.to_vec();
    members.extend(copies.lock().unwrap().iter().cloned());
    members
}
pub(crate) async fn shutdown_scope(view: &FiberView, children: &[FiberView]) -> Result<()> {
    let members: Vec<_> = children.iter().chain([view]).collect();
    let before: Vec<_> = members.iter().map(|view| view.state().state).collect();
    let Err(error) = view.shutdown().await else {
        return Ok(());
    };
    let mut known = Vec::new();
    for (view, state) in members.iter().zip(before) {
        let Some(error) = view.state().error else {
            continue;
        };
        if state == FiberState::Failed {
            known.push(error.clone());
        }
    }
    match without(error, &known) {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}
fn without(error: Arc<ErrorKind>, known: &[Arc<ErrorKind>]) -> Option<Arc<ErrorKind>> {
    if known.iter().any(|k| Arc::ptr_eq(k, &error)) {
        return None;
    }
    let ErrorKind::Aggregate { errors } = &*error else {
        return Some(error);
    };
    let mut rest: Vec<_> = errors
        .iter()
        .filter_map(|e| without(e.clone(), known))
        .collect();
    match rest.len() {
        0 => None,
        1 => rest.pop(),
        n if n == errors.len() => Some(error),
        _ => Some(Arc::new(ErrorKind::Aggregate { errors: rest })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rutis::Plugin;
    use std::sync::Condvar;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PendingPlugin;

    impl Plugin for PendingPlugin {
        type Deps = ();
        fn name(&self) -> &str {
            "opening.pending"
        }
        async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
            ctx.cancelled().await;
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_renewal_before_the_deadline_is_not_dropped_when_delayed_past_it() {
        let root = Ctx::root().unwrap();
        let view = root.plugin(PendingPlugin);
        let plugin_id = view.id;
        let timeout = Duration::from_millis(400);
        let mut progress = StartupProgress::new(&root, timeout).unwrap();
        let external = progress.external.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let done_tx = Mutex::new(Some(done_tx));
        let holder = Mutex::new(None::<std::thread::JoinHandle<()>>);
        let calls = AtomicUsize::new(0);
        let handle = tokio::runtime::Handle::current();

        let root_for_initial = root.clone();
        let initial = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(160)).await;
            let _ = root_for_initial.emit(OpeningAdvanced::Plugin(plugin_id));
        });

        let root_for_renew = root.clone();
        let outcome = progress
            .wait(
                async move {
                    let _ = done_rx.await;
                },
                || {
                    let call = calls.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        let gate = Arc::new((Mutex::new(0u8), Condvar::new()));
                        let gate_holder = gate.clone();
                        let gate_timer = gate.clone();
                        let external_holder = external.clone();
                        let root_holder = root_for_renew.clone();
                        let thread = std::thread::spawn(move || {
                            let _guard = external_holder.lock().unwrap();
                            {
                                let (lock, cv) = &*gate_holder;
                                let mut stage = lock.lock().unwrap();
                                *stage = 1;
                                cv.notify_all();
                                while *stage < 2 {
                                    stage = cv.wait(stage).unwrap();
                                }
                            }
                            let _ = root_holder.emit(OpeningAdvanced::Plugin(plugin_id));
                            {
                                let (lock, cv) = &*gate_holder;
                                let mut stage = lock.lock().unwrap();
                                while *stage < 3 {
                                    stage = cv.wait(stage).unwrap();
                                }
                            }
                        });
                        *holder.lock().unwrap() = Some(thread);
                        {
                            let (lock, cv) = &*gate;
                            let mut stage = lock.lock().unwrap();
                            while *stage < 1 {
                                stage = cv.wait(stage).unwrap();
                            }
                        }
                        handle.spawn(async move {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            {
                                let (lock, cv) = &*gate_timer;
                                *lock.lock().unwrap() = 2;
                                cv.notify_all();
                            }
                            tokio::time::sleep(Duration::from_millis(160)).await;
                            {
                                let (lock, cv) = &*gate_timer;
                                *lock.lock().unwrap() = 3;
                                cv.notify_all();
                            }
                        });
                    } else if let Some(tx) = done_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    vec![plugin_id]
                },
            )
            .await;

        initial.await.unwrap();
        if let Some(thread) = holder.lock().unwrap().take() {
            thread.join().unwrap();
        }
        root.shutdown().await.unwrap();
        assert!(
            calls.load(Ordering::SeqCst) >= 2,
            "the watchdog must re-read active progress after a delayed wake instead of timing out on the stale deadline"
        );
        assert!(
            outcome.is_some(),
            "a renewal written before the old deadline must survive when the check resumes past it"
        );
    }
}
