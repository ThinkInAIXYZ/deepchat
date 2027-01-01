use crate::assembly::OpeningAdvanced;
use crate::core::TailLock;
use crate::lifecycle::{CloseOnce, guarded};
use crate::*;
use dim_agent_types::{
    AgentEvent, BranchEndData, EventKind, InputMessageData, InputMode, InterruptScope,
    StopInterruptData, TimelinePosition,
};
use rutis::Ctx;
use rutis::host::{CtxHost, FiberView};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::{
    sync::{Mutex as AsyncMutex, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub struct BranchRuntime {
    id: String,
    ctx: Ctx,
    view: FiberView,
    children: Vec<FiberView>,
    required: Arc<[String]>,
    awaited: Vec<FiberView>,
    copies: crate::parts::Copies,
    scope: BranchScope,
    timeline: Timeline,
    dispatcher: Dispatcher,
    progress: crate::core::DispatchProgress,
    lifecycle: BranchLifecycle,
    opening: BranchOpening,
    changed: watch::Sender<()>,
    failure: Mutex<Option<String>>,
    stop: CancellationToken,
    tasks: Mutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
    ended: Arc<AtomicU64>,
    control: AsyncMutex<()>,
    close: CloseOnce,
    stop_operation: Mutex<Option<StopOperation>>,
    catalog: Arc<rutis_loader::ServiceCatalog>,
    faces: Arc<Faces>,
}
const LOOP_RETURN_POLL: std::time::Duration = std::time::Duration::from_millis(10);

type StopOperation = (Arc<CloseOnce<u64>>, Arc<AtomicU64>);

impl BranchRuntime {
    pub async fn finish_opening(
        &self,
        through: u64,
        timeout: std::time::Duration,
        opening: crate::OpeningKind,
    ) -> Result<()> {
        let mut progress = StartupProgress::new(&self.ctx, timeout)?;
        progress
            .wait(
                async {
                    let mut dispatch = self.progress.watch();
                    loop {
                        let state = dispatch.borrow_and_update().clone();
                        if let Some(error) = state.failure {
                            return Err(error);
                        }
                        if state.sequence >= through {
                            break;
                        }
                        dispatch
                            .changed()
                            .await
                            .map_err(|_| AgentError::Closed("branch dispatch".into()))?;
                    }
                    let receipts = self.opening.finish(&self.ctx, self.view.id, opening);
                    tokio::pin!(receipts);
                    loop {
                        if let Some(error) = dispatch.borrow_and_update().failure.clone() {
                            return Err(error);
                        }
                        tokio::select! {
                            result = &mut receipts => { result?; break; }
                            changed = dispatch.changed() => {
                                changed.map_err(|_| AgentError::Closed("branch dispatch".into()))?;
                            }
                        }
                    }
                    let through = self.timeline.committed();
                    loop {
                        let state = dispatch.borrow_and_update().clone();
                        if let Some(error) = state.failure {
                            return Err(error);
                        }
                        if state.sequence >= through {
                            return Ok(());
                        }
                        dispatch
                            .changed()
                            .await
                            .map_err(|_| AgentError::Closed("branch dispatch".into()))?;
                    }
                },
                || vec![self.view.id],
            )
            .await
            .unwrap_or_else(|| {
                Err(AgentError::Build(
                    "branch opening timed out during opening dispatch".into(),
                ))
            })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one parameter per handle a branch's BranchRuntime is built from"
    )]
    pub(crate) fn start(
        id: String,
        ctx: Ctx,
        view: FiberView,
        children: Vec<FiberView>,
        required: Arc<[String]>,
        awaited: Vec<FiberView>,
        copies: crate::parts::Copies,
        scope: BranchScope,
        timeline: Timeline,
        dispatcher: Dispatcher,
        progress: crate::core::DispatchProgress,
        ended: Arc<AtomicU64>,
        lifecycle: BranchLifecycle,
        opening: BranchOpening,
        faults: FaultReporter,
        catalog: Arc<rutis_loader::ServiceCatalog>,
        faces: Arc<Faces>,
    ) -> Arc<Self> {
        let this = Arc::new(Self {
            catalog,
            faces,
            id,
            ctx,
            view,
            children,
            required,
            awaited,
            copies,
            scope,
            timeline,
            dispatcher,
            progress,
            lifecycle,
            opening,
            changed: watch::channel(()).0,
            failure: Mutex::new(None),
            ended,
            stop: CancellationToken::new(),
            tasks: Mutex::new(None),
            control: AsyncMutex::new(()),
            close: CloseOnce::default(),
            stop_operation: Mutex::new(None),
        });
        let dispatcher = this.dispatcher.clone();
        let progress = this.progress.clone();
        let timeline = this.timeline.clone();
        let ctx = this.ctx.clone();
        let stop = this.stop.clone();
        let driver = tokio::spawn(async move {
            dispatcher.run(timeline, ctx, stop).await;
            if let Some(error) = progress.failure() {
                faults.report(error);
            }
        });
        let weak = Arc::downgrade(&this);
        let stop = this.stop.clone();
        let mut progress = this.progress.watch();
        let monitor = tokio::spawn(async move {
            let mut observer: Option<(
                CancellationToken,
                BoxFuture<'static, ()>,
                watch::Receiver<Option<LoopSnapshot>>,
            )> = None;
            let mut last_snapshot: Option<LoopSnapshot> = None;
            let mut backoff = false;
            let mut signal = true;
            let mut sequence = progress.borrow().sequence;
            loop {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let dispatched = progress.borrow().sequence;
                if dispatched > sequence {
                    sequence = dispatched;
                    if inner.lifecycle.phase() == BranchPhase::Loading
                        && let Err(error) = inner.ctx.emit(OpeningAdvanced::Plugin(inner.view.id))
                    {
                        inner.progress.fail(error.into());
                    }
                }
                let had = observer.is_some();
                if observer.is_none() && !backoff {
                    let observe_stop = stop.child_token();
                    let (tx, rx) = watch::channel(None);
                    if let Some(future) = crate::route::observe_loop(
                        &inner.ctx,
                        inner.scope.instance,
                        observe_stop.clone(),
                        tx,
                    ) {
                        observer = Some((observe_stop, future, rx));
                    }
                }
                backoff = false;
                let current = if observer.is_none() {
                    inner.loop_snapshot().ok()
                } else {
                    None
                };
                if signal
                    || had != observer.is_some()
                    || (observer.is_none() && current != last_snapshot)
                {
                    if observer.is_none() {
                        last_snapshot = current;
                    }
                    inner.changed.send_replace(());
                }
                drop(inner);
                signal = match observer.as_mut() {
                    Some((observe_stop, future, rx)) => {
                        tokio::select! {
                            biased;
                            _ = stop.cancelled() => {
                                observe_stop.cancel();
                                return;
                            }
                            result = rx.changed() => match result {
                                Ok(()) => {
                                    let _ = rx.borrow_and_update();
                                    true
                                }
                                Err(_) => {
                                    observe_stop.cancel();
                                    observer = None;
                                    backoff = true;
                                    true
                                }
                            },
                            _ = future.as_mut() => {
                                observer = None;
                                backoff = true;
                                true
                            }
                            _ = progress.changed() => true,
                        }
                    }
                    None => {
                        tokio::select! {
                            _ = stop.cancelled() => return,
                            _ = progress.changed() => true,
                            _ = tokio::time::sleep(LOOP_RETURN_POLL) => false,
                        }
                    }
                };
            }
        });
        *this.tasks.lock().unwrap() = Some((driver, monitor));
        this
    }
    pub fn activate(&self) {
        if !self.close.started() {
            self.lifecycle.advance(BranchPhase::Active);
        }
    }
    pub fn face(self: &Arc<Self>) -> TimelineContext {
        TimelineContext { line: self.clone() }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn timeline(&self) -> &Timeline {
        &self.timeline
    }
    pub(crate) fn mark_failure(&self, error: &AgentError) {
        *self.failure.lock().unwrap() = Some(error.to_string());
        self.changed.send_replace(());
    }
    pub fn is_closing(&self) -> bool {
        self.close.started()
    }
    /// Writes this line's `branch/end` and marks the line ended in the same
    /// commit, so every input is ordered either before the end or refused
    /// with `BranchEnded`.
    ///
    /// Fails with `BranchEnded` when the line has already ended.
    pub fn end(&self, data: BranchEndData) -> Result<Arc<AgentEvent>> {
        let mut events = self.timeline.append_batch_registered(
            vec![EventKind::BranchEnd(data).into()],
            |events| {
                if self.ended() {
                    return Err(AgentError::BranchEnded(self.id.clone()));
                }
                self.ended.store(events[0].sequence, Ordering::Release);
                Ok(())
            },
        )?;
        Ok(events.pop().expect("single-event batch returned one event"))
    }
    pub fn ended(&self) -> bool {
        self.end_event().is_some()
    }
    pub fn end_event(&self) -> Option<u64> {
        match self.ended.load(Ordering::Acquire) {
            0 => None,
            sequence => Some(sequence),
        }
    }
    pub(crate) fn is_closed(&self) -> bool {
        self.lifecycle.phase() == BranchPhase::Closed
    }
    pub(crate) fn state(&self) -> Result<BranchStatus> {
        let failure = self
            .dispatcher
            .dispatch()
            .failure
            .map(|error| crate::AgentError::from(error).to_string())
            .or_else(|| self.failure.lock().unwrap().clone());
        let lifecycle = self.lifecycle.phase();
        if lifecycle == BranchPhase::Closed {
            return Ok(BranchStatus {
                closed: true,
                failure,
                ..BranchStatus::default()
            });
        }
        let snapshot = match self.loop_snapshot() {
            Ok(snapshot) => snapshot,
            Err(_) if lifecycle == BranchPhase::Closing => LoopSnapshot::default(),
            Err(error) => return Err(error),
        };
        Ok(BranchStatus {
            running: snapshot.phase != LoopPhase::Idle,
            stopping: snapshot.phase == LoopPhase::Stopping,
            turn_id: snapshot.turn_id,
            closed: false,
            failure,
        })
    }
    pub(crate) fn watch(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }
    pub fn dispatch(&self) -> crate::core::DispatchSnapshot {
        self.progress.snapshot()
    }

    #[cfg(feature = "testing")]
    pub(crate) fn dispatch_watch(&self) -> watch::Receiver<crate::core::DispatchState> {
        self.progress.watch()
    }

    pub(crate) async fn reached(
        &self,
        sequence: u64,
    ) -> std::result::Result<(), crate::SessionFault> {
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
    fn loop_snapshot(&self) -> Result<LoopSnapshot> {
        let value = crate::route::read_face(
            &self.ctx,
            self.scope.instance,
            "agentLoop",
            "state",
            Vec::new(),
        )?
        .ok_or_else(|| AgentError::Reloading("agentLoop".into()))?;
        serde_json::from_value(value)
            .map_err(|error| AgentError::fault("agentLoop.state", error.to_string()))
    }
    pub(crate) fn public<T: ?Sized + Send + Sync + 'static>(&self) -> Result<Arc<T>> {
        crate::names::in_group::<T>(&self.catalog, crate::BRANCH_GROUP)?;
        self.port::<T>(std::any::type_name::<T>())
    }
    pub(crate) fn port<T: ?Sized + Send + Sync + 'static>(&self, name: &str) -> Result<Arc<T>> {
        self.ctx
            .get_at::<T>(&self.scope.key::<T>())
            .ok_or_else(|| AgentError::Reloading(name.into()))
    }
    pub(crate) fn diagnostics(&self) -> rutis::host::diagnostics::RuntimeDiagnostics {
        let scope = self.view.id;
        let mut snapshot = self.ctx.diagnostics();
        let rows: std::collections::HashSet<_> = self.children.iter().map(|view| view.id).collect();
        crate::assembly::retain_scope(&mut snapshot, scope, |plugin| rows.contains(&plugin));
        snapshot
    }
    pub(crate) fn scope_view(&self) -> &FiberView {
        &self.view
    }
    pub(crate) fn ctx(&self) -> &Ctx {
        &self.ctx
    }
    pub(crate) fn catalog(&self) -> &rutis_loader::ServiceCatalog {
        &self.catalog
    }
    pub(crate) fn faces(&self) -> &Faces {
        &self.faces
    }
    pub(crate) fn scope_instance(&self) -> rutis::host::InstanceId {
        self.scope.instance
    }
    pub(crate) fn required_rows(&self) -> &[String] {
        &self.required
    }
    pub(crate) fn awaited(&self) -> &[FiberView] {
        &self.awaited
    }
    pub(crate) fn state_cell<S: Clone + Send + Sync + 'static>(&self) -> Option<Arc<StateCell<S>>> {
        self.ctx
            .get_at::<StateCell<S>>(&self.scope.key::<StateCell<S>>())
    }
    fn check_input(&self, data: &InputMessageData) -> Result<()> {
        if let Some(error) = self.progress.failure() {
            return Err(error);
        }
        if self.close.started() {
            return Err(AgentError::Closed(self.id().into()));
        }
        check_submission_id(data.submission_id.as_deref())?;
        data.validate()
            .map_err(|reason| AgentError::InvalidInput(reason.into()))
    }
    pub(crate) fn admit_input(&self) -> Result<()> {
        if self.ended() {
            return Err(AgentError::BranchEnded(self.id.clone()));
        }
        Ok(())
    }
    pub(crate) async fn input_commit(
        &self,
        data: InputMessageData,
    ) -> Result<(Arc<AgentEvent>, InputCommit)> {
        self.check_input(&data)?;
        let result = self
            .timeline
            .input_checked(data, None, || self.admit_input())
            .await?;
        match result {
            crate::core::Appended::Written(event) => Ok((event, InputCommit::Written)),
            crate::core::Appended::Existing(sequence) => {
                Ok((self.committed_input(sequence).await?, InputCommit::Existing))
            }
            crate::core::Appended::Moved => Err(AgentError::fault(
                "timeline.input",
                "an unconditional input moved",
            )),
        }
    }
    pub(crate) async fn input_if_head(
        &self,
        data: InputMessageData,
        head: u64,
    ) -> Result<Option<Arc<AgentEvent>>> {
        self.check_input(&data)?;
        let result = self
            .timeline
            .input_checked(data, Some(head), || self.admit_input())
            .await?;
        match result {
            crate::core::Appended::Written(event) => Ok(Some(event)),
            crate::core::Appended::Existing(sequence) => {
                Ok(Some(self.committed_input(sequence).await?))
            }
            crate::core::Appended::Moved => Ok(None),
        }
    }
    pub(crate) async fn inputs(
        &self,
        inputs: Vec<InputMessageData>,
    ) -> Result<Vec<Arc<AgentEvent>>> {
        if let Some(error) = self.progress.failure() {
            return Err(error);
        }
        if self.close.started() {
            return Err(AgentError::Closed(self.id().into()));
        }
        if inputs.is_empty() {
            return Err(AgentError::InvalidInput(
                "an input batch must contain at least one input".into(),
            ));
        }
        for input in &inputs {
            check_submission_id(input.submission_id.as_deref())?;
            input
                .validate()
                .map_err(|reason| AgentError::InvalidInput(reason.into()))?;
        }
        let result = self
            .timeline
            .inputs_checked(inputs, || {
                if self.ended() {
                    return Err(AgentError::BranchEnded(self.id.clone()));
                }
                Ok(())
            })
            .await?;
        match result {
            crate::core::AppendedBatch::Written(events) => Ok(events),
            crate::core::AppendedBatch::Existing(sequences) => {
                let mut events = Vec::with_capacity(sequences.len());
                for sequence in sequences {
                    events.push(self.committed_input(sequence).await?);
                }
                Ok(events)
            }
        }
    }
    pub(crate) async fn lookup(&self, id: &str) -> Result<Option<Arc<AgentEvent>>> {
        check_submission_id(Some(id))?;
        let Some(input) = self
            .timeline
            .submission(id, self.timeline.committed())
            .await?
        else {
            return Ok(None);
        };
        let _ = self.timeline.published(input.sequence).await;
        if self.timeline.sequence() < input.sequence {
            return Err(self
                .timeline
                .failure()
                .map(AgentError::from)
                .unwrap_or_else(|| AgentError::Closed(self.id().into())));
        }
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                include_publishing: false,
                from: Some(TimelinePosition {
                    branch_id: self.id().into(),
                    sequence: input.sequence,
                }),
                through: Some(input.sequence),
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field { path: "id".into() },
                        values: vec![input.id.into()],
                    }),
                    select: QuerySelect::Events,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: std::num::NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Events { events } = reply.result else {
            unreachable!("event selection returns events")
        };
        events
            .into_iter()
            .next()
            .map(|row| Some(row.event))
            .ok_or_else(|| {
                AgentError::Storage(format!("committed input {} is missing", input.sequence))
            })
    }
    async fn committed_input(&self, sequence: u64) -> Result<Arc<AgentEvent>> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                include_publishing: true,
                from: Some(TimelinePosition {
                    branch_id: self.id().into(),
                    sequence,
                }),
                through: Some(sequence),
                query: QuerySpec {
                    filter: None,
                    select: QuerySelect::Events,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: std::num::NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Events { events } = reply.result else {
            unreachable!("event selection returns events")
        };
        events
            .into_iter()
            .next()
            .map(|row| row.event)
            .ok_or_else(|| AgentError::Storage(format!("committed input {sequence} is missing")))
    }

    fn close_error(&self) -> AgentError {
        self.progress
            .failure()
            .or_else(|| self.timeline.failure().map(AgentError::from))
            .unwrap_or_else(|| AgentError::Closed(self.id.clone()))
    }

    pub(crate) async fn wait_dispatched(&self, through: u64) -> Result<()> {
        let mut dispatch = self.progress.watch();
        let mut closed = self.close.wait();
        loop {
            if let Some(error) = self.progress.failure() {
                return Err(error);
            }
            if self.dispatcher.sequence() >= through {
                return Ok(());
            }
            #[cfg(feature = "testing")]
            crate::testing::dispatch_wait(&self.timeline.key().session_id, &self.id).await;
            if self.close.finished() {
                if let Some(error) = self.progress.failure() {
                    return Err(error);
                }
                return match self.dispatcher.sequence() >= through {
                    true => Ok(()),
                    false => Err(self.close_error()),
                };
            }
            tokio::select! {
                result = dispatch.changed() => {
                    if result.is_err() {
                        return match self.dispatcher.sequence() >= through {
                            true => Ok(()),
                            false => Err(self.close_error()),
                        };
                    }
                }
                _ = &mut closed => {}
            }
        }
    }
    pub(crate) async fn wait_published(&self, sequence: u64) -> Result<()> {
        self.timeline
            .published(sequence)
            .await
            .map_err(AgentError::from)
    }
    pub(crate) async fn idle(&self) -> Result<u64> {
        let mut dispatch = self.progress.watch();
        let mut log = crate::Publication(self.timeline.clone()).watch();
        let mut changed = self.changed.subscribe();
        let mut watch_changed = true;
        loop {
            let _ = dispatch.borrow_and_update();
            let _ = log.borrow_and_update();
            let _ = changed.borrow_and_update();
            if let Some(error) = self.progress.failure() {
                return Err(error);
            }
            if self.close.started() {
                return Err(self.close_error());
            }
            let dispatched = self.dispatcher.sequence();
            let phase = self.loop_snapshot_settled().await?;
            if phase.phase == LoopPhase::Idle
                && !self.timeline.has_pending()
                && dispatched >= self.timeline.sequence()
            {
                if self.close.started() {
                    return Err(self.close_error());
                }
                return Ok(dispatched);
            }
            tokio::select! {
                _ = dispatch.changed() => {},
                _ = log.changed() => {},
                result = async {
                    if watch_changed {
                        changed.changed().await
                    } else {
                        std::future::pending().await
                    }
                } => {
                    if result.is_err() {
                        watch_changed = false;
                    }
                }
            }
        }
    }
    fn can_share_stop(&self, interrupt: u64) -> bool {
        if interrupt == 0 {
            return true;
        }
        if self.dispatcher.sequence() < interrupt {
            return !self
                .timeline
                .any_undispatched_after(interrupt, |event| match &event.kind {
                    EventKind::ContextCompact(_) => true,
                    EventKind::InputMessage(input) => input.effective_mode() != InputMode::Append,
                    _ => false,
                });
        }
        self.loop_snapshot()
            .is_ok_and(|snapshot| snapshot.phase != LoopPhase::Running)
    }
    pub(crate) fn stop(self: &Arc<Self>, reason: String) -> BoxFuture<'static, Result<u64>> {
        if self.close.started() {
            let id = self.id().to_owned();
            return Box::pin(async move { Err(AgentError::Closed(id)) });
        }
        let mut active = self.stop_operation.lock().unwrap();
        let (operation, written) = match &*active {
            Some((operation, written))
                if !operation.finished()
                    && self.can_share_stop(written.load(Ordering::Acquire)) =>
            {
                (operation.clone(), written.clone())
            }
            _ => {
                let started = (Arc::new(CloseOnce::default()), Arc::new(AtomicU64::new(0)));
                *active = Some(started.clone());
                started
            }
        };
        let this = self.clone();
        operation.start(self.ctx.handle(), async move {
            let _guard = this.control.lock().await;
            let result = if this.close.started() {
                Err(AgentError::Closed(this.id().into()))
            } else {
                guarded("timeline.stop", async {
                    this.stop_inner(reason, InterruptScope::Turn, Some(&written))
                        .await
                })
                .await
            };
            if let Err(error @ AgentError::Fault { .. }) = &result
                && !this.close.started()
            {
                this.progress.fail(error.clone());
            }
            result
        })
    }
    pub(crate) fn interrupt(&self, reason: String) -> Result<u64> {
        if self.close.started() {
            return Err(AgentError::Closed(self.id().into()));
        }
        self.commit_interrupt(reason, InterruptScope::Turn, None)
    }
    fn commit_interrupt(
        &self,
        reason: String,
        scope: InterruptScope,
        written: Option<&AtomicU64>,
    ) -> Result<u64> {
        if let Some(error) = self.progress.failure() {
            return Err(error);
        }
        let interrupt = self.timeline.append_batch_registered(
            vec![EventKind::StopInterrupt(StopInterruptData { reason, scope }).into()],
            |events| {
                if let Some(written) = written {
                    written.store(events[0].sequence, Ordering::Release);
                }
                Ok(())
            },
        )?;
        Ok(interrupt[0].sequence)
    }
    async fn stop_inner(
        &self,
        reason: String,
        scope: InterruptScope,
        written: Option<&AtomicU64>,
    ) -> Result<u64> {
        let interrupt = self.commit_interrupt(reason, scope, written)?;
        self.await_settled(interrupt, None).await
    }
    pub(crate) async fn await_settled(&self, interrupt: u64, turn_id: Option<&str>) -> Result<u64> {
        let mut dispatch = self.progress.watch();
        let mut changed = self.changed.subscribe();
        let mut watch_changed = true;
        let mut settled_through = None;
        loop {
            let _ = dispatch.borrow_and_update();
            let _ = changed.borrow_and_update();
            if let Some(error) = self.progress.failure() {
                return Err(error);
            }
            let dispatched = self.dispatcher.sequence();
            let snapshot = self.loop_snapshot_settled().await?;
            if settled_through.is_none()
                && dispatched >= interrupt
                && match turn_id {
                    Some(id) => snapshot.turn_id.as_deref() != Some(id),
                    None => snapshot.phase != LoopPhase::Stopping,
                }
            {
                settled_through = Some(self.timeline.committed());
            }
            if settled_through.is_some_and(|through| dispatched >= through) {
                return Ok(dispatched);
            }
            tokio::select! {
                _ = dispatch.changed() => {},
                result = async {
                    if watch_changed {
                        changed.changed().await
                    } else {
                        std::future::pending().await
                    }
                } => {
                    if result.is_err() {
                        watch_changed = false;
                    }
                }
            }
        }
    }
    async fn loop_snapshot_settled(&self) -> Result<LoopSnapshot> {
        loop {
            match self.loop_snapshot() {
                Ok(snapshot) => return Ok(snapshot),
                Err(_) if self.close.started() => {
                    return Err(self.close_error());
                }
                Err(AgentError::Reloading(_)) => {}
                Err(error) => return Err(error),
            }
            if let Some(error) = self.progress.failure() {
                return Err(error);
            }
            tokio::time::sleep(LOOP_RETURN_POLL).await;
        }
    }
    async fn drain_dispatched(&self) {
        let mut dispatch = self.progress.watch();
        loop {
            if self.progress.failure().is_some() {
                return;
            }
            if self.dispatcher.sequence() >= self.timeline.committed() {
                return;
            }
            if dispatch.changed().await.is_err() {
                return;
            }
        }
    }
    pub(crate) fn is_running(&self) -> bool {
        if self.is_closing() || self.progress.failure().is_some() {
            return false;
        }
        !self.turn_idle()
            || self
                .timeline
                .open_tail()
                .is_some_and(|tail| !self.dispatched(tail))
    }
    fn idle_at(&self, tail: u64) -> bool {
        !self.is_closing()
            && self.progress.failure().is_none()
            && self.dispatched(tail)
            && self.turn_idle()
    }
    fn turn_idle(&self) -> bool {
        self.loop_snapshot()
            .is_ok_and(|snapshot| snapshot.phase == LoopPhase::Idle)
    }
    fn dispatched(&self, tail: u64) -> bool {
        self.dispatcher.sequence() == tail
    }
    pub(crate) fn lock_idle(&self) -> Option<TailLock<'_>> {
        let tail = self.timeline.lock_tail()?;
        self.idle_at(tail.sequence()).then_some(tail)
    }
    pub fn unload(self: &Arc<Self>) -> BoxFuture<'static, Result<()>> {
        self.finish(true)
    }
    pub fn close(self: &Arc<Self>) -> BoxFuture<'static, Result<()>> {
        self.finish(false)
    }
    fn finish(self: &Arc<Self>, unloading: bool) -> BoxFuture<'static, Result<()>> {
        let this = self.clone();
        self.lifecycle.advance(BranchPhase::Closing);
        let closing = self.close.start(self.ctx.handle(), async move {
            #[cfg(feature = "testing")]
            crate::testing::closing(&this.timeline.key().session_id, &this.id).await;
            let _guard = this.control.lock().await;
            let span = tracing::info_span!(
                "timeline.close",
                session_id = %this.timeline.key().session_id,
                branch_id = %this.id,
                outcome = tracing::field::Empty,
            );
            let mut errors = vec![];
            let stopped = if unloading {
                Ok(this.timeline.sequence())
            } else {
                this.timeline.thaw();
                guarded("timeline.stop", async {
                    this.stop_inner("timeline closed".into(), InterruptScope::Branch, None)
                        .await
                })
                .await
            };
            let stopped = match stopped {
                Err(AgentError::Closed(_)) if this.loop_snapshot().is_err() => Ok(0),
                stopped => stopped,
            };
            errors.extend(stopped.err());
            if !unloading {
                this.drain_dispatched().await;
            }
            this.stop.cancel();
            let tasks = this.tasks.lock().unwrap().take();
            if let Some((driver, monitor)) = tasks {
                if let Err(error) = driver.await {
                    errors.push(AgentError::fault("timeline driver", error.to_string()));
                }
                if let Err(error) = monitor.await {
                    errors.push(AgentError::fault("timeline monitor", error.to_string()));
                }
            }
            if unloading {
                this.timeline.thaw();
            }
            let members = crate::assembly::with_copies(&this.children, &this.copies);
            if let Err(error) = crate::assembly::shutdown_scope(&this.view, &members).await {
                errors.push(error);
            }
            errors.extend(this.timeline.close().await.err());
            this.lifecycle.advance(BranchPhase::Closed);
            this.changed.send_replace(());
            span.record(
                "outcome",
                if errors.is_empty() {
                    "returned"
                } else {
                    "failure"
                },
            );
            AgentError::aggregate(errors)
        });
        self.changed.send_replace(());
        closing
    }
}

pub struct TimelineContext {
    line: Arc<BranchRuntime>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputWrite {
    pub event: Arc<AgentEvent>,
    pub written: bool,
}

#[rutis::service]
impl TimelineContext {
    pub fn identity(&self) -> TimelineIdentity {
        TimelineIdentity {
            session_id: self.session_id(),
            branch_id: self.branch_id(),
        }
    }
    pub fn session_id(&self) -> String {
        self.line.timeline.key().session_id.clone()
    }
    pub fn branch_id(&self) -> String {
        self.line.id.clone()
    }
    pub async fn input(
        &self,
        data: InputMessageData,
    ) -> std::result::Result<InputWrite, AgentError> {
        match self.line.input_commit(data).await? {
            (event, InputCommit::Written) => Ok(InputWrite {
                event,
                written: true,
            }),
            (event, InputCommit::Existing) => Ok(InputWrite {
                event,
                written: false,
            }),
        }
    }
    pub async fn input_if_head(
        &self,
        data: InputMessageData,
        head: u64,
    ) -> std::result::Result<Option<Arc<AgentEvent>>, AgentError> {
        self.line.input_if_head(data, head).await
    }
    pub async fn inputs(
        &self,
        inputs: Vec<InputMessageData>,
    ) -> std::result::Result<Vec<Arc<AgentEvent>>, AgentError> {
        self.line.inputs(inputs).await
    }
    pub async fn lookup(
        &self,
        id: String,
    ) -> std::result::Result<Option<Arc<AgentEvent>>, AgentError> {
        self.line.lookup(&id).await
    }
    pub fn interrupt(&self, reason: String) -> std::result::Result<u64, AgentError> {
        self.line.interrupt(reason)
    }
    pub async fn stop(&self, reason: String) -> std::result::Result<u64, AgentError> {
        self.line.stop(reason).await
    }
    pub async fn idle(&self) -> std::result::Result<u64, AgentError> {
        self.line.idle().await
    }
    pub fn state(&self) -> std::result::Result<BranchStatus, AgentError> {
        self.line.state()
    }
    pub async fn wait_dispatched(&self, through: u64) -> std::result::Result<(), AgentError> {
        self.line.wait_dispatched(through).await
    }
    pub async fn wait_published(&self, sequence: u64) -> std::result::Result<(), AgentError> {
        self.line.wait_published(sequence).await
    }
}

fn check_submission_id(id: Option<&str>) -> Result<()> {
    if id.is_some_and(str::is_empty) {
        return Err(AgentError::InvalidInput(
            "submissionId must not be empty when present".into(),
        ));
    }
    Ok(())
}
