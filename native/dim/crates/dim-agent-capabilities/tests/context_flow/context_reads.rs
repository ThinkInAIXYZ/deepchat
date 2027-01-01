use super::*;
use crate::support;
use dim_agent_capabilities::model_provider::ModelProgress;
use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_runtime::TimelineQueryScope;
use dim_agent_runtime::testing::{chain_events, timeline_events};
use rutis::host::CtxHost;
use std::ops::RangeInclusive;

type DeferredPublication = (Vec<StoredEvent>, PublishCallback, Result<()>);
type HeldModelRecovery = (
    tokio::sync::mpsc::UnboundedSender<u64>,
    tokio::sync::oneshot::Receiver<Result<()>>,
);

#[derive(Default)]
pub(super) struct CountContextReads {
    memory: MemoryTimelineStore,
    model_recovery: std::sync::Mutex<Option<HeldModelRecovery>>,
    pub(super) positions: AtomicUsize,
    attempts: AtomicUsize,
    pub(super) queries: std::sync::Mutex<Vec<(String, RangeInclusive<u64>)>>,
    pub(super) event_queries: std::sync::Mutex<Vec<EventQuery>>,
    pub(super) query_kinds: std::sync::Mutex<Vec<Vec<String>>>,
    pub(super) property_queries: std::sync::Mutex<Vec<QuerySpec>>,
    pub(super) fail_range: std::sync::Mutex<Option<ReadOccurrence>>,
    pub(super) hold_range: std::sync::Mutex<Option<ReadOccurrence>>,
    pub(super) context_pages: std::sync::Mutex<Vec<ContextPageRead>>,
    pub(super) hidden_consumptions: std::sync::Mutex<Vec<String>>,
    fail_at: AtomicUsize,
    fail_configuration: std::sync::atomic::AtomicBool,
    reject_at: AtomicUsize,
    pause_at: AtomicUsize,
    fail_snapshot: bool,
    pause_preparation: std::sync::atomic::AtomicBool,
    pub(super) entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
    publication: Option<tokio::sync::mpsc::UnboundedSender<DeferredPublication>>,
}
pub(super) type ReadOccurrence = (String, RangeInclusive<u64>, usize);
pub(super) type EventQuery = (String, RangeInclusive<u64>, Option<u64>);

#[derive(Clone, Debug)]
pub(super) struct ContextPageRead {
    pub branch: String,
    pub from: u64,
    pub offset: u64,
    pub last: Option<u64>,
    pub first: Option<u64>,
}

tokio::task_local! {
    pub(super) static TASK_READS: std::cell::RefCell<Vec<(String, RangeInclusive<u64>)>>;
}

#[derive(Clone, Default)]
struct ModelReload(Arc<std::sync::Mutex<Vec<rutis::host::FiberView>>>);
impl ModelReload {
    fn install(&self, builder: &mut AgentBuilder, model: Arc<CancelThenEcho>) {
        let views = self.0.clone();
        builder.process_value(Arc::new(ModelHost(model.clone())));
        builder.require_feature(Feature::new("test.context-hosts-owner").session(
            "test.context-hosts-owner",
            move |names| {
                Ok(Box::new(ContextHostsOwner {
                    keys: (names.key()?, names.key()?, names.key()?),
                    model: model.clone(),
                    views: views.clone(),
                }))
            },
        ));
    }

    async fn restart(&self) {
        let view = self.0.lock().unwrap().last().cloned().expect("a Session");
        view.restart().await.unwrap();
    }
}

type HostKeys = (
    rutis::host::Key<PrepareContextHost>,
    rutis::host::Key<ContextModelHost>,
    rutis::host::Key<CompactionStrategyHost>,
);
struct ContextHostsOwner {
    keys: HostKeys,
    model: Arc<CancelThenEcho>,
    views: Arc<std::sync::Mutex<Vec<rutis::host::FiberView>>>,
}
impl Plugin for ContextHostsOwner {
    type Deps = ();
    fn name(&self) -> &str {
        "test.context-hosts-owner"
    }

    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        let view =
            mount_active(ctx, TestContextHosts(self.keys.clone(), self.model.clone())).await?;
        self.views.lock().unwrap().push(view);
        Ok(())
    }
}

struct TestContextHosts(HostKeys, Arc<CancelThenEcho>);
impl Plugin for TestContextHosts {
    type Deps = ();
    fn name(&self) -> &str {
        "test.context-hosts"
    }

    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        let (prepare, model, strategy) = &self.0;
        ctx.provide_at(
            prepare.clone(),
            Arc::new(PrepareContextHost(self.1.clone())),
        )?;
        ctx.provide_at(model.clone(), Arc::new(ContextModelHost(None)))?;
        ctx.provide_at(strategy.clone(), Arc::new(CompactionStrategyHost(None)))?;
        Ok(())
    }
}

struct CancelThenEcho {
    preparation: bool,
    calls: AtomicUsize,
    entered: tokio::sync::Notify,
}
impl PrepareContext for CancelThenEcho {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            if self.preparation && self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.entered.notify_one();
                cancel.cancelled().await;
                return Err(HostError::Cancelled("old preparation cancelled".into()));
            }
            Ok(request)
        })
    }
}
impl ModelDriver for CancelThenEcho {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if !self.preparation && self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Box::pin(async move {
                self.entered.notify_one();
                cancel.cancelled().await;
                Err(HostError::Cancelled("old generation cancelled".into()))
            })
        } else {
            EchoModel.invoke(request, connection, cancel)
        }
    }
}
impl CountContextReads {
    async fn gate(&self, branch: &str, range: &RangeInclusive<u64>) -> Result<()> {
        let due = |slot: &std::sync::Mutex<Option<ReadOccurrence>>| {
            let mut slot = slot.lock().unwrap();
            let Some((read, range_set, occurrence)) = slot.as_mut() else {
                return false;
            };
            if read != branch || range_set != range {
                return false;
            }
            *occurrence -= 1;
            let due = *occurrence == 0;
            if due {
                *slot = None;
            }
            due
        };
        if due(&self.fail_range) {
            return Err(AgentError::Storage("injected history read failure".into()));
        }
        if due(&self.hold_range) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(())
    }
}
fn hide_consumptions(
    result: dim_agent_runtime::QueryResult,
    hidden: &[String],
) -> dim_agent_runtime::QueryResult {
    let QueryOutput::Rows { rows } = result.result else {
        return result;
    };
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            !row.values.iter().any(|value| {
                matches!(value, QueryValue::Value { value: serde_json::Value::String(input) }
                    if hidden.iter().any(|hidden| hidden == input))
            })
        })
        .collect();
    dim_agent_runtime::QueryResult {
        result: QueryOutput::Rows { rows },
        ..result
    }
}

impl TimelineStore for CountContextReads {
    fn query<'a>(
        &'a self,
        scope: &'a dim_agent_runtime::TimelineReadScope,
        query: &'a dim_agent_runtime::QuerySpec,
        page: Option<&'a dim_agent_runtime::QueryPage>,
    ) -> dim_agent_runtime::BoxFuture<'a, dim_agent_runtime::Result<dim_agent_runtime::QueryResult>>
    {
        Box::pin(async move {
            self.property_queries.lock().unwrap().push(query.clone());
            let mut filters: Vec<_> = query.filter.iter().collect();
            let mut kinds = Vec::new();
            while let Some(filter) = filters.pop() {
                match filter {
                    QueryFilter::In {
                        value: QueryOperand::Field { path },
                        values,
                    } if path == "kind" => kinds.extend(
                        values
                            .iter()
                            .map(|value| value.as_str().unwrap().to_owned()),
                    ),
                    QueryFilter::And { conditions } | QueryFilter::Or { conditions } => {
                        filters.extend(conditions)
                    }
                    _ => {}
                }
            }
            if kinds == ["context/configured"]
                && self.fail_configuration.swap(false, Ordering::SeqCst)
            {
                return Err(AgentError::Storage(
                    "injected configuration read failure".into(),
                ));
            }
            self.query_kinds.lock().unwrap().push(kinds);
            for segment in &scope.segments {
                self.queries
                    .lock()
                    .unwrap()
                    .push((segment.branch_id.clone(), segment.from..=segment.through));
                if matches!(query.select, QuerySelect::Events) {
                    self.event_queries.lock().unwrap().push((
                        segment.branch_id.clone(),
                        segment.from..=segment.through,
                        page.map(|page| page.limit.get()),
                    ));
                }
                self.gate(&segment.branch_id, &(segment.from..=segment.through))
                    .await?;
            }
            if matches!(&query.select, QuerySelect::Fields { fields } if fields.iter().any(|field| field == "data.request.providerId"))
            {
                let gate = self.model_recovery.lock().unwrap().take();
                if let Some((entered, release)) = gate {
                    entered.send(scope.through).unwrap();
                    release.await.expect("release model recovery query")?;
                }
            }
            let result = self.memory.query(scope, query, page).await?;
            let hidden = self.hidden_consumptions.lock().unwrap().clone();
            let result = if hidden.is_empty() {
                result
            } else {
                hide_consumptions(result, &hidden)
            };
            if matches!(&query.filter, Some(QueryFilter::In { value: QueryOperand::Field { path }, .. }) if path == "id")
            {
                self.positions.fetch_add(1, Ordering::SeqCst);
            }
            if matches!(&query.filter, Some(QueryFilter::Or { conditions }) if conditions.iter().all(|condition| matches!(condition, QueryFilter::In { value: QueryOperand::Field { path }, .. } if path == "context.render" || path == "context.state")))
                && let QueryOutput::Events { events } = &result.result
            {
                for segment in &scope.segments {
                    let mut positions = events
                        .iter()
                        .filter(|row| row.position.branch_id == segment.branch_id)
                        .map(|row| row.position.sequence);
                    let first = positions.next();
                    let last = positions.next_back().or(first);
                    self.context_pages.lock().unwrap().push(ContextPageRead {
                        branch: segment.branch_id.clone(),
                        from: segment.from,
                        offset: 0,
                        first,
                        last,
                    });
                }
            }
            Ok(result)
        })
    }

    fn create_session<'a>(
        &'a self,
        id: &'a str,
        config: &'a SessionConfig,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<()>> {
        self.memory.create_session(id, config)
    }
    fn rollback_session<'a>(&'a self, id: &'a str) -> dim_agent_runtime::BoxFuture<'a, Result<()>> {
        self.memory.rollback_session(id)
    }
    fn release_session<'a>(&'a self, id: &'a str) -> dim_agent_runtime::BoxFuture<'a, Result<()>> {
        self.memory.release_session(id)
    }
    fn session_config<'a>(
        &'a self,
        id: &'a str,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<Option<SessionConfig>>> {
        self.memory.session_config(id)
    }
    fn branches<'a>(
        &'a self,
        id: &'a str,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<Vec<StoredBranch>>> {
        self.memory.branches(id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> dim_agent_runtime::BoxFuture<'a, Result<u64>> {
        self.memory.head(key)
    }
    fn batch_end<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<()>> {
        self.memory.batch_end(key, sequence)
    }
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        if let Some(publication) = &self.publication {
            let publication = publication.clone();
            let submitted = events.clone();
            self.memory.append(
                key,
                events,
                Box::new(move |result| {
                    publication.send((submitted, publish, result)).unwrap();
                }),
            )
        } else {
            self.memory.append(key, events, publish)
        }
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<Option<TimelineTrace>>> {
        self.memory.trace(key, sequence)
    }
    fn save_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        snapshot: RecoverySnapshot,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<()>> {
        if self.fail_snapshot {
            return Box::pin(async {
                Err(AgentError::Storage("injected snapshot save failure".into()))
            });
        }
        self.memory.save_snapshot(key, snapshot)
    }
    fn latest_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        through: u64,
        interpreter: &'a str,
    ) -> dim_agent_runtime::BoxFuture<'a, Result<Option<RecoverySnapshot>>> {
        Box::pin(async move {
            let read = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_at.load(Ordering::SeqCst) == read {
                return Err(AgentError::Storage("injected context read failure".into()));
            }
            if self.pause_at.load(Ordering::SeqCst) == read {
                self.entered.notify_one();
                self.release.notified().await;
            }
            if self.pause_preparation.load(Ordering::SeqCst) {
                let cut =
                    dim_agent_runtime::testing::store_events(&self.memory, key, through..=through)
                        .await?;
                let at_model_start = cut
                    .iter()
                    .any(|event| matches!(event.kind, EventKind::ModelStart(_)));
                if at_model_start && self.pause_preparation.swap(false, Ordering::SeqCst) {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
            }
            if self.reject_at.load(Ordering::SeqCst) == read {
                return Err(AgentError::InvalidInput(
                    "injected prompt adoption rejection".into(),
                ));
            }
            self.memory.latest_snapshot(key, through, interpreter).await
        })
    }
}

#[tokio::test]
async fn prepared_requests_use_saved_boundaries_and_growth_after_compaction_and_resume() {
    use dim_agent_capabilities::{context::preparation::ContextPreparation, prompt::Prompt};
    let store = Arc::new(CountContextReads::default());
    let mut profile = builder_with_context(
        Arc::new(super::manual_compaction::ShortReply),
        HistoryRenderer::default(),
        Context {
            threshold: Some(1_000.),
            ..Context::default()
        },
    );
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "fixture".into(),
                model_id: "counter".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(matches!(
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await,
        Err(dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. })
    ));
    session
        .submit("x".repeat(2_000), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(matches!(
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await,
        Err(dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. })
    ));
    let first = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        first
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
            .count(),
        1
    );
    store.context_pages.lock().unwrap().clear();
    session
        .submit("small".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(
        store.context_pages.lock().unwrap().len(),
        1,
        "the first stable request shares one projection between Loop, policy and usage"
    );
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
            .count(),
        1,
        "too little new history must not trigger another compaction"
    );
    let budget = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data),
            _ => None,
        })
        .unwrap();
    assert!(budget.estimated_input_tokens >= 1_000.);
    let source = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) if data.request_id == budget.request_id => {
                Some(data.through)
            }
            _ => None,
        })
        .unwrap();
    let history = HistoryRenderer::default()
        .context(session.line_of("main").unwrap().timeline(), source)
        .await
        .unwrap();
    assert_eq!(
        budget.boundary,
        project_context_history(&history)
            .unwrap()
            .last()
            .map(|entry| entry.id.clone())
    );
    let id = session.id().to_owned();
    agent.close().await.unwrap();
    drop(session);
    store.context_pages.lock().unwrap().clear();
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "resume must reuse saved numeric boundaries and growth"
    );
    session
        .submit("z".repeat(950), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
            .count(),
        2,
        "enough growth after resume must still trigger compaction"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn growth_checks_seek_numeric_boundaries_across_larger_restored_histories() {
    use dim_agent_capabilities::context::preparation::ContextPreparation;
    let mut reads = Vec::new();
    for size in [256usize, 2_048] {
        let store = Arc::new(CountContextReads::default());
        store
            .create_session("growth", &SessionConfig::default())
            .await
            .unwrap();
        let timeline = Timeline::new(
            Ctx::root().unwrap(),
            TimelineKey {
                session_id: "growth".into(),
                branch_id: "main".into(),
            },
            vec![],
            store.clone(),
        );
        let mut drafts = vec![
            EventDraft::new(EventKind::BranchStart(BranchStartData {
                parent: None,
                create_event: None,
            })),
            EventDraft::new(EventKind::ContextConfigured(ContextConfiguredData {
                timeline: "main".into(),
                revision: "fixture".into(),
                previous: None,
                prompt: None,
                settings: Box::new(ModelConfiguration {
                    provider_id: "fixture".into(),
                    model_id: "counter".into(),
                    capability_snapshot: None,
                    tools: Some(vec![]),
                    tool_sources: vec![],
                    config: None,
                    metadata: None,
                }),
                system: None,
                system_source: None,
            })),
        ];
        for n in 0..size {
            let id = format!("historic-{n}");
            drafts.push(
                EventDraft::new(EventKind::InputMessage(InputMessageData::text("x", None)))
                    .with_id(id.clone()),
            );
            drafts.push(EventDraft::new(EventKind::InputConsumed(
                InputConsumedData { input_id: id },
            )));
        }
        timeline.append_batch(drafts).unwrap();
        dim_agent_runtime::core::close_timeline(&timeline)
            .await
            .unwrap();
        let mut profile = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context {
                threshold: Some(100.),
                window: 1_000_000.,
                ..Context::default()
            },
        );
        profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let cell = Arc::new(std::sync::OnceLock::new());
        let capture = cell.clone();
        profile.require_feature(Feature::new("test.raw-timeline").branch(
            "test.raw-timeline",
            move |names| {
                Ok(Box::new(super::manual_compaction::RawTimeline::new(
                    names,
                    capture.clone(),
                )?))
            },
        ));
        let agent = MinimalHost::start(&profile).await.unwrap();
        let session = agent
            .restore_session("growth".into(), Default::default())
            .await
            .unwrap();
        session
            .submit(
                "initialize on a real request".into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let initialized = session.sequence("main").unwrap();
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        let timeline = cell.get().unwrap();
        let through = timeline.sequence();
        let start = timeline
            .append(
                EventKind::ContextCompactionStart(ContextCompactionStartData {
                    turn_id: Some("fixture".into()),
                    request_id: Some("attempt".into()),
                    command: None,
                    through,
                    trigger: CompactionTrigger::Threshold,
                    strategy: "test".into(),
                })
                .into(),
            )
            .unwrap();
        timeline
            .append(
                EventKind::ContextCompaction(ContextCompactionData {
                    turn_id: Some("fixture".into()),
                    request_id: Some("attempt".into()),
                    command: None,
                    start: Some(start.sequence),
                    through,
                    outcome: ContextCompactionResult::Cancelled {
                        reason: "fixture settled".into(),
                    },
                })
                .into(),
            )
            .unwrap();
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        agent.close().await.unwrap();
        drop(session);
        let agent = MinimalHost::start(&profile).await.unwrap();
        let session = agent
            .restore_session("growth".into(), Default::default())
            .await
            .unwrap();
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        store.context_pages.lock().unwrap().clear();
        store.property_queries.lock().unwrap().clear();
        session
            .submit("new".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        let mut last = None;
        for page in store.context_pages.lock().unwrap().iter() {
            if let (Some(first), Some(end)) = (page.first, page.last) {
                assert!(
                    last.is_none_or(|last| first > last),
                    "the policy reread a historical context range: {page:?}"
                );
                last = Some(end);
            }
        }
        let numeric_reads = store.property_queries.lock().unwrap().iter().filter(|query|
            matches!(&query.select, QuerySelect::Fields { fields } if fields == &["data.current.totals"]))
            .count();
        reads.push(numeric_reads);
        assert!(
            numeric_reads > 0,
            "this case must seek persisted numeric boundaries"
        );
        assert!(
            numeric_reads <= 12,
            "numeric growth must seek cumulative values without enumerating earlier results: {reads:?}"
        );
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.sequence > initialized
                    && matches!(event.kind, EventKind::ContextCompactionStart(_)))
                .count(),
            1,
            "the saved range has less than a quarter-window of new history"
        );
        agent.close().await.unwrap();
    }
    assert!(
        reads[1] <= reads[0] + 4,
        "8x history should add at most a tree level: {reads:?}"
    );
    println!("numeric predecessor reads: {reads:?}");
}

#[tokio::test]
async fn persisted_usage_reads_and_restores_without_projecting_history() {
    for threshold in [None, Some(900.)] {
        let store = Arc::new(CountContextReads::default());
        let mut builder = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context {
                threshold,
                ..Context::default()
            },
        );
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let session_id = session.id().to_owned();
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(ModelSelection {
                    provider_id: "test".into(),
                    model_id: "test".into(),
                    capability_snapshot: None,
                    config: None,
                    metadata: None,
                }),
                ..Default::default()
            })
            .await
            .unwrap();
        for text in ["first".repeat(256), "second".into()] {
            session
                .submit(text, InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
        }
        let preparation = session
            .line("main")
            .and_then(|line| {
                line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
            })
            .unwrap();
        let first = preparation.usage().await.unwrap();
        if threshold.is_some() {
            assert!(chain_events(&session, "main", ..).await.unwrap().iter().any(|event| matches!(&event.kind,
            EventKind::ContextCompaction(data) if matches!(data.outcome, ContextCompactionResult::Completed { .. }))));
        }
        let history = HistoryRenderer::default()
            .context(session.line_of("main").unwrap().timeline(), first.through)
            .await
            .unwrap();
        let rendered = project_context_history(&history).unwrap();
        let messages = dim_agent_capabilities::history::context_messages(&history, &rendered);
        let old_body_ids: std::collections::HashSet<_> = history
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event.kind,
                    EventKind::InputMessage(_)
                        | EventKind::ModelCall(_)
                        | EventKind::ModelContent(_)
                        | EventKind::Text(_)
                        | EventKind::Thinking(_)
                )
            })
            .map(|event| serde_json::Value::String(event.id.clone()))
            .collect();
        assert_eq!(
            first.estimated_input_tokens,
            serde_json::to_vec(&messages).unwrap().len() as f64
        );
        store.context_pages.lock().unwrap().clear();
        for _ in 0..3 {
            let next = preparation.usage().await.unwrap();
            assert_eq!(next.estimated_input_tokens, first.estimated_input_tokens);
        }
        assert!(
            store.context_pages.lock().unwrap().is_empty(),
            "usage queries projected settled history"
        );
        agent.close().await.unwrap();
        store.context_pages.lock().unwrap().clear();
        store.property_queries.lock().unwrap().clear();
        let mut resumed_builder = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context {
                threshold,
                window: 8192.,
                ..Context::default()
            },
        );
        resumed_builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&resumed_builder).await.unwrap();
        let restored = agent
            .restore_session(session_id.clone(), Default::default())
            .await
            .unwrap();
        let usage = restored
            .line("main")
            .and_then(|owner| {
                owner.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
            })
            .unwrap()
            .usage()
            .await
            .unwrap();
        assert_eq!(usage.estimated_input_tokens, first.estimated_input_tokens);
        assert_eq!(usage.context_window, 8192.);
        assert!(
            store.context_pages.lock().unwrap().is_empty(),
            "restoring saved usage projected settled history"
        );
        assert!(store.property_queries.lock().unwrap().iter().all(|query| {
        !matches!(&query.filter, Some(QueryFilter::In { value: QueryOperand::Field { path }, values })
            if path == "id" && values.iter().any(|id| old_body_ids.contains(id)))
    }), "restoring saved usage reread a settled source object");
        agent.close().await.unwrap();

        let timeline = Timeline::restore(
            Ctx::root().unwrap(),
            TimelineKey {
                session_id: session_id.clone(),
                branch_id: "main".into(),
            },
            vec![],
            store.clone(),
        )
        .await
        .unwrap();
        let input = timeline
            .append(
                EventKind::InputMessage(InputMessageData::text(
                    "new after saved result",
                    Some(InputMode::Append),
                ))
                .into(),
            )
            .unwrap();
        timeline
            .append(
                EventKind::InputConsumed(InputConsumedData {
                    input_id: input.id.clone(),
                })
                .into(),
            )
            .unwrap();
        dim_agent_runtime::core::close_timeline(&timeline)
            .await
            .unwrap();
        store.context_pages.lock().unwrap().clear();
        store.property_queries.lock().unwrap().clear();
        let agent = MinimalHost::start(&resumed_builder).await.unwrap();
        let restored = agent
            .restore_session(session_id, Default::default())
            .await
            .unwrap();
        let usage = restored
            .line("main")
            .and_then(|owner| {
                owner.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
            })
            .unwrap()
            .usage()
            .await;
        assert!(matches!(
            usage,
            Err(dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. })
        ));
        assert!(
            store.context_pages.lock().unwrap().is_empty(),
            "cold recovery must not consume the uncovered source"
        );
        assert!(store.property_queries.lock().unwrap().iter().all(|query| {
            !matches!(&query.filter, Some(QueryFilter::In { value: QueryOperand::Field { path }, values }) if path == "id" && values.iter().any(|id| old_body_ids.contains(id)))
        }), "cold recovery reread settled source bodies");
        agent.close().await.unwrap();
    }
}

struct CompleteRequestOnly;
impl ContextModel for CompleteRequestOnly {
    fn context_window(&self) -> f64 {
        4096.
    }
    fn output_tokens(&self) -> f64 {
        64.
    }
    fn threshold_tokens(&self) -> f64 {
        10_000.
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        Context::default().count_tokens(request)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_during_usage_result_publication_is_not_a_statistics_fault() {
    tokio::time::timeout(FLOW_GUARD, async {
        let (publication, mut pending) =
            tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let publisher = {
            let (entered, release) = (entered.clone(), release.clone());
            tokio::spawn(async move {
                while let Some((events, publish, result)) = pending.recv().await {
                    if events.iter().any(|stored| {
                        matches!(&stored.event.kind,
                        EventKind::Extension(data) if data.key() == "context-usage/recovered")
                    }) {
                        entered.notify_one();
                        release.notified().await;
                    }
                    publish(result);
                }
            })
        };
        let store = Arc::new(CountContextReads {
            publication: Some(publication),
            ..Default::default()
        });
        let mut builder = builder(Arc::new(EchoModel));
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(ModelSelection {
                    provider_id: "test".into(),
                    model_id: "test".into(),
                    capability_snapshot: None,
                    config: None,
                    metadata: None,
                }),
                ..Default::default()
            })
            .await
            .unwrap();
        session
            .submit("first".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let closed = tokio::spawn(agent.close());
        while !session.is_closing() {
            tokio::task::yield_now().await;
        }
        release.notify_one();
        closed.await.unwrap().unwrap();
        publisher.abort();
    })
    .await
    .unwrap();
}
impl ResolveContextModel for CompleteRequestOnly {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async { Ok(Arc::new(Self) as Arc<dyn ContextModel>) })
    }
}

fn builder_with_usage_resolver(resolver: Arc<dyn ResolveContextModel>) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(resolver))))
        .session_value(Arc::new(CompactionStrategyHost(Some(Arc::new(
            Context::default(),
        )))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    builder
}

#[derive(Default)]
struct AvailableCounter(std::sync::atomic::AtomicBool);
impl ResolveContextModel for AvailableCounter {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async {
            if self.0.load(Ordering::SeqCst) {
                Ok(Arc::new(Context::default()) as Arc<dyn ContextModel>)
            } else {
                Err(HostError::failed("counter model unavailable"))
            }
        })
    }
}

#[tokio::test]
async fn unavailable_usage_counter_does_not_fault_resume_and_can_recover() {
    let store = Arc::new(CountContextReads::default());
    let resolver = Arc::new(AvailableCounter::default());
    resolver.0.store(true, Ordering::SeqCst);
    let mut builder = builder_with_usage_resolver(resolver.clone());
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let id = session.id().to_owned();
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    session
        .submit("saved input".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let expected = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    agent.close().await.unwrap();

    resolver.0.store(false, Ordering::SeqCst);
    store.context_pages.lock().unwrap().clear();
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .restore_session(id.clone(), Default::default())
        .await
        .unwrap();
    let unavailable = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await;
    assert!(
        matches!(unavailable, Err(dim_agent_capabilities::context::preparation::ContextUsageError::Model { message })
        if message == "counter model unavailable")
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "unavailable counter projected historical messages"
    );
    agent.close().await.unwrap();

    resolver.0.store(true, Ordering::SeqCst);
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let restored = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(
        restored.estimated_input_tokens,
        expected.estimated_input_tokens
    );
    store.context_pages.lock().unwrap().clear();
    session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "recovered counter repeatedly initialized history"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn unsupported_usage_counter_does_not_fall_back_to_history_projection() {
    let store = Arc::new(CountContextReads::default());
    let mut builder = builder_with_usage_resolver(Arc::new(CompleteRequestOnly));
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    store.context_pages.lock().unwrap().clear();
    let result = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await;
    assert!(
        matches!(result, Err(dim_agent_capabilities::context::preparation::ContextUsageError::Model { message })
        if message.contains("does not support persistent usage"))
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "unsupported usage reconstructed history"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn unconfigured_usage_does_not_project_legacy_messages() {
    let store = Arc::new(CountContextReads::default());
    store
        .create_session("unconfigured", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "unconfigured".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    timeline
        .append(
            EventKind::BranchStart(BranchStartData {
                parent: None,
                create_event: None,
            })
            .into(),
        )
        .unwrap();
    for _ in 0..256 {
        let input = timeline
            .append(EventKind::InputMessage(InputMessageData::text("x".repeat(4096), None)).into())
            .unwrap();
        timeline
            .append(
                EventKind::InputConsumed(InputConsumedData {
                    input_id: input.id.clone(),
                })
                .into(),
            )
            .unwrap();
    }
    timeline
        .append(
            EventKind::TurnStart(TurnStartData {
                turn_id: "legacy".into(),
            })
            .into(),
        )
        .unwrap();
    timeline
        .append(
            EventKind::ModelStart(ModelStartData {
                turn_id: "legacy".into(),
                request_id: "legacy".into(),
            })
            .into(),
        )
        .unwrap();
    let call = timeline
        .append(
            EventKind::ModelCall(ModelCallData {
                turn_id: "legacy".into(),
                request_id: "legacy".into(),
                request: Arc::new(ModelRequest::new(
                    "fixture",
                    "model",
                    (0..256)
                        .map(|_| Message::text(Role::User, "x".repeat(4096)))
                        .collect(),
                )),
                configuration: None,
                prompt: None,
                failure_chain: None,
            })
            .into(),
        )
        .unwrap();
    timeline
        .append(
            EventKind::ModelOutputEnd(ModelOutputEndData {
                turn_id: "legacy".into(),
                request_id: "legacy".into(),
                outcome: ModelOutputOutcome::Completed {
                    finish_reason: FinishReason::EndTurn,
                },
            })
            .into(),
        )
        .unwrap();
    timeline
        .append(
            EventKind::TurnEnd(TurnEndData {
                turn_id: "legacy".into(),
                outcome: TurnOutcome::Completed {
                    reason: "fixture completed".into(),
                },
            })
            .into(),
        )
        .unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    let mut builder = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .restore_session("unconfigured".into(), Default::default())
        .await
        .unwrap();
    let preparation = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap();
    store.context_pages.lock().unwrap().clear();
    use dim_agent_capabilities::context::preparation::ContextUsageError;
    let reply = preparation.usage().await;
    assert!(
        matches!(reply, Err(ContextUsageError::NotConfigured { .. })),
        "{reply:?}"
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "an unavailable usage read must not reconstruct legacy context"
    );
    assert!(store.property_queries.lock().unwrap().iter().all(|query| {
        !matches!(&query.filter, Some(QueryFilter::In { value: QueryOperand::Field { path }, values })
            if path == "id" && values.contains(&serde_json::Value::String(call.id.clone())))
    }), "an unconfigured read loaded a call without a provider measurement");
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_reads_the_published_head_while_a_fact_is_in_flight() {
    let (publication, mut publications) =
        tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
    let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let in_flight = Arc::new(tokio::sync::Notify::new());
    let held_publication = {
        let (hold, in_flight) = (hold.clone(), in_flight.clone());
        tokio::spawn(async move {
            while let Some((_, publish, result)) = publications.recv().await {
                while hold.load(Ordering::SeqCst) {
                    in_flight.notify_one();
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                publish(result);
            }
        })
    };
    let store = Arc::new(CountContextReads {
        publication: Some(publication),
        ..CountContextReads::default()
    });
    let mut builder = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(900.),
            ..Context::default()
        },
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    hold.store(true, Ordering::SeqCst);
    session.interrupt("main", "usage read".into()).unwrap();
    tokio::time::timeout(FLOW_GUARD, in_flight.notified())
        .await
        .expect("a fact is in flight");
    let preparation = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap();
    let usage = preparation.usage().await;
    hold.store(false, Ordering::SeqCst);
    assert!(
        !matches!(
            usage,
            Err(dim_agent_capabilities::context::preparation::ContextUsageError::Read { .. })
        ),
        "an in-flight fact made the usage a refused read: {usage:?}"
    );
    agent.close().await.unwrap();
    held_publication.abort();
}

#[tokio::test]
async fn recovery_reads_a_fixed_committed_prefix_before_publication() {
    for fail in [false, true] {
        let (publication, mut publications) = tokio::sync::mpsc::unbounded_channel();
        let store = Arc::new(CountContextReads {
            publication: Some(publication),
            ..Default::default()
        });
        store
            .create_session("recovery", &SessionConfig::default())
            .await
            .unwrap();
        let timeline = Timeline::new(
            Ctx::root().unwrap(),
            TimelineKey {
                session_id: "recovery".into(),
                branch_id: "main".into(),
            },
            vec![],
            store,
        );
        let input = || EventKind::InputMessage(InputMessageData::text("pending", None)).into();
        timeline.append(input()).unwrap();
        timeline.append_batch(vec![input(), input()]).unwrap();
        let through = timeline.committed();
        timeline.append(input()).unwrap();
        let recovered = tokio::time::timeout(
            FLOW_GUARD,
            timeline_events(&timeline, TimelineQueryScope::Branch, ..=through),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            recovered
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            [1, 2, 3],
            "later writes must not extend the handoff"
        );
        assert_eq!(timeline.sequence(), 0, "recovery must not need publication");
        assert!(matches!(
            timeline.batch_end(2).await,
            Err(AgentError::InvalidInput(_))
        ));
        let (_, publish, result) = publications.recv().await.unwrap();
        publish(result);
        let (_, publish, result) = publications.recv().await.unwrap();
        publish(if fail {
            Err(AgentError::Storage("failed handoff".into()))
        } else {
            result
        });
        if fail {
            assert!(
                matches!(timeline.append(input()), Err(AgentError::Storage(error)) if error == "failed handoff")
            );
        } else {
            assert_eq!(timeline.sequence(), through);
            assert!(timeline.has_pending());
        }
        let (_, publish, result) = publications.recv().await.unwrap();
        publish(result);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_reload_recovers_the_old_terminal_before_its_publication() {
    for preparation in [false, true] {
        tokio::time::timeout(FLOW_GUARD, async {
        let (publication, mut publications) =
            tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
        let terminal_committed = Arc::new(tokio::sync::Notify::new());
        let release_terminal = Arc::new(tokio::sync::Notify::new());
        let hold_terminal = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let publication_task = {
            let terminal_committed = terminal_committed.clone();
            let release_terminal = release_terminal.clone();
            let hold_terminal = hold_terminal.clone();
            tokio::spawn(async move {
                while let Some((events, publish, result)) = publications.recv().await {
                    let terminal = events
                        .iter()
                        .any(|stored| matches!(stored.event.kind, EventKind::ModelOutputEnd(_)));
                    if hold_terminal.load(Ordering::SeqCst) && terminal {
                        terminal_committed.notify_one();
                        release_terminal.notified().await;
                    }
                    publish(result);
                }
            })
        };
        let store = Arc::new(CountContextReads {
            publication: Some(publication),
            ..CountContextReads::default()
        });
        let model = Arc::new(CancelThenEcho {
            preparation,
            calls: AtomicUsize::new(0),
            entered: tokio::sync::Notify::new(),
        });
        let reload = ModelReload::default();
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
            .session_value(Arc::new(HistoryRenderer::default()))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        reload.install(&mut builder, model.clone());
        defaults::install(&mut builder);
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();

        let generation = || {
            session
                .branch_diagnostics("main")
                .unwrap()
                .plugins
                .into_iter()
                .find(|plugin| plugin.name == "ModelProvider")
                .unwrap()
        };
        let before = generation().generation;
        session
            .submit("reload model".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        model.entered.notified().await;
        hold_terminal.store(true, Ordering::SeqCst);
        let restarting = reload.clone();
        let restart = tokio::spawn(async move { restarting.restart().await });
        terminal_committed.notified().await;
        loop {
            let plugin = generation();
            if plugin.generation > before && plugin.state == rutis::host::FiberState::Active {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(chain_events(&session, "main", ..).await.unwrap().iter().all(|event| {
            !matches!(event.kind, EventKind::ModelOutputEnd(_))
        }), "the external history must not expose the unpublished terminal");

        hold_terminal.store(false, Ordering::SeqCst);
        release_terminal.notify_one();
        restart.await.unwrap();
        loop {
            match session.idle("main").await {
                Err(AgentError::Reloading(_)) => tokio::task::yield_now().await,
                result => { result.unwrap(); break; }
            }
        }
        let first_turn = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            first_turn
                .iter()
                .filter(|event| matches!(event.kind, EventKind::ModelOutputEnd(_)))
                .count(),
            1,
            "recovery must not append a second terminal for the old request"
        );
        assert!(first_turn.iter().any(|event| matches!(
            &event.kind,
            EventKind::ModelOutputEnd(data) if matches!(&data.outcome,
                ModelOutputOutcome::Cancelled { reason } if reason == CAPABILITY_RELOADING)
        )), "the old generation must normalize its cancellation before handoff");
        assert!(first_turn.iter().any(|event| matches!(
            &event.kind,
            EventKind::TurnEnd(data)
                if data.outcome == TurnOutcome::Failed { error: CAPABILITY_RELOADING.into() }
        )));

        let through = first_turn.last().unwrap().sequence;
        session
            .submit("after reload".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        assert!(chain_events(&session, "main", ..).await.unwrap().iter().any(|event| {
            event.sequence > through
                && matches!(&event.kind, EventKind::Text(data) if data.delta.contains("after reload"))
        }));
        agent.close().await.unwrap();
        publication_task.abort();
        assert!(publication_task.await.unwrap_err().is_cancelled());
    })
    .await
    .expect("model reload recovery flow must not hang");
    }
}

#[tokio::test]
async fn stop_waits_for_an_unpublished_turn_end_seen_by_a_reloaded_loop() {
    tokio::time::timeout(FLOW_GUARD, async {
        let (publication, mut publications) =
            tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
        let (ended, mut ends) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let publication_task = tokio::spawn(async move {
            let mut held = false;
            while let Some((events, publish, result)) = publications.recv().await {
                if !held
                    && let Some(end) = events
                        .iter()
                        .find(|stored| matches!(stored.event.kind, EventKind::TurnEnd(_)))
                {
                    held = true;
                    ended.send(end.event.sequence).unwrap();
                    gate.notified().await;
                }
                publish(result);
            }
        });
        let model = Arc::new(CancelThenEcho {
            preparation: false,
            calls: AtomicUsize::new(0),
            entered: tokio::sync::Notify::new(),
        });
        let reload = ModelReload::default();
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
            .session_value(Arc::new(HistoryRenderer::default()))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            )
            .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
                CountContextReads {
                    publication: Some(publication),
                    ..Default::default()
                },
            )));
        reload.install(&mut builder, model.clone());
        defaults::install(&mut builder);
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let old_loop = session
            .line("main")
            .and_then(|owner| owner.service::<AgentLoop>())
            .unwrap();
        let generation = || session.branch_diagnostics("main").unwrap().plugins
            .into_iter().find(|plugin| plugin.name == "Loop").unwrap();
        let before = generation().generation;
        session.submit("stop during reload".into(), InputMode::Queue, "main").await.unwrap();
        model.entered.notified().await;
        let stopping = session.clone();
        let mut stop = tokio::spawn(async move { stopping.stop("main", "user stop".into()).await });
        let end = ends.recv().await.unwrap();
        assert_eq!(old_loop.state().phase, LoopPhase::Stopping);
        assert!(!chain_events(&session, "main", ..).await.unwrap().iter()
            .any(|event| matches!(event.kind, EventKind::TurnEnd(_))));
        reload.restart().await;
        loop {
            let plugin = generation();
            if plugin.generation > before && plugin.state == rutis::host::FiberState::Active {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            session
                .line("main")
                .and_then(|owner| owner.service::<AgentLoop>())
                .unwrap()
                .state()
                .phase,
            LoopPhase::Idle
        );
        drop(old_loop);
        let premature = tokio::time::timeout(Duration::from_millis(25), &mut stop).await;
        release.notify_one();
        assert!(
            premature.is_err(),
            "stop returned before turn/end {end} publication: {premature:?}"
        );
        let returned = stop.await.unwrap().unwrap();
        assert!(returned >= end, "stop returned {returned} before turn/end {end}");
        assert_eq!(chain_events(&session, "main", ..).await.unwrap().iter()
            .filter(|event| matches!(event.kind, EventKind::TurnEnd(_))).count(), 1);
        session.submit("after stop".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        assert!(chain_events(&session, "main", ..).await.unwrap().iter()
            .any(|event| matches!(&event.kind, EventKind::Text(data) if data.delta.contains("after stop"))));
        agent.close().await.unwrap();
        publication_task.abort();
        assert!(publication_task.await.unwrap_err().is_cancelled());
    }).await.expect("stop and Loop reload must settle");
}

#[tokio::test]
async fn either_context_read_failure_ends_the_turn_and_allows_the_next_input() {
    for read in [1] {
        let store = Arc::new(CountContextReads::default());
        let mut builder = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context::default(),
        );
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        store.fail_at.store(
            store.attempts.load(Ordering::SeqCst) + read,
            Ordering::SeqCst,
        );
        session
            .submit("failed input".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let failed = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            !failed
                .iter()
                .any(|event| matches!(event.kind, EventKind::ModelCall(_)))
        );
        assert!(failed.iter().any(
            |event| matches!(&event.kind, EventKind::ModelOutputEnd(data)
            if matches!(&data.outcome, ModelOutputOutcome::Failed { error, .. }
                if error.contains("injected context read failure")))
        ));
        assert!(
            failed
                .iter()
                .any(|event| matches!(&event.kind, EventKind::TurnEnd(data)
            if matches!(&data.outcome, TurnOutcome::Failed { error }
                if error.contains("injected context read failure"))))
        );
        let through = failed.last().unwrap().sequence;
        session
            .submit("recovered input".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let recovered = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            recovered
                .iter()
                .any(|event| event.sequence > through
                    && matches!(event.kind, EventKind::ModelCall(_)))
        );
        assert!(recovered.iter().any(|event| event.sequence > through
            && matches!(&event.kind, EventKind::TurnEnd(data)
                if matches!(data.outcome, TurnOutcome::Completed { .. }))));
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn each_model_step_reads_full_context_for_policy_and_streams_otherwise() {
    for (policy, fail_snapshot) in [(false, false), (true, false), (true, true)] {
        let store = Arc::new(CountContextReads {
            fail_snapshot,
            ..Default::default()
        });
        let mut builder = if policy {
            builder_with_context(
                Arc::new(super::manual_compaction::ShortReply),
                HistoryRenderer::default(),
                Context {
                    threshold: Some(900.),
                    ..Context::default()
                },
            )
        } else {
            let mut builder = AgentBuilder::new(AgentConfig::default());
            defaults::mock_hosts(&mut builder);
            defaults::install(&mut builder);
            builder
        };
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        for input in ["x".repeat(2_000), "next".into(), "third".into()] {
            store.event_queries.lock().unwrap().clear();
            let positions = store.positions.load(Ordering::SeqCst);
            session
                .submit(input, InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let event_queries = store.event_queries.lock().unwrap().clone();
            assert!(
                event_queries.iter().all(|(_, range, limit)| {
                    *range.end() != u64::MAX && limit.is_some_and(|limit| limit <= 256)
                }),
                "policy={policy}; a model step issued an unbounded event read: {event_queries:?}"
            );
            let positions = store.positions.load(Ordering::SeqCst) - positions;
            if policy {
                assert!(
                    positions >= 1,
                    "policy=true; a model step looked up no cut position"
                );
            } else {
                assert_eq!(
                    positions, 0,
                    "policy=false; the streaming path looked up a cut position"
                );
            }
        }
        let history = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            history
                .iter()
                .filter(|event| matches!(event.kind, EventKind::ModelCall(_)))
                .count(),
            3
        );
        if policy {
            let compaction = history
                .iter()
                .rev()
                .find(|event| {
                    matches!(&event.kind,
                EventKind::ContextCompaction(data) if matches!(&data.outcome,
                    ContextCompactionResult::Completed { .. }))
                })
                .unwrap();
            let snapshot = store
                .memory
                .latest_snapshot(
                    &TimelineKey {
                        session_id: session.id().into(),
                        branch_id: "main".into(),
                    },
                    history.last().unwrap().sequence,
                    HistoryRenderer::default().checkpoint_interpreter,
                )
                .await
                .unwrap();
            if fail_snapshot {
                assert!(snapshot.is_none());
            } else {
                let snapshot = snapshot.unwrap();
                assert_eq!(snapshot.event_id, compaction.id);
                let renderer = HistoryRenderer::default();
                let checkpoint = (renderer.decode_checkpoint)(&snapshot, compaction).unwrap();
                assert!(checkpoint.resume.sequence > 1);
                let timeline = Timeline::restore(
                    Ctx::root().unwrap(),
                    TimelineKey {
                        session_id: session.id().into(),
                        branch_id: "main".into(),
                    },
                    vec![],
                    store.clone(),
                )
                .await
                .unwrap();
                store.context_pages.lock().unwrap().clear();
                let (recovered, _) = renderer
                    .rendered_context(&timeline, timeline.sequence())
                    .await
                    .unwrap();
                assert!(recovered.checkpoint.is_some());
                assert_eq!(
                    store
                        .context_pages
                        .lock()
                        .unwrap()
                        .first()
                        .map(|page| page.from),
                    Some(checkpoint.resume.sequence),
                    "the fold begins at the resume event"
                );
                dim_agent_runtime::core::close_timeline(&timeline)
                    .await
                    .unwrap();
            }
            assert_eq!(
                history
                    .iter()
                    .filter(
                        |event| matches!(&event.kind, EventKind::ContextCompaction(data)
                        if matches!(data.outcome, ContextCompactionResult::Completed { .. }))
                    )
                    .count(),
                1
            );
            if let Some(request) = history.iter().rev().find_map(|event| match &event.kind {
                EventKind::ModelCall(data) => Some(&data.request),
                _ => None,
            }) {
                assert_eq!(
                    request.messages[0].as_ref(),
                    &dim_agent_capabilities::history::summary_message("short")
                );
                assert!(
                    !request
                        .messages
                        .contains(&Arc::new(Message::text(Role::User, "x".repeat(2_000))))
                );
            }
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_second_compaction_saves_a_snapshot_that_decodes() {
    let store = Arc::new(CountContextReads::default());
    let mut builder = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(900.),
            ..Context::default()
        },
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    for input in [
        "x".repeat(1_500),
        "next".into(),
        "y".repeat(1_500),
        "last".into(),
    ] {
        session
            .submit(input, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let history = chain_events(&session, "main", ..).await.unwrap();
    let compactions: Vec<_> = history
        .iter()
        .filter(|event| {
            matches!(&event.kind,
                EventKind::ContextCompaction(data) if matches!(data.outcome,
                    ContextCompactionResult::Completed { .. }))
        })
        .collect();
    let first = *compactions.first().expect("a first compaction");
    let second = *compactions.last().expect("a newest compaction");
    assert_ne!(
        first.id, second.id,
        "the newest compaction is not the first"
    );
    let EventKind::ContextCompaction(data) = &second.kind else {
        unreachable!()
    };
    let ContextCompactionResult::Completed { retain_from, .. } = &data.outcome else {
        unreachable!()
    };
    let key = TimelineKey {
        session_id: session.id().into(),
        branch_id: "main".into(),
    };
    let renderer = HistoryRenderer::default();
    let snapshot = store
        .memory
        .latest_snapshot(
            &key,
            history.last().unwrap().sequence,
            renderer.checkpoint_interpreter,
        )
        .await
        .unwrap()
        .expect("a snapshot");
    assert_eq!(
        snapshot.event_id, second.id,
        "anchored at the last compaction"
    );
    assert!(
        (renderer.decode_checkpoint)(&snapshot, second).is_some(),
        "the snapshot decodes against the second compaction; it decodes against the first instead: {}",
        (renderer.decode_checkpoint)(&snapshot, first).is_some()
    );
    let checkpoint = (renderer.decode_checkpoint)(&snapshot, second).unwrap();
    assert_eq!(checkpoint.state.retain_from, *retain_from);
    assert!(checkpoint.resume.sequence >= 1);
    let timeline = Timeline::restore(Ctx::root().unwrap(), key, vec![], store.clone())
        .await
        .unwrap();
    store.context_pages.lock().unwrap().clear();
    let (recovered, restored) = renderer
        .rendered_context(&timeline, timeline.sequence())
        .await
        .unwrap();
    assert!(
        recovered.checkpoint.is_some(),
        "the restore resumes from a checkpoint"
    );
    assert_eq!(
        store
            .context_pages
            .lock()
            .unwrap()
            .first()
            .map(|page| page.from),
        Some(checkpoint.resume.sequence),
        "the fold begins at the resume event"
    );
    let full = project_context_history(
        &dim_agent_capabilities::history::HistoryRenderer::default()
            .replay_context(&timeline, timeline.sequence())
            .await
            .unwrap(),
    )
    .expect("the full replay renders");
    assert_eq!(
        restored
            .iter()
            .map(|entry| entry.message.clone())
            .collect::<Vec<_>>(),
        full.iter()
            .map(|entry| entry.message.clone())
            .collect::<Vec<_>>(),
        "the restored render equals the full replay"
    );
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_is_dispatched_while_either_context_read_is_waiting() {
    for read in [1] {
        let store = Arc::new(CountContextReads::default());
        let mut builder = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context::default(),
        );
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        store.pause_at.store(
            store.attempts.load(Ordering::SeqCst) + read,
            Ordering::SeqCst,
        );
        session
            .submit("read then stop".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        tokio::time::timeout(FLOW_GUARD, store.entered.notified())
            .await
            .unwrap();
        let stopping = session.clone();
        let stop = tokio::spawn(async move {
            stopping
                .stop("main", "stop during context read".into())
                .await
        });
        let mut dispatch = session.dispatch_watch("main").unwrap();
        tokio::time::timeout(FLOW_GUARD, async {
            loop {
                let interrupt = chain_events(&session, "main", ..)
                    .await
                    .unwrap()
                    .iter()
                    .find(|event| matches!(event.kind, EventKind::StopInterrupt(_)))
                    .map(|event| event.sequence);
                if interrupt.is_some_and(|sequence| dispatch.borrow().sequence >= sequence) {
                    break;
                }
                tokio::select! {
                    _ = dispatch.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        })
        .await
        .expect("the cold read must not block stop dispatch");
        store.release.notify_one();
        tokio::time::timeout(FLOW_GUARD, stop)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.kind, EventKind::ModelCall(_)))
        );
        assert!(events.iter().any(|event| matches!(&event.kind, EventKind::TurnEnd(data) if matches!(data.outcome, TurnOutcome::Cancelled { .. }))));
        agent.close().await.unwrap();
    }
}

struct SystemSources(AtomicUsize);
impl LoadPrompt for SystemSources {
    fn load(
        &self,
        target: PromptSourceTarget,
        _: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        let version = self.0.load(Ordering::SeqCst);
        Box::pin(async move {
            Ok(Some(PromptEntry {
                body: format!("{}:{version}", target.source),
                source: target.source,
                scope: target.scope,
                version: version.to_string(),
                delivery: PromptDelivery::System,
                order: 0,
            }))
        })
    }
}

#[tokio::test]
async fn configuration_reference_read_failure_aborts_resume_and_allows_retry() {
    let store = Arc::new(CountContextReads::default());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::mock_hosts(&mut builder);
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(SystemSources(AtomicUsize::new(1))),
        None,
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let request = dim_agent_capabilities::prompt::PromptConfigure {
        reload: vec![PromptSourceTarget {
            source: "alpha".into(),
            scope: PromptScope::Branch {
                timeline: "main".into(),
            },
        }],
        model: Some(ModelSelection {
            provider_id: "provider".into(),
            model_id: "model".into(),
            capability_snapshot: None,
            config: None,
            metadata: None,
        }),
        sources: Vec::new(),
    };
    store.fail_configuration.store(true, Ordering::SeqCst);
    assert_eq!(
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(request)
            .await
            .unwrap(),
        ConfigureOutcome::Adopted
    );
    assert!(
        store.fail_configuration.load(Ordering::SeqCst),
        "live adoption must use its current configuration instead of querying history"
    );
    assert!(session.failure().is_none());
    let id = session.id().to_owned();
    agent.close().await.unwrap();

    let agent = MinimalHost::start(&builder).await.unwrap();
    let failed = match agent.restore_session(id.clone(), Default::default()).await {
        Ok(_) => panic!("a missing configuration read must prevent publication"),
        Err(error) => error,
    };
    assert!(
        failed
            .to_string()
            .contains("injected configuration read failure"),
        "{failed}"
    );
    assert!(!store.fail_configuration.load(Ordering::SeqCst));
    agent.close().await.unwrap();

    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    session
        .submit("after recovery retry".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let history = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ContextConfigured(_)))
            .count(),
        1,
        "failed recovery and retry must preserve the original adoption"
    );
    assert!(history.iter().any(|event|
        matches!(&event.kind, EventKind::Text(data) if data.delta.contains("after recovery retry"))));
    let request = history
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .unwrap();
    assert!(
        serde_json::to_string(&request.system)
            .unwrap()
            .contains("alpha:1")
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_system_adoptions_include_previous_unpublished_updates() {
    let (publication, mut publications) =
        tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
    tokio::spawn(async move {
        while let Some((_, publish, result)) = publications.recv().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
            publish(result);
        }
    });
    let store = Arc::new(CountContextReads {
        publication: Some(publication),
        ..CountContextReads::default()
    });
    let host = Arc::new(SystemSources(AtomicUsize::new(1)));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::mock_hosts(&mut builder);
    defaults::install_with_prompt(&mut builder, host.clone(), None);
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let prompt = session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap();
    prompt
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "provider".into(),
                model_id: "model".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    for version in [1, 2] {
        host.0.store(version, Ordering::SeqCst);
        let request = |source: &str| dim_agent_capabilities::prompt::PromptConfigure {
            reload: vec![PromptSourceTarget {
                source: source.into(),
                scope: PromptScope::Branch {
                    timeline: "main".into(),
                },
            }],
            ..Default::default()
        };
        let (alpha, beta) = tokio::time::timeout(FLOW_GUARD, async {
            tokio::join!(
                prompt.configure(request("alpha")),
                prompt.configure(request("beta"))
            )
        })
        .await
        .expect("publication and dispatch must settle both configure calls");
        assert_eq!(alpha.unwrap(), ConfigureOutcome::Adopted);
        assert_eq!(beta.unwrap(), ConfigureOutcome::Adopted);
        let events = chain_events(&session, "main", ..).await.unwrap();
        let prompts: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::PromptChanged(data) => Some(data),
                _ => None,
            })
            .collect();
        for pair in prompts.windows(2) {
            assert_eq!(
                pair[1].previous.as_ref().unwrap().revision,
                pair[0].revision
            );
        }
        let configurations: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::ContextConfigured(data) => Some(data),
                _ => None,
            })
            .collect();
        for pair in configurations.windows(2) {
            assert_eq!(
                pair[1].previous.as_ref().unwrap().revision,
                pair[0].revision
            );
        }
        let system = match &configurations.last().unwrap().system {
            Some(SystemPrompt::Text(system)) => system,
            other => panic!("system guide missing: {other:?}"),
        };
        assert!(
            system.starts_with(&format!(
                "alpha:{version}\n\nbeta:{version}\n\n# How to read your input"
            )),
            "{system:?}"
        );
        assert!(
            system.ends_with("they do not renew any permission."),
            "{system:?}"
        );
    }
    agent.close().await.unwrap();
}

#[derive(Default)]
struct InterruptGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    once: std::sync::atomic::AtomicBool,
}
struct InterruptGatePlugin {
    gate: Arc<InterruptGate>,
    dispatcher: Key<Dispatcher>,
}
impl InterruptGatePlugin {
    fn new(names: &Names<'_>, gate: Arc<InterruptGate>) -> rutis::Result<Self> {
        Ok(Self {
            gate,
            dispatcher: names.key()?,
        })
    }
}
impl DynPlugin for InterruptGatePlugin {
    fn name(&self) -> &str {
        "test.interrupt-gate"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.dispatcher.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let gate = self.gate.clone();
            dispatcher.listen(
                ctx,
                "test.interrupt-gate".to_owned(),
                vec!["stop/interrupt".to_owned()],
                Arc::new(move |_| {
                    let gate = gate.clone();
                    Box::pin(async move {
                        if !gate.once.swap(true, Ordering::SeqCst) {
                            gate.entered.notify_one();
                            gate.release.notified().await;
                        }
                        Ok(())
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_written_after_an_interrupt_loop_has_not_handled_does_not_run() {
    let store = Arc::new(CountContextReads::default());
    let gate = Arc::new(InterruptGate::default());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(
            Context::default(),
        )))))
        .session_value(Arc::new(CompactionStrategyHost(Some(Arc::new(
            Context::default(),
        )))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        )
        .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let copy = gate.clone();
    builder.require_feature(
        Feature::new("test.interrupt-gate").branch("test.interrupt-gate", move |names| {
            Ok(Box::new(InterruptGatePlugin::new(names, copy.clone())?))
        }),
    );
    defaults::install(&mut builder);
    let agent = MinimalHost::start(&builder).await.unwrap();
    let mut setup = None;
    for _ in 0..50 {
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        store.pause_preparation.store(true, Ordering::SeqCst);
        gate.once.store(false, Ordering::SeqCst);
        session
            .submit(
                "interrupted before preparation".into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        tokio::time::timeout(FLOW_GUARD, store.entered.notified())
            .await
            .unwrap();
        let stopping = session.clone();
        let stop = tokio::spawn(async move { stopping.stop("main", "user stop".into()).await });
        tokio::time::timeout(FLOW_GUARD, gate.entered.notified())
            .await
            .unwrap();
        if session.state("main").unwrap().stopping {
            store.release.notify_waiters();
            gate.release.notify_one();
            let _ = stop.await.unwrap();
            session.close().await.unwrap();
            continue;
        }
        setup = Some((session, stop));
        break;
    }
    let (session, stop) = setup.expect("a Session where the gate held the interrupt from Loop");
    store.release.notify_one();
    let prepare = tokio::time::timeout(FLOW_GUARD, async {
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if let Some(event) = events
                .iter()
                .find(|event| matches!(event.kind, EventKind::ContextPrepare(_)))
            {
                return event.sequence;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    gate.release.notify_one();
    tokio::time::timeout(FLOW_GUARD, stop)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let interrupt = events
        .iter()
        .find(|event| matches!(event.kind, EventKind::StopInterrupt(_)))
        .unwrap()
        .sequence;
    assert!(prepare > interrupt, "the request follows the interrupt");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.kind, EventKind::ModelCall(_))),
        "the late request must not reach the model"
    );
    assert!(events.iter().any(|event| matches!(
        event.kind,
        EventKind::TurnEnd(TurnEndData {
            outcome: TurnOutcome::Cancelled { .. },
            ..
        })
    )));
    agent.close().await.unwrap();
}

struct HeldTextModel(Arc<tokio::sync::Notify>);
impl ModelDriver for HeldTextModel {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let release = self.0.clone();
        Box::pin(async move {
            let head = futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "held".into(),
                }),
                Ok(ModelChunk::Text("hello".into())),
                Ok(ModelChunk::TextEnd),
            ]);
            let tail = futures_util::stream::once(async move {
                release.notified().await;
                Ok(ModelChunk::MessageStop {
                    message_id: "held".into(),
                    reason: ModelStopReason::EndTurn,
                })
            });
            Ok(Box::pin(head.chain(tail)) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progress_keeps_committed_output_until_it_is_published() {
    tokio::time::timeout(FLOW_GUARD, async {
        let (publication, mut publications) =
            tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
        let held = Arc::new(tokio::sync::Notify::new());
        let release_text = Arc::new(tokio::sync::Notify::new());
        let publication_task = {
            let (held, release_text) = (held.clone(), release_text.clone());
            tokio::spawn(async move {
                while let Some((events, publish, result)) = publications.recv().await {
                    if events
                        .iter()
                        .any(|stored| matches!(stored.event.kind, EventKind::Text(_)))
                    {
                        held.notify_one();
                        release_text.notified().await;
                    }
                    publish(result);
                }
            })
        };
        let store = Arc::new(CountContextReads {
            publication: Some(publication),
            ..CountContextReads::default()
        });
        let end = Arc::new(tokio::sync::Notify::new());
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(Arc::new(HeldTextModel(end.clone())))))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        defaults::install(&mut builder);
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let mut progress = support::observe_progress(&session, "main").await;
        session
            .submit("go".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        held.notified().await;
        assert!(
            !chain_events(&session, "main", ..)
                .await
                .unwrap()
                .iter()
                .any(|event| matches!(event.kind, EventKind::Text(_)))
        );
        progress
            .wait_for(|progress| progress.text == "hello")
            .await
            .unwrap();
        release_text.notify_one();
        progress
            .wait_for(|progress| progress.text.is_empty() && progress.request_id.is_some())
            .await
            .unwrap();
        assert!(
            chain_events(&session, "main", ..)
                .await
                .unwrap()
                .iter()
                .any(|event| matches!(&event.kind, EventKind::Text(data) if data.delta == "hello"))
        );
        end.notify_one();
        session.idle("main").await.unwrap();
        progress
            .wait_for(|progress| *progress == ModelProgress::default())
            .await
            .unwrap();
        agent.close().await.unwrap();
        publication_task.abort();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_during_the_context_read_ends_the_request_before_it_is_handed_over() {
    let store = Arc::new(CountContextReads::default());
    let mut builder = builder(Arc::new(EchoModel));
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    store.pause_preparation.store(true, Ordering::SeqCst);
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(FLOW_GUARD, store.entered.notified())
        .await
        .unwrap();
    session
        .submit("STEER-MARKER".into(), InputMode::Steer, "main")
        .await
        .unwrap();
    tokio::time::timeout(FLOW_GUARD, session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let starts: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelStart(data) => Some(data.request_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 2);
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::ModelOutputEnd(ModelOutputEndData {
            request_id,
            outcome: ModelOutputOutcome::Cancelled { reason },
            ..
        }) if *request_id == starts[0]
            && reason == dim_agent_capabilities::agent_loop::steer::REPLACED_BY_STEER)));
    let prepared: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) => Some(data.request_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(prepared, [starts[1].clone()]);
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::Text(data) if data.request_id == starts[1] && data.delta.contains("STEER-MARKER"))));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
            .count(),
        1
    );
    agent.close().await.unwrap();
}

fn is_roster_read(kinds: &[String]) -> bool {
    kinds.len() == 1 && kinds[0] == "branch/create"
}

#[tokio::test]
async fn a_below_threshold_preparation_reads_no_growing_turn_order() {
    let store = Arc::new(CountContextReads::default());
    let mut builder = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(1_000_000.),
            ..Context::default()
        },
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let mut per_turn: Vec<Vec<Vec<String>>> = Vec::new();
    for index in 0..12 {
        let before = store.query_kinds.lock().unwrap().len();
        session
            .submit(format!("turn {index}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let calls = store.query_kinds.lock().unwrap()[before..].to_vec();
        per_turn.push(calls);
    }
    tokio::time::timeout(FLOW_GUARD, async {
        while store
            .query_kinds
            .lock()
            .unwrap()
            .iter()
            .filter(|kinds| is_roster_read(kinds))
            .count()
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the line's roster read happens");
    let roster_reads = store
        .query_kinds
        .lock()
        .unwrap()
        .iter()
        .filter(|kinds| is_roster_read(kinds))
        .count();
    assert_eq!(
        roster_reads, 1,
        "the roster read happens once over the whole test, whatever turn's window holds it"
    );
    let per_turn: Vec<Vec<&Vec<String>>> = per_turn
        .iter()
        .map(|calls| {
            calls
                .iter()
                .filter(|kinds| !is_roster_read(kinds))
                .collect()
        })
        .collect();
    for calls in &per_turn {
        for kinds in calls {
            assert!(
                !kinds.iter().any(|kind| kind == "turn/start"),
                "a below-threshold preparation reads no turn order: {kinds:?}"
            );
        }
    }
    assert!(
        per_turn
            .iter()
            .all(|calls| calls.len() == per_turn[0].len()),
        "the reads of a turn do not grow with the stored history: {per_turn:?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_ancestor_fold_continues_without_duplicate_events_at_a_fixed_cutoff() {
    let store = Arc::new(CountContextReads::default());
    store
        .create_session("fold", &SessionConfig::default())
        .await
        .unwrap();
    let parent = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "fold".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    let mut facts = Vec::new();
    for index in 0..6 {
        let input = parent
            .append(
                EventKind::InputMessage(InputMessageData::text(format!("parent {index}"), None))
                    .into(),
            )
            .unwrap();
        facts.push(input.clone());
        facts.push(
            parent
                .append(
                    EventKind::InputConsumed(InputConsumedData {
                        input_id: input.id.clone(),
                    })
                    .into(),
                )
                .unwrap(),
        );
    }
    let cut = parent.sequence();
    parent
        .append(
            EventKind::BranchCreate(BranchCreateData {
                replace: false,
                creation_key: None,
                at: BranchCreateAt::Create {},
                source: BranchSource::Host {
                    operation_id: "test-branch".into(),
                },
                branch: "child".into(),
                prompt: "child".into(),
                title: None,
            })
            .into(),
        )
        .unwrap();
    let child = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "fold".into(),
            branch_id: "child".into(),
        },
        vec![("main".into(), cut)],
        store.clone(),
    );
    for index in 0..2 {
        let input = child
            .append(
                EventKind::InputMessage(InputMessageData::text(format!("child {index}"), None))
                    .into(),
            )
            .unwrap();
        child
            .append(
                EventKind::InputConsumed(InputConsumedData {
                    input_id: input.id.clone(),
                })
                .into(),
            )
            .unwrap();
    }
    let through = child.sequence();
    let renderer = HistoryRenderer::default();
    let (_, full) = renderer.rendered_context(&child, through).await.unwrap();
    store.context_pages.lock().unwrap().clear();
    let streamed = renderer.rendered_stream(&child, through, 2).await.unwrap();
    assert_eq!(streamed.history, full);
    let pages: Vec<_> = store
        .context_pages
        .lock()
        .unwrap()
        .iter()
        .filter(|page| page.branch == "main" && page.first.is_some())
        .cloned()
        .collect();
    assert!(
        pages.len() > 1,
        "the ancestor prefix is read in more than one page: {pages:?}"
    );
    assert!(
        pages.iter().all(|page| page.offset == 0),
        "an ancestor page starts at an event, not at a growing skip: {pages:?}"
    );
    assert_eq!(
        pages.first().map(|page| page.from),
        facts.first().map(|event| event.sequence),
        "the first ancestor page begins at the branch's first fact: {pages:?}"
    );
    for pair in pages.windows(2) {
        assert!(
            pair[1].first > pair[0].last,
            "continued pages do not return events from the preceding page: {pages:?}"
        );
        assert_eq!(
            pair[1].from, pair[0].from,
            "continuation preserves the read scope"
        );
    }
    dim_agent_runtime::core::close_timeline(&child)
        .await
        .unwrap();
    dim_agent_runtime::core::close_timeline(&parent)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_streamed_context_resumes_at_the_event_its_checkpoint_names() {
    use super::checkpoint_projection::completed;

    let store = Arc::new(CountContextReads::default());
    store
        .create_session("resume", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "resume".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    let append = |kind: EventKind| timeline.append(kind.into()).unwrap();
    let first = append(EventKind::InputMessage(InputMessageData::text(
        "first", None,
    )));
    append(EventKind::InputConsumed(InputConsumedData {
        input_id: first.id.clone(),
    }));
    let cut = append(EventKind::TurnStart(TurnStartData {
        turn_id: "turn-1".into(),
    }));
    let kept = append(EventKind::InputMessage(InputMessageData::text(
        "kept", None,
    )));
    append(EventKind::InputConsumed(InputConsumedData {
        input_id: kept.id.clone(),
    }));
    let through = timeline.sequence();
    let renderer = HistoryRenderer::default();
    let fact = append(completed(&cut.id, "summary", through, vec![]));
    let saved = renderer
        .snapshot(
            &dim_agent_capabilities::history::HistoryRenderer::default()
                .replay_context(&timeline, through)
                .await
                .unwrap(),
            &cut.id,
            &fact,
        )
        .unwrap();
    timeline.save_snapshot(saved).await.unwrap();
    let resume = renderer
        .checkpoint(&timeline, fact.sequence)
        .await
        .unwrap()
        .expect("the checkpoint is usable")
        .resume;
    assert!(resume.sequence > 1, "the resume is inside the branch");

    let (_, full) = renderer
        .rendered_context(&timeline, fact.sequence)
        .await
        .unwrap();
    store.context_pages.lock().unwrap().clear();
    let streamed = renderer
        .rendered_stream(&timeline, fact.sequence, 8)
        .await
        .unwrap();
    assert_eq!(streamed.history, full);
    let pages = store.context_pages.lock().unwrap().clone();
    assert_eq!(
        pages.first().map(|page| page.from),
        Some(resume.sequence),
        "the fold begins at the resume event: {pages:?}"
    );
    assert!(
        pages.iter().all(|page| page.from >= resume.sequence),
        "{pages:?}"
    );
}

#[tokio::test]
async fn a_cut_after_a_compaction_reads_only_its_tail_and_keeps_the_verdict() {
    use super::checkpoint_projection::completed;

    let store = Arc::new(CountContextReads::default());
    store
        .create_session("reads", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "reads".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    let append = |kind: EventKind| timeline.append(kind.into()).unwrap();
    let first = append(EventKind::InputMessage(InputMessageData::text(
        "first", None,
    )));
    append(EventKind::InputConsumed(InputConsumedData {
        input_id: first.id.clone(),
    }));
    append(EventKind::TurnStart(TurnStartData {
        turn_id: "turn-1".into(),
    }));
    append(EventKind::ModelStart(ModelStartData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
    }));
    let early_text = append(EventKind::Text(TextData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        delta: "hello".into(),
    }));
    append(EventKind::ModelOutputEnd(ModelOutputEndData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        outcome: ModelOutputOutcome::Completed {
            finish_reason: FinishReason::EndTurn,
        },
    }));
    append(EventKind::TurnEnd(TurnEndData {
        turn_id: "turn-1".into(),
        outcome: TurnOutcome::Completed {
            reason: "end_turn".into(),
        },
    }));
    let second = append(EventKind::InputMessage(InputMessageData::text(
        "second", None,
    )));
    let consumed = append(EventKind::InputConsumed(InputConsumedData {
        input_id: second.id.clone(),
    }));
    let cut = append(EventKind::TurnStart(TurnStartData {
        turn_id: "turn-2".into(),
    }));
    let compaction = append(completed(&cut.id, "short", cut.sequence, vec![]));
    append(EventKind::ModelStart(ModelStartData {
        turn_id: "turn-2".into(),
        request_id: "request-2".into(),
    }));
    let call = append(EventKind::ToolUseStart(ToolUseStartData {
        turn_id: "turn-2".into(),
        request_id: "request-2".into(),
        call_id: "call-1".into(),
        name: "echo".into(),
    }));
    append(EventKind::ToolUse(ToolUseData {
        turn_id: "turn-2".into(),
        request_id: "request-2".into(),
        call: ToolCall {
            id: "call-1".into(),
            name: "echo".into(),
            input: JsonObject::new(),
        },
    }));
    let closed = append(EventKind::ModelOutputEnd(ModelOutputEndData {
        turn_id: "turn-2".into(),
        request_id: "request-2".into(),
        outcome: ModelOutputOutcome::Completed {
            finish_reason: FinishReason::ToolUse,
        },
    }));
    let result = append(EventKind::ToolResult(ToolResultData {
        turn_id: "turn-2".into(),
        request_id: "request-2".into(),
        call_event_id: Some(call.id.clone()),
        results: vec![ToolCallResult {
            call_id: "call-1".into(),
            result: ToolResult::text("done"),
        }],
    }));
    let end = append(EventKind::TurnEnd(TurnEndData {
        turn_id: "turn-2".into(),
        outcome: TurnOutcome::Completed {
            reason: "end_turn".into(),
        },
    }));

    for at in [
        0,
        early_text.sequence,
        cut.sequence,
        compaction.sequence,
        closed.sequence,
        result.sequence,
        end.sequence,
    ] {
        let expected = dim_agent_capabilities::history::validate_context_boundary(
            &dim_agent_capabilities::history::HistoryRenderer::default()
                .replay_context(&timeline, at)
                .await
                .unwrap(),
        );
        let actual = dim_agent_capabilities::history::validate_context_boundary_at(&timeline, at)
            .await
            .unwrap();
        assert_eq!(actual, expected, "cut {at}");
    }

    store.context_pages.lock().unwrap().clear();
    assert_eq!(
        dim_agent_capabilities::history::validate_context_boundary_at(&timeline, end.sequence)
            .await
            .unwrap(),
        Ok(())
    );
    let pages = store.context_pages.lock().unwrap().clone();
    assert_eq!(
        pages.first().map(|page| (page.branch.as_str(), page.from)),
        Some(("main", cut.sequence)),
        "{pages:?}"
    );
    assert!(
        pages.iter().all(|page| page.from >= cut.sequence),
        "{pages:?}"
    );

    assert_eq!(
        dim_agent_capabilities::history::validate_context_boundary_at(&timeline, consumed.sequence)
            .await
            .unwrap(),
        Ok(())
    );

    let fallback = append(completed(&consumed.id, "second", end.sequence, vec![]));
    store.context_pages.lock().unwrap().clear();
    assert_eq!(
        dim_agent_capabilities::history::validate_context_boundary_at(&timeline, fallback.sequence)
            .await
            .unwrap(),
        Ok(())
    );
    let pages = store.context_pages.lock().unwrap().clone();
    assert_eq!(
        pages.first().map(|page| page.from),
        Some(consumed.sequence),
        "{pages:?}"
    );
    assert_eq!(pages.last().map(|page| page.from), Some(1), "{pages:?}");

    let batch = timeline
        .append_batch(vec![
            EventKind::InputMessage(InputMessageData::text("batch", None)).into(),
            EventKind::InputMessage(InputMessageData::text("batch", None)).into(),
        ])
        .unwrap();
    store.queries.lock().unwrap().clear();
    assert!(matches!(
        dim_agent_capabilities::history::validate_context_boundary_at(&timeline, batch[0].sequence)
            .await,
        Err(AgentError::InvalidInput(message)) if message.contains("inside an atomic batch")
    ));
    assert!(
        store.queries.lock().unwrap().is_empty(),
        "the batch-edge check reads the stored row, not the event"
    );
    assert_eq!(
        dim_agent_capabilities::history::validate_context_boundary_at(&timeline, batch[1].sequence)
            .await
            .unwrap(),
        Ok(()),
        "the batch's last sequence ends it and may be a cut"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_retaining_a_queued_input_cannot_hide_the_open_model_output() {
    use dim_agent_capabilities::history::{resolve_context_boundary_at, validate_history_boundary};
    use dim_agent_capabilities::prompt::testing::hold_first_preparation;

    let release = Arc::new(tokio::sync::Notify::new());
    let builder = builder_with_context(
        Arc::new(HeldTextModel(release.clone())),
        HistoryRenderer::default(),
        Context {
            threshold: Some(2_000.),
            ..Context::default()
        },
    );
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let mut preparation = hold_first_preparation(session.id(), "main");
    session
        .submit("x".repeat(3_000), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(FLOW_GUARD, preparation.arrived())
        .await
        .expect("the first model request is preparing");
    session
        .submit("queued while preparing".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    preparation.release();
    tokio::time::timeout(FLOW_GUARD, async {
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events
                .iter()
                .any(|event| matches!(event.kind, EventKind::Text(_)))
            {
                break;
            }
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            );
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the first response is streaming");
    let target = session
        .submit("queued while streaming".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let through = target.sequence - 1;
    let prefix = chain_events(&session, "main", ..=through).await.unwrap();
    let start = prefix
        .iter()
        .find(|event| matches!(event.kind, EventKind::ModelStart(_)))
        .unwrap()
        .sequence;
    let retained = prefix
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { retain_from, .. },
                ..
            }) => Some(retain_from),
            _ => None,
        })
        .expect("the long first input was compacted");
    assert!(
        prefix
            .iter()
            .any(|event| &event.id == retained && event.sequence > start)
    );
    assert_eq!(
        validate_history_boundary(&prefix, "main").unwrap_err(),
        "branch position is inside an unfinished model output"
    );
    let line = session.line_of("main").unwrap();
    let cut = resolve_context_boundary_at(line.timeline(), through, true)
        .await
        .unwrap()
        .unwrap();
    release.notify_one();
    tokio::time::timeout(FLOW_GUARD, agent.close())
        .await
        .expect("the held model can be cancelled")
        .unwrap();
    assert_eq!(cut, start - 1);
}

async fn reads_timeline() -> (Timeline, Arc<AgentEvent>) {
    let store = Arc::new(CountContextReads::default());
    store
        .create_session("reads", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "reads".into(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    );
    let append = |kind: EventKind| timeline.append(kind.into()).unwrap();
    let first = append(EventKind::InputMessage(InputMessageData::text(
        "first", None,
    )));
    append(EventKind::InputConsumed(InputConsumedData {
        input_id: first.id.clone(),
    }));
    (timeline, first)
}

fn tool_round(timeline: &Timeline) -> Arc<AgentEvent> {
    let append = |kind: EventKind| timeline.append(kind.into()).unwrap();
    append(EventKind::ToolUseStart(ToolUseStartData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        call_id: "call-1".into(),
        name: "echo".into(),
    }));
    append(EventKind::ToolUse(ToolUseData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        call: ToolCall {
            id: "call-1".into(),
            name: "echo".into(),
            input: JsonObject::new(),
        },
    }));
    append(EventKind::ModelOutputEnd(ModelOutputEndData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        outcome: ModelOutputOutcome::Completed {
            finish_reason: FinishReason::ToolUse,
        },
    }));
    append(EventKind::ToolCall(ToolCallData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        calls: vec![ToolCall {
            id: "call-1".into(),
            name: "echo".into(),
            input: JsonObject::new(),
        }],
    }))
}

#[tokio::test]
async fn resolve_context_boundary_at_steps_before_an_output_and_keeps_compactions() {
    use super::checkpoint_projection::completed;

    let text_of = |messages: Vec<Arc<Message>>| {
        messages
            .iter()
            .map(|message| match &message.content {
                MessageContent::Text(text) => text.clone(),
                MessageContent::Parts(parts) => parts
                    .iter()
                    .filter_map(|part| match part {
                        MessagePart::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (timeline, first) = reads_timeline().await;
    let append = |kind: EventKind| timeline.append(kind.into()).unwrap();
    let turn = append(EventKind::TurnStart(TurnStartData {
        turn_id: "turn-1".into(),
    }));
    let early = append(completed(&first.id, "early summary", turn.sequence, vec![]));
    let start = append(EventKind::ModelStart(ModelStartData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
    }));
    let call = tool_round(&timeline);

    let cut = dim_agent_capabilities::history::resolve_context_boundary_at(
        &timeline,
        call.sequence,
        true,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(cut, start.sequence - 1, "the cut steps before the output");
    assert_eq!(
        cut, early.sequence,
        "the cut keeps the compaction that finished before the output"
    );
    let nested = timeline
        .append(
            EventDraft::new(EventKind::ModelStart(ModelStartData {
                turn_id: "turn-1".into(),
                request_id: "nested-request".into(),
            }))
            .with_parent_call_id("call-1"),
        )
        .unwrap();
    assert_eq!(
        dim_agent_capabilities::history::resolve_context_boundary_at(
            &timeline,
            nested.sequence,
            true
        )
        .await
        .unwrap()
        .unwrap(),
        start.sequence - 1,
        "a nested model start is not the output to step back before"
    );
    let (context, history) = dim_agent_capabilities::history::HistoryRenderer::default()
        .rendered_context(&timeline, cut)
        .await
        .unwrap();
    let kept = text_of(dim_agent_capabilities::history::context_messages(
        &context, &history,
    ));
    assert!(kept.contains("early summary"), "{kept}");

    let (timeline, first) = reads_timeline().await;
    let append = |kind: EventKind| timeline.append(kind.into()).unwrap();
    append(EventKind::TurnStart(TurnStartData {
        turn_id: "turn-1".into(),
    }));
    let start = append(EventKind::ModelStart(ModelStartData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
    }));
    let visible = append(EventKind::Text(TextData {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        delta: "visible before the compaction".into(),
    }));
    let late = append(completed(
        &first.id,
        "late summary",
        visible.sequence,
        vec![],
    ));
    let call = tool_round(&timeline);
    let cut = dim_agent_capabilities::history::resolve_context_boundary_at(
        &timeline,
        call.sequence,
        true,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(cut, start.sequence - 1, "the cut steps before the output");
    assert!(
        cut < late.sequence,
        "the compaction written after the output began is left out"
    );
    let (context, history) = dim_agent_capabilities::history::HistoryRenderer::default()
        .rendered_context(&timeline, cut)
        .await
        .unwrap();
    let kept = text_of(dim_agent_capabilities::history::context_messages(
        &context, &history,
    ));
    assert!(!kept.contains("late summary"), "{kept}");
    assert!(!kept.contains("visible before the compaction"), "{kept}");
}

#[tokio::test]
async fn a_malformed_compaction_cut_replays_the_segment_and_keeps_the_verdict() {
    use super::checkpoint_projection::completed;

    let store = Arc::new(CountContextReads::default());
    store
        .create_session("reads", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "reads".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    timeline
        .append(
            EventKind::TurnStart(TurnStartData {
                turn_id: "turn-1".into(),
            })
            .into(),
        )
        .unwrap();
    let open = timeline
        .append(
            EventKind::ModelStart(ModelStartData {
                turn_id: "turn-1".into(),
                request_id: "request".into(),
            })
            .into(),
        )
        .unwrap();
    let later = "later-turn";
    timeline
        .append(completed(later, "short", open.sequence, vec![]).into())
        .unwrap();
    let turn = timeline
        .append(
            EventDraft::new(EventKind::TurnStart(TurnStartData {
                turn_id: "turn-2".into(),
            }))
            .with_id(later),
        )
        .unwrap();

    for at in [open.sequence + 1, turn.sequence] {
        let expected = dim_agent_capabilities::history::validate_context_boundary(
            &dim_agent_capabilities::history::HistoryRenderer::default()
                .replay_context(&timeline, at)
                .await
                .unwrap(),
        );
        assert!(
            expected.is_err(),
            "the full prefix leaves the model output open at {at}"
        );
        assert_eq!(
            dim_agent_capabilities::history::validate_context_boundary_at(&timeline, at)
                .await
                .unwrap(),
            expected,
            "cut {at}"
        );
    }
}

#[derive(Clone, Default)]
pub(super) struct ObservedCounter {
    pub(super) algorithm: Option<&'static str>,
    pub(super) window: Option<f64>,
    pub(super) fixed: Arc<AtomicUsize>,
    pub(super) messages: Arc<AtomicUsize>,
    pub(super) full: Arc<AtomicUsize>,
    fixed_value: Arc<std::sync::Mutex<(u64, Vec<String>)>>,
}
impl ResolveContextModel for ObservedCounter {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        let model = self.clone();
        Box::pin(async move { Ok(Arc::new(model) as Arc<dyn ContextModel>) })
    }
}
impl ContextModel for ObservedCounter {
    fn context_window(&self) -> f64 {
        self.window.unwrap_or(32_768.)
    }
    fn output_tokens(&self) -> f64 {
        64.
    }
    fn threshold_tokens(&self) -> f64 {
        24_000.
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        self.full.fetch_add(1, Ordering::SeqCst);
        serde_json::to_vec(&(request.system.as_ref(), request.tools.as_ref()))
            .unwrap()
            .len() as f64
            + request
                .messages
                .iter()
                .map(|message| serde_json::to_vec(message).unwrap().len() as f64)
                .sum::<f64>()
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        Some(self)
    }
}
impl ContextCounter for ObservedCounter {
    fn algorithm(&self) -> &str {
        self.algorithm.unwrap_or("test/observed-additive/v1")
    }
    fn fixed(
        &self,
        system: Option<&SystemPrompt>,
        tools: Option<&[ToolDefinition]>,
    ) -> ContextContribution {
        self.fixed.fetch_add(1, Ordering::SeqCst);
        let bytes = serde_json::to_vec(&(system, tools)).unwrap().len() as u64;
        *self.fixed_value.lock().unwrap() = (
            bytes,
            tools
                .unwrap_or_default()
                .iter()
                .map(|tool| tool.name.clone())
                .collect(),
        );
        ContextContribution {
            serialized_bytes: bytes,
            images: 0,
        }
    }
    fn message(&self, message: &Message) -> ContextContribution {
        self.messages.fetch_add(1, Ordering::SeqCst);
        ContextContribution {
            serialized_bytes: serde_json::to_vec(message).unwrap().len() as u64,
            images: 0,
        }
    }
    fn estimate(&self, contribution: ContextContribution) -> f64 {
        contribution.serialized_bytes as f64
    }
}

#[tokio::test]
async fn usage_reuses_counted_messages_and_current_registry_tools_without_extra_state_writes() {
    use dim_agent_capabilities::context::preparation::ContextPreparation;
    let counter = Arc::new(ObservedCounter::default());
    let mut profile = builder_with_usage_resolver(counter.clone());
    let store = Arc::new(CountContextReads::default());
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let cell = Arc::new(std::sync::OnceLock::new());
    let capture = cell.clone();
    profile.require_feature(Feature::new("test.raw-timeline").branch(
        "test.raw-timeline",
        move |names| {
            Ok(Box::new(super::manual_compaction::RawTimeline::new(
                names,
                capture.clone(),
            )?))
        },
    ));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["echo".into()]),
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let timeline = cell.get().unwrap();
    timeline
        .append(
            EventKind::ContextConfigured(ContextConfiguredData {
                timeline: "main".into(),
                revision: "fixture".into(),
                previous: None,
                prompt: None,
                settings: Box::new(ModelConfiguration {
                    provider_id: "fixture".into(),
                    model_id: "counter".into(),
                    capability_snapshot: None,
                    tools: None,
                    tool_sources: vec![],
                    config: None,
                    metadata: None,
                }),
                system: None,
                system_source: None,
            })
            .into(),
        )
        .unwrap();
    let preparation = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap();
    assert!(matches!(
        preparation.usage().await,
        Err(dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. })
    ));
    session
        .submit("bootstrap request".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let empty = preparation.usage().await.unwrap();
    let initial_messages = counter.messages.load(Ordering::SeqCst);
    assert_eq!(
        counter.full.load(Ordering::SeqCst),
        0,
        "the initial budget and final validation reuse Usage contributions"
    );
    assert_eq!(
        store.context_pages.lock().unwrap().len(),
        1,
        "the first request shares Loop's projection with policy"
    );

    assert!(
        counter
            .fixed_value
            .lock()
            .unwrap()
            .1
            .iter()
            .any(|name| name == "echo"),
        "implicit tools include the current registry declarations"
    );
    let input = timeline
        .append(
            EventKind::InputMessage(InputMessageData::text(
                "one adopted input",
                Some(InputMode::Append),
            ))
            .into(),
        )
        .unwrap();
    timeline
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: input.id.clone(),
            })
            .into(),
        )
        .unwrap();
    let value = preparation.usage().await.unwrap();
    assert!(value.estimated_input_tokens > empty.estimated_input_tokens);
    assert_eq!(
        counter.messages.load(Ordering::SeqCst),
        initial_messages + 1,
        "a newly adopted message is counted once"
    );
    let calls = (
        counter.fixed.load(Ordering::SeqCst),
        counter.messages.load(Ordering::SeqCst),
        counter.full.load(Ordering::SeqCst),
    );
    let before = chain_events(&session, "main", ..).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            preparation.usage().await.unwrap().estimated_input_tokens,
            value.estimated_input_tokens
        );
    }
    let after = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(after.len(), before.len(), "ready reads do not write state");
    assert_eq!(
        (
            counter.fixed.load(Ordering::SeqCst),
            counter.messages.load(Ordering::SeqCst),
            counter.full.load(Ordering::SeqCst)
        ),
        calls,
        "ready reads reuse both fixed and message contributions"
    );
    assert_eq!(after.iter().filter(|event|matches!(&event.kind,EventKind::Extension(data) if data.key()=="context-usage/recovered")).count(),3,"the initial projection, output settlement and adopted input each save one numeric result");
    assert!(after.iter().all(|event|!matches!(&event.kind,EventKind::Extension(data) if data.key().starts_with("input-queue/")||data.key()=="context-usage/node"||data.key()=="context-usage/request-base")),"no queue snapshots, numeric nodes or request facts");
    let id = session.id().to_owned();
    agent.close().await.unwrap();
    let messages = counter.messages.load(Ordering::SeqCst);
    let agent = MinimalHost::start(&profile).await.unwrap();
    let restored = agent.restore_session(id, Default::default()).await.unwrap();
    let reading = restored
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    let context = HistoryRenderer::default()
        .context(
            restored.line_of("main").unwrap().timeline(),
            reading.through,
        )
        .await
        .unwrap();
    let rendered = project_context_history(&context).unwrap();
    let expected_messages = dim_agent_capabilities::history::context_messages(&context, &rendered);
    assert_eq!(
        reading.estimated_input_tokens,
        counter.fixed_value.lock().unwrap().0 as f64
            + expected_messages
                .iter()
                .map(|message| serde_json::to_vec(message).unwrap().len() as f64)
                .sum::<f64>(),
        "reload uses the adopted guide and current tool controls without recounting the input"
    );
    assert_eq!(
        counter.messages.load(Ordering::SeqCst),
        messages,
        "reload does not recount settled messages"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn resuming_a_replacement_only_context_defers_missing_usage_until_a_request() {
    use dim_agent_capabilities::{context::preparation::ContextPreparation, prompt::Prompt};
    let source = Arc::new(MemoryTimelineStore::default());
    let counter = Arc::new(ObservedCounter::default());
    let mut profile = builder_with_usage_resolver(counter.clone());
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(source.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let id = session.id().to_owned();
    session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    agent.close().await.unwrap();
    let key = TimelineKey {
        session_id: id.clone(),
        branch_id: "main".into(),
    };
    let copied = dim_agent_runtime::testing::store_records(
        source.as_ref(),
        &key,
        1..=source.head(&key).await.unwrap(),
    )
    .await
    .unwrap()
    .into_iter()
    .map(|mut record| {
        if matches!(&record.event.kind, EventKind::Extension(data) if data.domain() == "context-usage")
        {
            let mut event = record.event.as_ref().clone();
            event.kind = EventKind::Extension(
                ExtensionEvent::new("fixture", "omitted-cache", serde_json::json!({})).unwrap(),
            );
            record.event = Arc::new(event);
        }
        record
    })
    .collect();
    let store = Arc::new(CountContextReads::default());
    store
        .create_session(&id, &SessionConfig::default())
        .await
        .unwrap();
    store
        .append(key.clone(), copied, Box::new(|result| result.unwrap()))
        .unwrap();
    let timeline = Timeline::restore(Ctx::root().unwrap(), key.clone(), vec![], store.clone())
        .await
        .unwrap();
    let replacement = summary_message(&"migrated context ".repeat(40));
    timeline.append(EventDraft::from(EventKind::ContextCompaction(ContextCompactionData {
        turn_id: None, request_id: None, command: None, start: None,
        through: timeline.sequence(),
        outcome: ContextCompactionResult::Completed {
            retain_from: "migration-cut".into(), replacement: vec![replacement.clone()],
            strategy: "migration".into(),
            diagnostics: serde_json::from_value(serde_json::json!({
                "reason":"manual","trigger":"manual","estimatedInputTokens":0,
                "entriesReplaced":1,"modelCallCount":0,"durationMs":0,"strategy":{"kind":"migration"}
            })).unwrap(),
            context_baseline: vec![],
            replacement_parts: None,
            pinned_inputs: None,
            digest_entries: None,
        },
    })).with_id("migration-cut")).unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    let before = store.head(&key).await.unwrap();
    counter.messages.store(0, Ordering::SeqCst);
    let mut profile = builder_with_usage_resolver(counter.clone());
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    assert!(matches!(
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await,
        Err(dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. })
    ));
    assert_eq!(
        counter.messages.load(Ordering::SeqCst),
        0,
        "resume must not count the replacement body"
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "resume must not project historical context"
    );
    let added = dim_agent_runtime::testing::store_events(
        &store.memory,
        &key,
        before + 1..=store.head(&key).await.unwrap(),
    )
    .await
    .unwrap();
    assert!(added.iter().all(|event| !matches!(&event.kind, EventKind::Extension(data) if data.domain() == "context-usage")), "resume must not backfill usage records");
    session
        .submit("continue this context".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let usage = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert!(usage.estimated_input_tokens > serde_json::to_vec(&replacement).unwrap().len() as f64);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn usage_upgrades_saved_numbers_or_initializes_once_without_historical_result_backfill() {
    use dim_agent_capabilities::{context::preparation::ContextPreparation, prompt::Prompt};
    use serde_json::{Value, json};
    let source = Arc::new(MemoryTimelineStore::default());
    let counter = Arc::new(ObservedCounter::default());
    let mut profile = builder_with_usage_resolver(counter.clone());
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(source.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let id = session.id().to_owned();
    session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    for text in ["first saved input", "second saved input"] {
        session
            .submit(text.into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let expected = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    agent.close().await.unwrap();
    let key = TimelineKey {
        session_id: id.clone(),
        branch_id: "main".into(),
    };
    let original = dim_agent_runtime::testing::store_records(
        source.as_ref(),
        &key,
        1..=source.head(&key).await.unwrap(),
    )
    .await
    .unwrap();
    let points: Vec<Value> = original
        .iter()
        .filter_map(|record| match &record.event.kind {
            EventKind::Extension(data) if data.key() == "context-usage/recovered" => {
                Some(data.data().clone())
            }
            _ => None,
        })
        .collect();
    let initial_history = project_history(
        &original
            .iter()
            .map(|record| record.event.clone())
            .collect::<Vec<_>>(),
        "main",
    )
    .unwrap();
    let fixed = expected.estimated_input_tokens
        - initial_history
            .iter()
            .map(|entry| serde_json::to_vec(&entry.message).unwrap().len() as f64)
            .sum::<f64>();
    let latest = points.last().unwrap();
    let mut previous = json!({"ordinary":{"serialized_bytes":0,"images":0},"growth":0});
    let mut entries = Vec::new();
    for point in &points {
        let mut totals = point["current"]["totals"].clone();
        if totals.is_null() {
            continue;
        }
        totals.as_object_mut().unwrap().remove("message_count");
        if let Some(ready) = totals
            .pointer_mut("/configuration/counter")
            .and_then(Value::as_object_mut)
        {
            ready.remove("control_identity");
            ready.remove("configured_tools");
        }
        let mut delta = totals.clone();
        for field in ["serialized_bytes", "images"] {
            delta["ordinary"][field] = (totals["ordinary"][field].as_u64().unwrap()
                - previous["ordinary"][field].as_u64().unwrap())
            .into();
        }
        delta["growth"] = (totals["growth"].as_f64().unwrap_or(0.)
            - previous["growth"].as_f64().unwrap_or(0.))
        .into();
        entries.push(json!({"at":point["current"]["at"],"summary":delta}));
        previous = totals;
    }
    for schema in [
        None,
        Some("context-usage/v1"),
        Some("context-usage/v2"),
        Some("context-usage/v3"),
        Some("context-usage/v4"),
    ] {
        let store = Arc::new(CountContextReads::default());
        store
            .create_session(&id, &SessionConfig::default())
            .await
            .unwrap();
        let copied: Vec<_> = original
            .iter()
            .cloned()
            .map(|mut record| {
                if let EventKind::Extension(data) = &record.event.kind
                    && data.domain() == "context-usage"
                {
                    let mut event = record.event.as_ref().clone();
                    event.kind = if schema == Some("context-usage/v4") {
                        let mut saved = data.data().clone();
                        if data.key() == "context-usage/recovered" {
                            saved["schema"] = "context-usage/v4".into();
                        }
                        EventKind::Extension(
                            ExtensionEvent::new(data.domain(), data.name(), saved).unwrap(),
                        )
                    } else {
                        EventKind::Extension(
                            ExtensionEvent::new("fixture", "omitted-cache", json!({})).unwrap(),
                        )
                    };
                    record.event = Arc::new(event);
                }
                record
            })
            .collect();
        store
            .append(key.clone(), copied, Box::new(|result| result.unwrap()))
            .unwrap();
        if let Some(schema) = schema {
            let timeline =
                Timeline::restore(Ctx::root().unwrap(), key.clone(), vec![], store.clone())
                    .await
                    .unwrap();
            let mut saved = latest.clone();
            saved["schema"] = schema.into();
            saved["source_through"] = timeline.sequence().into();
            if schema != "context-usage/v4" {
                let mut entries = entries.clone();
                let mut previous = previous.clone();
                if schema != "context-usage/v3" {
                    for summary in entries
                        .iter_mut()
                        .map(|entry| &mut entry["summary"])
                        .chain(std::iter::once(&mut previous))
                    {
                        summary.as_object_mut().unwrap().remove("growth");
                        summary.as_object_mut().unwrap().remove("last_entry");
                    }
                }
                let node = timeline
                    .append(
                        EventKind::Extension(
                            ExtensionEvent::new(
                                "context-usage",
                                "node",
                                json!({"kind":"leaf","entries":entries}),
                            )
                            .unwrap(),
                        )
                        .into(),
                    )
                    .unwrap();
                saved["state"] = json!({"branches":latest["branches"],"initialized":latest["initialized"],
                    "root":{"id":node.id,"first":entries[0]["at"],"last":entries.last().unwrap()["at"],
                    "height":0,"summary":previous}});
                for field in ["epoch", "branches", "initialized", "current"] {
                    saved.as_object_mut().unwrap().remove(field);
                }
            }
            timeline
                .append(
                    EventKind::Extension(
                        ExtensionEvent::new("context-usage", "recovered", saved).unwrap(),
                    )
                    .into(),
                )
                .unwrap();
            dim_agent_runtime::core::close_timeline(&timeline)
                .await
                .unwrap();
        }
        counter.messages.store(0, Ordering::SeqCst);
        counter.fixed.store(0, Ordering::SeqCst);
        let before = store.head(&key).await.unwrap();
        let mut profile = builder_with_usage_resolver(counter.clone());
        profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&profile).await.unwrap();
        let session = agent
            .restore_session(id.clone(), Default::default())
            .await
            .unwrap();
        let value = session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await;
        if schema.is_none() {
            assert_eq!(
                counter.fixed.load(Ordering::SeqCst),
                0,
                "opening missing statistics must not count old configuration"
            );
            assert!(matches!(
                value,
                Err(
                    dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. }
                )
            ));
            assert_eq!(
                counter.messages.load(Ordering::SeqCst),
                0,
                "opening does not count old messages"
            );
            assert!(
                store.context_pages.lock().unwrap().is_empty(),
                "opening does not project old history"
            );
            let added = dim_agent_runtime::testing::store_events(
                &store.memory,
                &key,
                before + 1..=store.head(&key).await.unwrap(),
            )
            .await
            .unwrap();
            assert!(added.iter().all(|event| !matches!(&event.kind, EventKind::Extension(data) if data.key()=="context-usage/recovered")), "opening does not create numeric history");
            session
                .submit(
                    "initialize statistics for this request".into(),
                    InputMode::Queue,
                    "main",
                )
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let value = session
                .line("main")
                .and_then(|owner| owner.service::<ContextPreparation>())
                .unwrap()
                .usage()
                .await
                .unwrap();
            assert!(value.estimated_input_tokens > expected.estimated_input_tokens);
            let events = chain_events(&session, "main", ..).await.unwrap();
            let history = project_history(&events, "main").unwrap();
            let expected = fixed
                + history
                    .iter()
                    .map(|entry| serde_json::to_vec(&entry.message).unwrap().len() as f64)
                    .sum::<f64>();
            assert_eq!(
                value.estimated_input_tokens, expected,
                "request initialization counts actual effective content"
            );
            agent.close().await.unwrap();
            counter.messages.store(0, Ordering::SeqCst);
            store.context_pages.lock().unwrap().clear();
            let agent = MinimalHost::start(&profile).await.unwrap();
            let session = agent
                .restore_session(id.clone(), Default::default())
                .await
                .unwrap();
            let reloaded = session
                .line("main")
                .and_then(|owner| owner.service::<ContextPreparation>())
                .unwrap()
                .usage()
                .await
                .unwrap();
            assert_eq!(
                reloaded.estimated_input_tokens,
                value.estimated_input_tokens
            );
            assert_eq!(counter.messages.load(Ordering::SeqCst), 0);
            assert!(store.context_pages.lock().unwrap().is_empty());
            agent.close().await.unwrap();
            continue;
        }
        let value = value.unwrap();
        assert_eq!(
            value.estimated_input_tokens, expected.estimated_input_tokens,
            "{schema:?}"
        );
        assert_eq!(counter.messages.load(Ordering::SeqCst), 0, "{schema:?}");
        let added = dim_agent_runtime::testing::store_events(
            &store.memory,
            &key,
            before + 1..=store.head(&key).await.unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            added
                .iter()
                .filter(|event| matches!(&event.kind,
            EventKind::Extension(data) if data.key()=="context-usage/recovered"))
                .count(),
            0,
            "only a missing aggregate writes an initial result: {schema:?}"
        );
        agent.close().await.unwrap();
        counter.messages.store(0, Ordering::SeqCst);
        store.context_pages.lock().unwrap().clear();
        let agent = MinimalHost::start(&profile).await.unwrap();
        let session = agent
            .restore_session(id.clone(), Default::default())
            .await
            .unwrap();
        let value = session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        assert_eq!(
            value.estimated_input_tokens,
            expected.estimated_input_tokens
        );
        assert_eq!(
            counter.messages.load(Ordering::SeqCst),
            0,
            "reload recounted messages: {schema:?}"
        );
        assert!(
            store.context_pages.lock().unwrap().is_empty(),
            "reload projected history: {schema:?}"
        );
        session
            .submit("new input".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let value = session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        assert!(value.estimated_input_tokens > expected.estimated_input_tokens);
        agent.close().await.unwrap();
        let agent = MinimalHost::start(&profile).await.unwrap();
        let session = agent
            .restore_session(id.clone(), Default::default())
            .await
            .unwrap();
        let reloaded = session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        assert_eq!(
            reloaded.estimated_input_tokens, value.estimated_input_tokens,
            "v5 after new input: {schema:?}"
        );
        let cuts = chain_events(&session, "main", ..)
            .await
            .unwrap()
            .iter()
            .filter(|event| matches!(event.kind, EventKind::InputMessage(_)))
            .skip(1)
            .map(|event| event.id.clone())
            .collect::<Vec<_>>();
        agent.close().await.unwrap();
        for cut in cuts {
            let timeline =
                Timeline::restore(Ctx::root().unwrap(), key.clone(), vec![], store.clone())
                    .await
                    .unwrap();
            timeline.append(EventKind::ContextCompaction(ContextCompactionData {
                turn_id: None, request_id: None, command: None, start: None,
                through: timeline.sequence(),
                outcome: ContextCompactionResult::Completed {
                    retain_from: cut, replacement: vec![summary_message("replacement")],
                    strategy: "fixture".into(),
                    diagnostics: serde_json::from_value(json!({
                        "reason":"auto","trigger":"threshold","estimatedInputTokens":1,
                        "entriesReplaced":1,"modelCallCount":1,"durationMs":1,"strategy":{"kind":"fixture"}
                    })).unwrap(),
                    context_baseline: vec![],
            replacement_parts: None,
            pinned_inputs: None,
            digest_entries: None,
                },
            }).into()).unwrap();
            dim_agent_runtime::core::close_timeline(&timeline)
                .await
                .unwrap();
            let agent = MinimalHost::start(&profile).await.unwrap();
            let session = agent
                .restore_session(id.clone(), Default::default())
                .await
                .unwrap();
            assert!(matches!(
                session
                    .line("main")
                    .and_then(|owner| owner.service::<ContextPreparation>())
                    .unwrap()
                    .usage()
                    .await,
                Err(
                    dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. }
                )
            ));
            session
                .submit("after offline compaction".into(), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let usage = session
                .line("main")
                .and_then(|owner| owner.service::<ContextPreparation>())
                .unwrap()
                .usage()
                .await
                .unwrap();
            let context = HistoryRenderer::default()
                .context(session.line_of("main").unwrap().timeline(), usage.through)
                .await
                .unwrap();
            let messages = dim_agent_capabilities::history::context_messages(
                &context,
                &project_context_history(&context).unwrap(),
            );
            assert_eq!(
                usage.estimated_input_tokens,
                fixed
                    + messages
                        .iter()
                        .map(|message| serde_json::to_vec(message).unwrap().len() as f64)
                        .sum::<f64>(),
                "compaction after upgrade must match the actual context: {schema:?}"
            );
            agent.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn child_tool_results_do_not_change_usage_live_after_reload_or_compaction() {
    use dim_agent_capabilities::{context::preparation::ContextPreparation, prompt::Prompt};
    let store = Arc::new(MemoryTimelineStore::default());
    let counter = Arc::new(ObservedCounter::default());
    let mut profile = builder_with_usage_resolver(counter.clone());
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let cell = Arc::new(std::sync::OnceLock::new());
    let capture = cell.clone();
    profile.require_feature(Feature::new("test.raw-timeline").branch(
        "test.raw-timeline",
        move |names| {
            Ok(Box::new(super::manual_compaction::RawTimeline::new(
                names,
                capture.clone(),
            )?))
        },
    ));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let preparation = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap();
    let before = preparation.usage().await.unwrap();
    let counts = counter.messages.load(Ordering::SeqCst);
    let timeline = cell.get().unwrap();
    let call = timeline
        .append(
            EventDraft::new(EventKind::ToolCall(ToolCallData {
                turn_id: "child-turn".into(),
                request_id: "child-request".into(),
                calls: vec![ToolCall {
                    id: "child".into(),
                    name: "echo".into(),
                    input: JsonObject::new(),
                }],
            }))
            .with_parent_call_id("outer"),
        )
        .unwrap();
    let mut result = ToolResult::text("hidden child body".repeat(4096));
    result.context_messages = Some(vec![Message::text(Role::User, "hidden child context")]);
    timeline
        .append(
            EventDraft::new(EventKind::ToolResult(ToolResultData {
                turn_id: "child-turn".into(),
                request_id: "child-request".into(),
                call_event_id: Some(call.id.clone()),
                results: vec![ToolCallResult {
                    call_id: "child".into(),
                    result,
                }],
            }))
            .with_parent_call_id("outer"),
        )
        .unwrap();
    let live = preparation.usage().await.unwrap();
    assert_eq!(live.estimated_input_tokens, before.estimated_input_tokens);
    assert_eq!(
        counter.messages.load(Ordering::SeqCst),
        counts,
        "child content and contextMessages are never counted"
    );
    let id = session.id().to_owned();
    agent.close().await.unwrap();
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .restore_session(id.clone(), Default::default())
        .await
        .unwrap();
    assert_eq!(
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap()
            .estimated_input_tokens,
        before.estimated_input_tokens,
        "non-rendered child results do not invalidate saved usage"
    );
    assert_eq!(
        counter.messages.load(Ordering::SeqCst),
        counts,
        "reload reuses the correct saved total"
    );
    session
        .submit("second".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    let cut = chain_events(&session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter(|event| matches!(event.kind, EventKind::InputMessage(_)))
        .nth(1)
        .unwrap()
        .id
        .clone();
    agent.close().await.unwrap();
    let timeline = Timeline::restore(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: id.clone(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    )
    .await
    .unwrap();
    timeline.append(EventKind::ContextCompaction(ContextCompactionData {
        turn_id: None, request_id: None, command: None, start: None, through: timeline.sequence(),
        outcome: ContextCompactionResult::Completed {
            retain_from: cut, replacement: vec![summary_message("short")], strategy: "fixture".into(),
            diagnostics: serde_json::from_value(serde_json::json!({
                "reason":"auto","trigger":"threshold","estimatedInputTokens":1,
                "entriesReplaced":1,"modelCallCount":1,"durationMs":1,"strategy":{"kind":"fixture"}
            })).unwrap(),
            context_baseline: vec![],
            replacement_parts: None,
            pinned_inputs: None,
            digest_entries: None,
        },
    }).into()).unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    assert!(matches!(
        session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await,
        Err(dim_agent_capabilities::context::preparation::ContextUsageError::NotReady { .. })
    ));
    session
        .submit("after offline compaction".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let usage = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap()
        .usage()
        .await
        .unwrap();
    let context = HistoryRenderer::default()
        .context(session.line_of("main").unwrap().timeline(), usage.through)
        .await
        .unwrap();
    let messages = dim_agent_capabilities::history::context_messages(
        &context,
        &project_context_history(&context).unwrap(),
    );
    assert_eq!(
        usage.estimated_input_tokens,
        counter.fixed_value.lock().unwrap().0 as f64
            + messages
                .iter()
                .map(|message| serde_json::to_vec(message).unwrap().len() as f64)
                .sum::<f64>(),
        "compaction subtracts only actual context contributions"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn legacy_prompt_references_migrate_explicitly_and_preserve_domain_task_state() {
    use dim_agent_capabilities::prompt::migrate_prompt_references;
    let store = Arc::new(CountContextReads::default());
    store
        .create_session("prompt-migration", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "prompt-migration".into(),
        branch_id: "main".into(),
    };
    let timeline = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    timeline
        .append(
            EventKind::BranchStart(BranchStartData {
                parent: None,
                create_event: None,
            })
            .into(),
        )
        .unwrap();
    let scope = PromptScope::Task {
        timeline: "main".into(),
        id: "durable-task".into(),
    };
    timeline
        .append(
            EventKind::ContextScope(ContextScopeData {
                scope: scope.clone(),
                status: ContextScopeStatus::Started,
            })
            .into(),
        )
        .unwrap();
    for version in ["first", "latest"] {
        timeline
            .append(
                EventKind::PromptChanged(PromptChangedData {
                    inputs: Vec::new(),
                    timeline: "main".into(),
                    revision: version.into(),
                    previous: (version == "latest").then(|| PromptReference {
                        timeline: "main".into(),
                        revision: "first".into(),
                    }),
                    reason: if version == "first" {
                        PromptChangeReason::Initialize
                    } else {
                        PromptChangeReason::Refresh
                    },
                    changes: vec![PromptChange::Set {
                        entry: PromptEntry {
                            source: "domain-state".into(),
                            version: version.into(),
                            body: format!("{version} domain state"),
                            scope: scope.clone(),
                            delivery: PromptDelivery::State,
                            order: 0,
                        },
                    }],
                })
                .into(),
            )
            .unwrap();
    }
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::mock_hosts(&mut builder);
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(SystemSources(AtomicUsize::new(0))),
        None,
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let error = match agent
        .restore_session(key.session_id.clone(), Default::default())
        .await
    {
        Ok(_) => panic!("legacy prompt adoption must require migration"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("explicit migration"), "{error}");
    agent.close().await.unwrap();
    let timeline = Arc::new(
        Timeline::restore(Ctx::root().unwrap(), key.clone(), vec![], store.clone())
            .await
            .unwrap(),
    );
    let before = timeline.committed();
    assert!(migrate_prompt_references(timeline.clone()).await.unwrap());
    assert!(!migrate_prompt_references(timeline.clone()).await.unwrap());
    assert_eq!(
        timeline.committed(),
        before + 1,
        "migration writes one existing reference result"
    );
    let saved =
        dim_agent_runtime::testing::store_events(&store.memory, &key, before + 1..=before + 1)
            .await
            .unwrap();
    let EventKind::Extension(saved) = &saved[0].kind else {
        unreachable!()
    };
    let mut legacy = saved.data().clone();
    legacy["schema"] = "prompt-state/v1".into();
    legacy["source_through"] = before.into();
    legacy.as_object_mut().unwrap().remove("changed_through");
    timeline
        .append(
            EventKind::Extension(ExtensionEvent::new("prompt-state", "recovered", legacy).unwrap())
                .into(),
        )
        .unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .restore_session(key.session_id, Default::default())
        .await
        .unwrap();
    let state = session
        .line("main")
        .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
        .unwrap()
        .unwrap();
    assert_eq!(
        state.entries[&("domain-state".into(), scope.clone())].body,
        "latest domain state"
    );
    let child = session
        .branch(
            "main".into(),
            session.sequence("main").unwrap(),
            BranchOptions {
                prompt: "child".into(),
                source: BranchSource::Host {
                    operation_id: "legacy-reference-fork".into(),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        session
            .line(&child)
            .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
            .unwrap()
            .unwrap()
            .entries[&("domain-state".into(), scope)]
            .body,
        "latest domain state",
        "a v1 source cutoff belongs to its ancestor branch, not the child's local sequence"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_asks_for_consumptions_only_for_the_inputs_it_adopts() {
    use dim_agent_capabilities::prompt::Prompt;

    for delivered_before_branch in [false, true] {
        for delivery in [PromptDelivery::System, PromptDelivery::Context] {
            let store = Arc::new(CountContextReads::default());
            let mut profile = builder_with_context(
                Arc::new(EchoModel),
                HistoryRenderer::default(),
                Context::default(),
            );
            profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
            let agent = MinimalHost::start(&profile).await.unwrap();
            let session = agent
                .create_session(SessionConfig::default(), Default::default())
                .await
                .unwrap();
            let id = session.id().to_owned();
            let scope = PromptScope::Branch {
                timeline: "main".into(),
            };
            session
                .line("main")
                .and_then(|owner| owner.service::<Prompt>())
                .unwrap()
                .configure(dim_agent_capabilities::prompt::PromptConfigure {
                    model: Some(ModelSelection {
                        provider_id: "fixture".into(),
                        model_id: "counter".into(),
                        capability_snapshot: None,
                        config: None,
                        metadata: None,
                    }),
                    sources: vec![dim_agent_capabilities::prompt::PromptSourceAdoption {
                        target: PromptSourceTarget {
                            source: "rules".into(),
                            scope: scope.clone(),
                        },
                        entry: Some(PromptEntry {
                            source: "rules".into(),
                            version: "1".into(),
                            body: "inherited".into(),
                            scope: scope.clone(),
                            delivery,
                            order: 0,
                        }),
                        version: None,
                    }],
                    reload: Vec::new(),
                })
                .await
                .unwrap();
            let change = chain_events(&session, "main", ..)
                .await
                .unwrap()
                .into_iter()
                .find_map(|event| match &event.kind {
                    EventKind::PromptChanged(data) => Some(data.clone()),
                    _ => None,
                })
                .expect("main wrote its change");
            assert_eq!(
                change.inputs.is_empty(),
                delivery == PromptDelivery::System,
                "only a block-delivered change names an input"
            );
            if delivered_before_branch {
                session
                    .submit("first".into(), InputMode::Queue, "main")
                    .await
                    .unwrap();
                session.idle("main").await.unwrap();
            }
            let child = session
                .branch(
                    "main".into(),
                    session.sequence("main").unwrap(),
                    BranchOptions {
                        prompt: "child".into(),
                        source: BranchSource::Host {
                            operation_id: "count".into(),
                        },
                        title: None,
                    },
                )
                .await
                .unwrap();
            agent.close().await.unwrap();
            drop(session);

            let child_key = dim_agent_runtime::TimelineKey {
                session_id: id.clone(),
                branch_id: child.clone(),
            };
            let child_head_before = store.head(&child_key).await.unwrap();
            let child_checkpoints_before = dim_agent_runtime::testing::store_events(
                store.as_ref(),
                &child_key,
                1..=child_head_before,
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|event| {
                matches!(
                    &event.kind,
                    EventKind::Extension(ext) if ext.key() == "prompt-state/recovered"
                )
            })
            .count();

            let mut profile = builder_with_context(
                Arc::new(EchoModel),
                HistoryRenderer::default(),
                Context::default(),
            );
            profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
            let agent = MinimalHost::start(&profile).await.unwrap();
            store.property_queries.lock().unwrap().clear();
            let session = agent
                .restore_session(id.clone(), Default::default())
                .await
                .unwrap();
            let rows = store
                .property_queries
                .lock()
                .unwrap()
                .iter()
                .filter(|query| {
                    query.filter.as_ref().is_some_and(|filter| {
                        let mut filters = vec![filter];
                        let mut kinds = Vec::new();
                        while let Some(filter) = filters.pop() {
                            match filter {
                                QueryFilter::In {
                                    value: QueryOperand::Field { path },
                                    values,
                                } if path == "kind" => kinds.extend(
                                    values
                                        .iter()
                                        .filter_map(|value| value.as_str().map(str::to_owned)),
                                ),
                                QueryFilter::And { conditions }
                                | QueryFilter::Or { conditions } => filters.extend(conditions),
                                _ => {}
                            }
                        }
                        kinds == ["prompt-state/recovered"]
                    })
                })
                .count();
            let asked: Vec<Vec<String>> = store
                .property_queries
                .lock()
                .unwrap()
                .iter()
                .filter_map(|query| {
                    let mut filters = vec![query.filter.as_ref()?];
                    let (mut kinds, mut ids) = (Vec::new(), Vec::new());
                    while let Some(filter) = filters.pop() {
                        match filter {
                            QueryFilter::In {
                                value: QueryOperand::Field { path },
                                values,
                            } if path == "kind" => kinds.extend(
                                values
                                    .iter()
                                    .filter_map(|value| value.as_str().map(str::to_owned)),
                            ),
                            QueryFilter::In {
                                value: QueryOperand::Field { path },
                                values,
                            } if path == "data.input_id" => ids.extend(
                                values
                                    .iter()
                                    .filter_map(|value| value.as_str().map(str::to_owned)),
                            ),
                            QueryFilter::And { conditions } | QueryFilter::Or { conditions } => {
                                filters.extend(conditions)
                            }
                            _ => {}
                        }
                    }
                    (kinds == ["input/consumed"]).then_some(ids)
                })
                .collect();
            let has_own_gated_checkpoint = !delivered_before_branch && !change.inputs.is_empty();
            assert_eq!(
                rows,
                if has_own_gated_checkpoint { 2 } else { 3 },
                "checkpoint rows read (delivered_before_branch={delivered_before_branch}, inputs={:?})",
                change.inputs
            );
            let child_snapshot = session
                .line(&child)
                .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
                .unwrap()
                .expect("the child has a prompt state");
            assert_eq!(
                child_snapshot
                    .entries
                    .contains_key(&("rules".into(), scope)),
                delivery == PromptDelivery::System || delivered_before_branch,
                "child adoption matches delivery state (delivered_before_branch={delivered_before_branch}, delivery={delivery:?})"
            );
            if change.inputs.is_empty() {
                assert!(
                    asked.is_empty(),
                    "a System entry asks about no input: {asked:?}"
                );
            } else if has_own_gated_checkpoint {
                assert!(
                    asked.is_empty(),
                    "restoring from the child's own gated v2 checkpoint asks no ancestor consumptions: {asked:?}"
                );
            } else {
                assert!(
                    !asked.is_empty(),
                    "restoring an adopted Context entry from an ancestor checkpoint must check its inputs"
                );
                let mut expected: Vec<String> = change.inputs.clone();
                expected.sort();
                for ids in &asked {
                    let mut sorted = ids.clone();
                    sorted.sort();
                    assert_eq!(
                        sorted, expected,
                        "the query asks for exactly the inherited inputs: {asked:?}"
                    );
                }
            }
            agent.close().await.unwrap();

            let child_head_after = store.head(&child_key).await.unwrap();
            let child_checkpoints_after = dim_agent_runtime::testing::store_events(
                store.as_ref(),
                &child_key,
                1..=child_head_after,
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|event| {
                matches!(
                    &event.kind,
                    EventKind::Extension(ext) if ext.key() == "prompt-state/recovered"
                )
            })
            .count();
            assert_eq!(
                child_checkpoints_after, child_checkpoints_before,
                "restore must not append a duplicate prompt checkpoint on child"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_naming_two_inputs_waits_for_both() {
    use dim_agent_capabilities::prompt::Prompt;

    for hidden in [None, Some(0usize), Some(1usize)] {
        let store = Arc::new(CountContextReads::default());
        let mut profile = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context::default(),
        );
        profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&profile).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let id = session.id().to_owned();
        let scope = PromptScope::Branch {
            timeline: "main".into(),
        };
        let entry = |source: &str, body: &str| PromptEntry {
            source: source.into(),
            version: "1".into(),
            body: body.into(),
            scope: scope.clone(),
            delivery: PromptDelivery::Context,
            order: 0,
        };
        session
            .line("main")
            .and_then(|owner| owner.service::<Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(ModelSelection {
                    provider_id: "fixture".into(),
                    model_id: "counter".into(),
                    capability_snapshot: None,
                    config: None,
                    metadata: None,
                }),
                sources: vec![
                    dim_agent_capabilities::prompt::PromptSourceAdoption {
                        target: PromptSourceTarget {
                            source: "rules-a".into(),
                            scope: scope.clone(),
                        },
                        entry: Some(entry("rules-a", "A")),
                        version: None,
                    },
                    dim_agent_capabilities::prompt::PromptSourceAdoption {
                        target: PromptSourceTarget {
                            source: "rules-b".into(),
                            scope: scope.clone(),
                        },
                        entry: Some(entry("rules-b", "B")),
                        version: None,
                    },
                ],
                reload: Vec::new(),
            })
            .await
            .unwrap();
        let change = chain_events(&session, "main", ..)
            .await
            .unwrap()
            .into_iter()
            .find_map(|event| match &event.kind {
                EventKind::PromptChanged(data) => Some(data.clone()),
                _ => None,
            })
            .expect("main wrote its change");
        assert_eq!(
            change.inputs.len(),
            2,
            "one change names both delivery inputs: {:?}",
            change.inputs
        );
        session
            .submit("first".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let main = chain_events(&session, "main", ..).await.unwrap();
        for input in &change.inputs {
            assert!(
                main.iter().any(|event| matches!(
                    &event.kind,
                    EventKind::InputConsumed(data) if &data.input_id == input
                )),
                "main consumed {input}"
            );
        }
        let cut = session.sequence("main").unwrap();
        let child = session
            .branch(
                "main".into(),
                cut,
                BranchOptions {
                    prompt: "child".into(),
                    source: BranchSource::Host {
                        operation_id: "two".into(),
                    },
                    title: None,
                },
            )
            .await
            .unwrap();
        agent.close().await.unwrap();
        drop(session);

        let mut profile = builder_with_context(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            Context::default(),
        );
        profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
        let agent = MinimalHost::start(&profile).await.unwrap();
        if let Some(at) = hidden {
            *store.hidden_consumptions.lock().unwrap() = vec![change.inputs[at].clone()];
        }
        let session = agent
            .restore_session(id.clone(), Default::default())
            .await
            .unwrap();
        let state = session
            .line(&child)
            .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
            .unwrap()
            .unwrap();
        let sources: Vec<&str> = state
            .entries
            .keys()
            .map(|(source, _)| source.as_str())
            .collect();
        assert_eq!(
            sources.contains(&"rules-a") && sources.contains(&"rules-b"),
            hidden.is_none(),
            "with {hidden:?} consumed the change is {}; state holds {sources:?}",
            if hidden.is_none() {
                "delivered"
            } else {
                "undelivered"
            }
        );
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_reads_a_v1_checkpoints_boundary_from_source_through() {
    use dim_agent_capabilities::prompt::Prompt;

    let store = Arc::new(CountContextReads::default());
    let mut profile = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let id = session.id().to_owned();
    let scope = PromptScope::Branch {
        timeline: "main".into(),
    };
    session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: None,
            sources: vec![dim_agent_capabilities::prompt::PromptSourceAdoption {
                target: PromptSourceTarget {
                    source: "rules".into(),
                    scope: scope.clone(),
                },
                entry: Some(PromptEntry {
                    source: "rules".into(),
                    version: "1".into(),
                    body: "kept".into(),
                    scope: scope.clone(),
                    delivery: PromptDelivery::Context,
                    order: 0,
                }),
                version: None,
            }],
            reload: Vec::new(),
        })
        .await
        .unwrap();
    agent.close().await.unwrap();
    drop(session);

    let key = dim_agent_runtime::TimelineKey {
        session_id: id.clone(),
        branch_id: "main".into(),
    };
    let head = store.head(&key).await.unwrap();
    let events = dim_agent_runtime::testing::store_events(store.as_ref(), &key, 1..=head)
        .await
        .unwrap();
    let mut drafts = Vec::new();
    for event in &events {
        let EventKind::Extension(data) = &event.kind else {
            continue;
        };
        if data.key() != "prompt-state/recovered" {
            continue;
        }
        let mut saved = data.data().clone();
        assert_eq!(
            saved["schema"], "prompt-state/v2",
            "the checkpoint v2 wrote"
        );
        saved["schema"] = "prompt-state/v1".into();
        saved["source_through"] = head.into();
        saved.as_object_mut().unwrap().remove("changed_through");
        drafts.push(EventDraft::new(EventKind::Extension(
            ExtensionEvent::new("prompt-state", "recovered", saved).unwrap(),
        )));
    }
    assert_eq!(drafts.len(), 1, "one v1 checkpoint to seed");
    let timeline = dim_agent_runtime::Timeline::restore(
        rutis::Ctx::root().unwrap(),
        key.clone(),
        Vec::new(),
        store.clone(),
    )
    .await
    .unwrap();
    timeline.append_batch(drafts).unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();

    let mut profile = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .restore_session(id, Default::default())
        .await
        .expect("a v1 checkpoint restores");
    let state = session
        .line("main")
        .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
        .unwrap()
        .unwrap();
    assert!(
        state.entries.values().any(|entry| entry.body == "kept"),
        "the entry the checkpoint carries survives the restore"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_line_starts_before_an_undelivered_removal_under_a_later_system_change() {
    let store = Arc::new(CountContextReads::default());
    let mut profile = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let id = session.id().to_owned();
    agent.close().await.unwrap();
    drop(session);

    let key = dim_agent_runtime::TimelineKey {
        session_id: id.clone(),
        branch_id: "main".into(),
    };
    let scope = PromptScope::Branch {
        timeline: "main".into(),
    };
    let timeline = dim_agent_runtime::Timeline::restore(
        rutis::Ctx::root().unwrap(),
        key.clone(),
        Vec::new(),
        store.clone(),
    )
    .await
    .unwrap();
    let adopted = timeline
        .append_batch(vec![
            EventDraft::new(EventKind::InputMessage(InputMessageData::text(
                "first",
                Some(InputMode::Append),
            )))
            .with_id("i1"),
            EventDraft::new(EventKind::PromptChanged(PromptChangedData {
                timeline: "main".into(),
                revision: "r1".into(),
                previous: None,
                reason: PromptChangeReason::Refresh,
                changes: vec![PromptChange::Set {
                    entry: PromptEntry {
                        source: "rules".into(),
                        version: "1".into(),
                        body: "kept".into(),
                        scope: scope.clone(),
                        delivery: PromptDelivery::Context,
                        order: 0,
                    },
                }],
                inputs: vec!["i1".into()],
            })),
        ])
        .unwrap();
    let adopted = adopted.last().expect("the adoption").sequence;
    timeline
        .append(
            EventKind::TurnStart(TurnStartData {
                turn_id: "t1".into(),
            })
            .into(),
        )
        .unwrap();
    timeline
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: "i1".into(),
            })
            .into(),
        )
        .unwrap();
    let first = timeline
        .append(
            EventKind::Extension(
                ExtensionEvent::new(
                    "prompt-state",
                    "recovered",
                    serde_json::to_value(RecoveredSeed {
                        schema: "prompt-state/v2".into(),
                        changed_through: Some(dim_agent_types::TimelinePosition {
                            branch_id: "main".into(),
                            sequence: adopted,
                        }),
                        state: RecoverySeed {
                            entries: vec![EntryReferenceSeed {
                                source: "rules".into(),
                                scope: scope.clone(),
                                event_id: dim_agent_runtime::testing::store_events(
                                    store.as_ref(),
                                    &key,
                                    adopted..=adopted,
                                )
                                .await
                                .unwrap()
                                .first()
                                .map(|event| event.id.clone())
                                .expect("the adoption event"),
                                element_index: 0,
                            }],
                            revision: Some(PromptReference {
                                timeline: "main".into(),
                                revision: "r1".into(),
                            }),
                            system_revision: None,
                        },
                    })
                    .unwrap(),
                )
                .unwrap(),
            )
            .into(),
        )
        .unwrap()
        .sequence;
    timeline
        .append_batch(vec![
            EventDraft::new(EventKind::InputMessage(InputMessageData::text(
                "retire",
                Some(InputMode::Append),
            )))
            .with_id("i2"),
            EventDraft::new(EventKind::PromptChanged(PromptChangedData {
                timeline: "main".into(),
                revision: "r2".into(),
                previous: None,
                reason: PromptChangeReason::Refresh,
                changes: vec![PromptChange::Revoke {
                    source: "rules".into(),
                    scope: scope.clone(),
                }],
                inputs: vec!["i2".into()],
            })),
        ])
        .unwrap();
    let system = timeline
        .append(
            EventKind::PromptChanged(PromptChangedData {
                timeline: "main".into(),
                revision: "r3".into(),
                previous: None,
                reason: PromptChangeReason::Refresh,
                changes: vec![PromptChange::Set {
                    entry: PromptEntry {
                        source: "dim/base".into(),
                        version: "2".into(),
                        body: "system text".into(),
                        scope: scope.clone(),
                        delivery: PromptDelivery::System,
                        order: 0,
                    },
                }],
                inputs: Vec::new(),
            })
            .into(),
        )
        .unwrap()
        .sequence;
    timeline
        .append(
            EventKind::Extension(
                ExtensionEvent::new(
                    "prompt-state",
                    "recovered",
                    serde_json::to_value(RecoveredSeed {
                        schema: "prompt-state/v2".into(),
                        changed_through: Some(dim_agent_types::TimelinePosition {
                            branch_id: "main".into(),
                            sequence: system,
                        }),
                        state: RecoverySeed {
                            entries: Vec::new(),
                            revision: Some(PromptReference {
                                timeline: "main".into(),
                                revision: "r3".into(),
                            }),
                            system_revision: Some(PromptReference {
                                timeline: "main".into(),
                                revision: "r3".into(),
                            }),
                        },
                    })
                    .unwrap(),
                )
                .unwrap(),
            )
            .into(),
        )
        .unwrap();
    let head = timeline.committed();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();

    let mut profile = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let child = session
        .branch(
            "main".into(),
            head,
            BranchOptions {
                prompt: "child".into(),
                source: BranchSource::Host {
                    operation_id: "p2".into(),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    let state = session
        .line(&child)
        .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
        .unwrap()
        .unwrap();
    assert!(
        state.entries.values().any(|entry| entry.body == "kept"),
        "the rule the removal never delivered is still live: {:?}",
        state
            .entries
            .values()
            .map(|entry| (&entry.source, &entry.body))
            .collect::<Vec<_>>()
    );
    assert!(
        state
            .entries
            .values()
            .any(|entry| entry.body == "system text"),
        "the System entry after the removal applies where it is found"
    );
    let _ = first;
    agent.close().await.unwrap();
}

#[derive(serde::Serialize)]
struct RecoveredSeed {
    schema: String,
    changed_through: Option<dim_agent_types::TimelinePosition>,
    state: RecoverySeed,
}

#[derive(serde::Serialize)]
struct RecoverySeed {
    entries: Vec<EntryReferenceSeed>,
    revision: Option<PromptReference>,
    system_revision: Option<PromptReference>,
}

#[derive(serde::Serialize)]
struct EntryReferenceSeed {
    source: String,
    scope: PromptScope,
    event_id: String,
    element_index: u64,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_inherited_suffix_keeps_each_consumption_query_bounded() {
    const REFRESHES: u32 = 1_200;

    let store = Arc::new(CountContextReads::default());
    let mut profile = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let id = session.id().to_owned();
    agent.close().await.unwrap();
    drop(session);

    let key = dim_agent_runtime::TimelineKey {
        session_id: id.clone(),
        branch_id: "main".into(),
    };
    let scope = PromptScope::Branch {
        timeline: "main".into(),
    };
    let timeline = dim_agent_runtime::Timeline::restore(
        rutis::Ctx::root().unwrap(),
        key.clone(),
        Vec::new(),
        store.clone(),
    )
    .await
    .unwrap();
    timeline
        .append(
            EventKind::TurnStart(TurnStartData {
                turn_id: "t1".into(),
            })
            .into(),
        )
        .unwrap();
    for n in 0..REFRESHES {
        let first = format!("a{n}");
        let second = format!("b{n}");
        timeline
            .append_batch(vec![
                EventDraft::new(EventKind::InputMessage(InputMessageData::text(
                    "turn",
                    Some(InputMode::Append),
                )))
                .with_id(first.clone()),
                EventDraft::new(EventKind::InputMessage(InputMessageData::text(
                    "turn",
                    Some(InputMode::Append),
                )))
                .with_id(second.clone()),
                EventDraft::new(EventKind::PromptChanged(PromptChangedData {
                    timeline: "main".into(),
                    revision: format!("r{n}"),
                    previous: None,
                    reason: PromptChangeReason::Refresh,
                    changes: vec![PromptChange::Set {
                        entry: PromptEntry {
                            source: "rules".into(),
                            version: format!("{n}"),
                            body: format!("value {n}"),
                            scope: scope.clone(),
                            delivery: PromptDelivery::Context,
                            order: 0,
                        },
                    }],
                    inputs: vec![first.clone(), second.clone()],
                })),
                EventDraft::new(EventKind::InputConsumed(InputConsumedData {
                    input_id: first,
                })),
                EventDraft::new(EventKind::InputConsumed(InputConsumedData {
                    input_id: second,
                })),
            ])
            .unwrap();
    }
    timeline
        .append_batch(vec![
            EventDraft::new(EventKind::InputMessage(InputMessageData::text(
                "turn",
                Some(InputMode::Append),
            )))
            .with_id("pending-a"),
            EventDraft::new(EventKind::InputMessage(InputMessageData::text(
                "turn",
                Some(InputMode::Append),
            )))
            .with_id("pending-b"),
            EventDraft::new(EventKind::PromptChanged(PromptChangedData {
                timeline: "main".into(),
                revision: "pending".into(),
                previous: None,
                reason: PromptChangeReason::Refresh,
                changes: vec![PromptChange::Set {
                    entry: PromptEntry {
                        source: "rules".into(),
                        version: "pending".into(),
                        body: "value pending".into(),
                        scope: scope.clone(),
                        delivery: PromptDelivery::Context,
                        order: 0,
                    },
                }],
                inputs: vec!["pending-a".into(), "pending-b".into()],
            })),
        ])
        .unwrap();
    let head = timeline.committed();
    dim_agent_capabilities::prompt::migrate_prompt_references(Arc::new(timeline.clone()))
        .await
        .unwrap();
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    let before = store.property_queries.lock().unwrap().len();

    let mut profile = builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context::default(),
    );
    profile.startup_timeout(std::time::Duration::from_secs(120));
    profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .restore_session(id, Default::default())
        .await
        .expect("the restore succeeds");
    let child = session
        .branch(
            "main".into(),
            head,
            BranchOptions {
                prompt: "child".into(),
                source: BranchSource::Host {
                    operation_id: "long".into(),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    let state = session
        .line(&child)
        .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
        .unwrap()
        .unwrap();
    let bodies: Vec<&str> = state
        .entries
        .values()
        .map(|entry| entry.body.as_str())
        .collect();
    assert_eq!(
        bodies,
        vec![format!("value {}", REFRESHES - 1).as_str()],
        "the state carries the last delivered refresh, not the pending one"
    );
    let widths: Vec<usize> = {
        let property_queries = store.property_queries.lock().unwrap();
        let mut widths = Vec::new();
        for query in property_queries[before..].iter() {
            let mut filters: Vec<_> = query.filter.iter().collect();
            while let Some(filter) = filters.pop() {
                match filter {
                    QueryFilter::In {
                        value: QueryOperand::Field { path },
                        values,
                    } if path == "data.input_id" => widths.push(values.len()),
                    QueryFilter::And { conditions } | QueryFilter::Or { conditions } => {
                        filters.extend(conditions)
                    }
                    _ => {}
                }
            }
        }
        widths
    };
    assert!(!widths.is_empty(), "a consumption query was issued");
    for width in widths {
        assert!(
            width <= 128,
            "a consumption query names at most 128 ids: {width}"
        );
    }
    agent.close().await.unwrap();
}

#[derive(Default)]
struct PreparingAcrossReload {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    invocations: AtomicUsize,
}
impl PrepareContext for PreparingAcrossReload {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            assert!(
                !cancel.is_cancelled(),
                "ModelProvider restart must not cancel Preparation"
            );
            Ok(request)
        })
    }
}
impl ModelDriver for PreparingAcrossReload {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        EchoModel.invoke(request, connection, cancel)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_only_reload_hands_off_a_running_preparation_at_its_recovery_cut() {
    for window in ["before-cut", "after-cut", "query-failure"] {
        tokio::time::timeout(FLOW_GUARD, async {
            let (publication, mut publications) =
                tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
            let call_written = Arc::new(tokio::sync::Notify::new());
            let release_call = Arc::new(tokio::sync::Notify::new());
            let publication_task = {
                let written = call_written.clone();
                let release = release_call.clone();
                tokio::spawn(async move {
                    while let Some((events, publish, result)) = publications.recv().await {
                        if window == "before-cut"
                            && events
                                .iter()
                                .any(|e| matches!(e.event.kind, EventKind::ModelCall(_)))
                        {
                            written.notify_one();
                            release.notified().await;
                        }
                        publish(result);
                    }
                })
            };
            let store = Arc::new(CountContextReads {
                publication: Some(publication),
                ..Default::default()
            });
            let host = Arc::new(PreparingAcrossReload::default());
            let mut builder = builder_with_prepare(
                host.clone(),
                HistoryRenderer::default(),
                Context::default(),
                host.clone(),
            );
            builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
            let agent = MinimalHost::start(&builder).await.unwrap();
            let session = agent
                .create_session(SessionConfig::default(), Default::default())
                .await
                .unwrap();
            let parts = session.branch_diagnostics("main").unwrap().plugins;
            let provider = parts.iter().find(|p| p.name == "ModelProvider").unwrap();
            let provider_view = agent.root().view(provider.id).unwrap();
            let loop_generation = parts.iter().find(|p| p.name == "Loop").unwrap().generation;
            let preparation_generation = parts
                .iter()
                .find(|p| p.name == "ContextPreparation")
                .unwrap()
                .generation;
            session
                .submit("preparation survives".into(), InputMode::Queue, "main")
                .await
                .unwrap();
            host.entered.notified().await;
            let (cut_tx, mut cuts) = tokio::sync::mpsc::unbounded_channel();
            let (release_query, held_query) = tokio::sync::oneshot::channel();
            *store.model_recovery.lock().unwrap() = Some((cut_tx, held_query));
            if window == "before-cut" {
                host.release.notify_one();
                call_written.notified().await;
            }
            let restarting = provider_view.clone();
            let restart = tokio::spawn(async move { restarting.restart().await });
            let cut = cuts.recv().await.unwrap();
            if window != "before-cut" {
                host.release.notify_one();
            }
            let call = loop {
                let key = TimelineKey {
                    session_id: session.id().into(),
                    branch_id: "main".into(),
                };
                let head = store.memory.head(&key).await.unwrap();
                let events = if head == 0 {
                    vec![]
                } else {
                    dim_agent_runtime::testing::store_events(&store.memory, &key, 1..=head)
                        .await
                        .unwrap()
                };
                if let Some(call) = events
                    .into_iter()
                    .find(|e| matches!(e.kind, EventKind::ModelCall(_)))
                {
                    break call;
                }
                tokio::task::yield_now().await;
            };
            assert_eq!(call.sequence <= cut, window == "before-cut");
            let preparation = session
                .branch_diagnostics("main")
                .unwrap()
                .plugins
                .into_iter()
                .find(|p| p.name == "ContextPreparation")
                .unwrap();
            assert_eq!(preparation.generation, preparation_generation);
            assert_eq!(
                session
                    .branch_diagnostics("main")
                    .unwrap()
                    .plugins
                    .iter()
                    .find(|p| p.name == "Loop")
                    .unwrap()
                    .generation,
                loop_generation
            );
            if window == "query-failure" {
                release_query
                    .send(Err(AgentError::Storage(
                        "model recovery query failed".into(),
                    )))
                    .unwrap();
                assert!(restart.await.unwrap().is_err());
                assert_eq!(host.invocations.load(Ordering::SeqCst), 0);
                assert!(
                    session
                        .branch_diagnostics("main")
                        .unwrap()
                        .plugins
                        .iter()
                        .any(|p| p.name == "ModelProvider"
                            && p.state == rutis::host::FiberState::Failed)
                );
                provider_view.restart().await.unwrap();
            } else {
                release_query.send(Ok(())).unwrap();
                restart.await.unwrap().unwrap();
            }
            release_call.notify_one();
            loop {
                match session.idle("main").await {
                    Err(AgentError::Reloading(_)) => tokio::task::yield_now().await,
                    result => {
                        result.unwrap();
                        break;
                    }
                }
            }
            let events = chain_events(&session, "main", ..).await.unwrap();
            let EventKind::ModelCall(call_data) = &call.kind else {
                unreachable!()
            };
            let ends: Vec<_> = events
                .iter()
                .filter_map(|e| match &e.kind {
                    EventKind::ModelOutputEnd(d)
                        if d.turn_id == call_data.turn_id
                            && d.request_id == call_data.request_id =>
                    {
                        Some(d)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                ends.len(),
                1,
                "{window}: one terminal for the handed-off request"
            );
            assert_eq!(
                host.invocations.load(Ordering::SeqCst),
                usize::from(window == "after-cut")
            );
            assert_eq!(
                matches!(ends[0].outcome, ModelOutputOutcome::Completed { .. }),
                window == "after-cut"
            );
            agent.close().await.unwrap();
            publication_task.abort();
            assert!(publication_task.await.unwrap_err().is_cancelled());
        })
        .await
        .unwrap_or_else(|_| panic!("ModelProvider-only {window} handoff timed out"));
    }
}

struct SchemaSource {
    sets: std::sync::Mutex<Vec<Arc<dim_agent_capabilities::tool_registry::ToolSourceSet>>>,
    emitter: Option<(Ctx, rutis::host::InstanceId)>,
}
impl PublicService for SchemaSource {}
impl SchemaSource {
    fn shared() -> Arc<Self> {
        Arc::new(Self {
            sets: std::sync::Mutex::default(),
            emitter: None,
        })
    }
    fn offered(&self, sets: Vec<Arc<dim_agent_capabilities::tool_registry::ToolSourceSet>>) {
        let (ctx, session) = self
            .emitter
            .as_ref()
            .expect("offered after the source started");
        *self.sets.lock().unwrap() = sets;
        ctx.emit(dim_agent_capabilities::tool_registry::ToolProviderChanged {
            name: dim_agent_capabilities::tool_registry::tool_provider_changes(*session),
        })
        .unwrap();
    }
}
impl dim_agent_capabilities::tool_registry::ToolProvider for SchemaSource {
    fn sets(&self) -> Vec<Arc<dim_agent_capabilities::tool_registry::ToolSourceSet>> {
        self.sets.lock().unwrap().clone()
    }
}

struct SchemaHandler;
impl dim_agent_capabilities::tool_registry::ToolHandler for SchemaHandler {
    fn execute(
        &self,
        _: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async { Ok(ToolResult::text("ok")) })
    }
}

fn schema_set(
    version: &str,
    schema: serde_json::Value,
) -> Arc<dim_agent_capabilities::tool_registry::ToolSourceSet> {
    Arc::new(dim_agent_capabilities::tool_registry::ToolSourceSet {
        key: "schema".into(),
        version: version.into(),
        tools: vec![Arc::new(
            dim_agent_capabilities::tool_registry::ToolContribution {
                definition: dim_agent_capabilities::tool_registry::definition(
                    "report",
                    "Report a result.",
                    schema,
                ),
                handler: Arc::new(SchemaHandler),
            },
        )],
    })
}

struct SchemaPlugin {
    session: rutis::host::InstanceId,
    key: Key<SchemaSource>,
    tools: Key<dim_agent_capabilities::tool_registry::ToolRegistry>,
    source: Arc<SchemaSource>,
}
impl DynPlugin for SchemaPlugin {
    fn name(&self) -> &str {
        "SchemaSource"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tools.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tools = ctx.require_at(&self.tools)?;
            let source = Arc::new(SchemaSource {
                sets: std::sync::Mutex::new(std::mem::take(&mut *self.source.sets.lock().unwrap())),
                emitter: Some((ctx.clone(), self.session)),
            });
            ctx.provide_at(self.key.clone(), source.clone())?;
            dim_agent_capabilities::tool_registry::ToolRegistry::register_source(
                &tools, ctx, "schema", source,
            )?;
            Ok(Effect::Done)
        })
    }
}

fn add_schema_source(builder: &mut AgentBuilder, source: Arc<SchemaSource>) {
    names::register::<SchemaSource>(builder.catalog_mut(), Some(SESSION_GROUP));
    builder.require_feature(
        Feature::new("SchemaSource").session("SchemaSource", move |names| {
            Ok(Box::new(SchemaPlugin {
                session: names.instance(SESSION_GROUP)?,
                key: names.key()?,
                tools: names.key()?,
                source: source.clone(),
            }))
        }),
    );
}

#[tokio::test]
async fn usage_reuses_a_warm_request_and_prices_a_changed_tool_schema() {
    use dim_agent_capabilities::context::preparation::ContextPreparation;
    use dim_agent_capabilities::tool_registry::ToolSourcesView;
    let counter = Arc::new(ObservedCounter::default());
    let source = SchemaSource::shared();
    source
        .sets
        .lock()
        .unwrap()
        .push(schema_set("1", serde_json::json!({"type": "object"})));
    let mut profile = builder_with_usage_resolver(counter.clone());
    add_schema_source(&mut profile, source.clone());
    let cell = Arc::new(std::sync::OnceLock::new());
    let capture = cell.clone();
    profile.require_feature(Feature::new("test.raw-timeline").branch(
        "test.raw-timeline",
        move |names| {
            Ok(Box::new(super::manual_compaction::RawTimeline::new(
                names,
                capture.clone(),
            )?))
        },
    ));
    let agent = MinimalHost::start(&profile).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let timeline = cell.get().unwrap();
    timeline
        .append(
            EventKind::ContextConfigured(ContextConfiguredData {
                timeline: "main".into(),
                revision: "fixture".into(),
                previous: None,
                prompt: None,
                settings: Box::new(ModelConfiguration {
                    provider_id: "fixture".into(),
                    model_id: "counter".into(),
                    capability_snapshot: None,
                    tools: None,
                    tool_sources: vec![],
                    config: None,
                    metadata: None,
                }),
                system: None,
                system_source: None,
            })
            .into(),
        )
        .unwrap();
    let preparation = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .unwrap();
    session
        .submit("bootstrap request".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let first = preparation.usage().await.unwrap();
    let counted = counter.fixed.load(Ordering::SeqCst);
    let bytes = counter.fixed_value.lock().unwrap().0;
    assert!(
        counter
            .fixed_value
            .lock()
            .unwrap()
            .1
            .iter()
            .any(|name| name == "report"),
        "the request declares the source tool"
    );
    for _ in 0..2 {
        assert_eq!(
            preparation.usage().await.unwrap().estimated_input_tokens,
            first.estimated_input_tokens
        );
    }
    assert_eq!(counter.fixed.load(Ordering::SeqCst), counted);
    assert_eq!(counter.fixed_value.lock().unwrap().0, bytes);
    session
        .session_service::<SchemaSource>()
        .unwrap()
        .offered(vec![schema_set(
            "2",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "limit": {"type": "integer"},
                    "flags": {"type": "array", "items": {"type": "string"}},
                }
            }),
        )]);
    let view = session.session_service::<ToolSourcesView>().unwrap();
    tokio::time::timeout(FLOW_GUARD, async {
        loop {
            if view
                .get()
                .0
                .get("schema")
                .and_then(|status| status.adopted.as_deref())
                == Some("2")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("source v2 visible");
    session
        .submit("second".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let after = preparation.usage().await.unwrap();
    assert!(
        after.estimated_input_tokens > first.estimated_input_tokens,
        "the schema change is priced by the next request"
    );
    let changed = counter.fixed_value.lock().unwrap().0;
    assert!(
        changed > bytes,
        "the fixed contribution counts the new schema"
    );
    let priced = counter.fixed.load(Ordering::SeqCst);
    assert!(priced > counted, "the changed schema is counted again");
    let settled = preparation.usage().await.unwrap();
    assert_eq!(settled.estimated_input_tokens, after.estimated_input_tokens);
    assert_eq!(counter.fixed.load(Ordering::SeqCst), priced);
    agent.close().await.unwrap();
}

struct ScriptedToolTurns {
    steps: Vec<Option<String>>,
    next: AtomicUsize,
}

impl ScriptedToolTurns {
    fn new(steps: Vec<Option<String>>) -> Self {
        Self {
            steps,
            next: AtomicUsize::new(0),
        }
    }
}

impl ModelDriver for ScriptedToolTurns {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: dim_agent_capabilities::host::ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let index = self.next.fetch_add(1, Ordering::SeqCst);
        let step = self.steps.get(index).cloned().flatten();
        Box::pin(async move {
            let message_id = format!("msg-{index}");
            let chunks = match step {
                Some(text) => {
                    let call_id = format!("call-{index}");
                    vec![
                        Ok(ModelChunk::MessageStart {
                            message_id: message_id.clone(),
                        }),
                        Ok(ModelChunk::ToolStart {
                            id: call_id.clone(),
                            name: "echo".into(),
                        }),
                        Ok(ModelChunk::ToolUse(ToolCall {
                            id: call_id,
                            name: "echo".into(),
                            input: serde_json::from_value(serde_json::json!({ "text": text }))
                                .unwrap(),
                        })),
                        Ok(ModelChunk::MessageStop {
                            message_id,
                            reason: ModelStopReason::ToolUse,
                        }),
                    ]
                }
                None => vec![
                    Ok(ModelChunk::MessageStart {
                        message_id: message_id.clone(),
                    }),
                    Ok(ModelChunk::Text(format!("done-{index}"))),
                    Ok(ModelChunk::MessageStop {
                        message_id,
                        reason: ModelStopReason::EndTurn,
                    }),
                ],
            };
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

#[tokio::test]
async fn multi_step_turn_folds_incrementally_and_releases_projection_on_idle() {
    let store = Arc::new(CountContextReads::default());
    let model = Arc::new(ScriptedToolTurns::new(vec![
        Some("turn1-step1".into()),
        Some("turn1-step2".into()),
        None,
        Some("turn2-step1".into()),
        None,
    ]));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(model)))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();

    store.context_pages.lock().unwrap().clear();
    session
        .submit("first turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let turn1_pages = store.context_pages.lock().unwrap().clone();

    store.context_pages.lock().unwrap().clear();
    session
        .submit("second turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let turn2_pages = store.context_pages.lock().unwrap().clone();

    let history = chain_events(&session, "main", ..).await.unwrap();
    let prepares: Vec<_> = history
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(prepares.len(), 5, "3 steps in turn 1 and 2 steps in turn 2");

    assert_eq!(
        turn1_pages.len(),
        3,
        "turn 1 reads one page per step: {turn1_pages:?}"
    );
    assert_eq!(
        turn1_pages[0].from, 1,
        "turn 1 step 1 folds from sequence 1"
    );
    assert_eq!(
        turn1_pages[1].from,
        prepares[0].through + 1,
        "turn 1 step 2 folds incrementally after step 1"
    );
    assert_eq!(
        turn1_pages[2].from,
        prepares[1].through + 1,
        "turn 1 step 3 folds incrementally after step 2"
    );

    assert_eq!(
        turn2_pages.len(),
        2,
        "turn 2 reads one page per step: {turn2_pages:?}"
    );
    assert_eq!(
        turn2_pages[0].from, 1,
        "turn 2 step 1 starts with a full fold because idle released the previous turn's fold"
    );
    assert_eq!(
        turn2_pages[1].from,
        prepares[3].through + 1,
        "turn 2 step 2 folds incrementally after turn 2 step 1"
    );

    let timeline = Timeline::restore(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: session.id().into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    )
    .await
    .unwrap();
    let renderer = HistoryRenderer::default();
    for prepare in &prepares {
        let (context, full) = renderer
            .rendered_context(&timeline, prepare.through)
            .await
            .unwrap();
        let expected = dim_agent_capabilities::history::context_messages(&context, &full);
        assert_eq!(
            prepare.request.messages, expected,
            "incremental request matches full rendered_context at through={}",
            prepare.through
        );
    }
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    agent.close().await.unwrap();
}

#[tokio::test]
async fn incremental_fold_matches_full_stream_across_child_branches_compaction_and_fallback() {
    use super::checkpoint_projection::completed;
    use dim_agent_capabilities::history::validate_context_boundary_at;

    let store = Arc::new(CountContextReads::default());
    store
        .create_session("incremental", &SessionConfig::default())
        .await
        .unwrap();
    let parent = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "incremental".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    parent
        .append(
            EventKind::ContextConfigured(ContextConfiguredData {
                timeline: "main".into(),
                revision: "cfg-1".into(),
                previous: None,
                prompt: None,
                settings: Box::new(ModelConfiguration {
                    provider_id: "mock".into(),
                    model_id: "mock-1".into(),
                    capability_snapshot: None,
                    tools: None,
                    tool_sources: vec![],
                    config: None,
                    metadata: None,
                }),
                system: None,
                system_source: None,
            })
            .into(),
        )
        .unwrap();
    parent
        .append(
            EventKind::PromptChanged(PromptChangedData {
                timeline: "main".into(),
                revision: "rev-1".into(),
                previous: None,
                reason: PromptChangeReason::Initialize,
                changes: vec![PromptChange::Set {
                    entry: PromptEntry {
                        source: "guide".into(),
                        version: "1".into(),
                        body: "system text".into(),
                        scope: PromptScope::Branch {
                            timeline: "main".into(),
                        },
                        delivery: PromptDelivery::System,
                        order: 0,
                    },
                }],
                inputs: vec![],
            })
            .into(),
        )
        .unwrap();
    let keyed = parent
        .append(
            EventKind::InputMessage(InputMessageData {
                blocks: vec![InputBlock::Raw {
                    text: "state v1".into(),
                    key: Some("k1".into()),
                    retire: false,
                }],
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: "parent prompt".into(),
                    }],
                }),
                mode: Some(InputMode::Queue),
                web_search: Some(true),
                submission_id: None,
                handover: None,
                references: Vec::new(),
            })
            .into(),
        )
        .unwrap();
    parent
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: keyed.id.clone(),
            })
            .into(),
        )
        .unwrap();
    parent
        .append(
            EventKind::ModelStart(ModelStartData {
                turn_id: "t0".into(),
                request_id: "r0".into(),
            })
            .into(),
        )
        .unwrap();
    parent
        .append(
            EventKind::Text(TextData {
                turn_id: "t0".into(),
                request_id: "r0".into(),
                delta: "parent reply".into(),
            })
            .into(),
        )
        .unwrap();
    parent
        .append(
            EventKind::ModelOutputEnd(ModelOutputEndData {
                turn_id: "t0".into(),
                request_id: "r0".into(),
                outcome: ModelOutputOutcome::Completed {
                    finish_reason: FinishReason::EndTurn,
                },
            })
            .into(),
        )
        .unwrap();
    let delayed = parent
        .append(
            EventKind::InputMessage(InputMessageData::text(
                "delayed from parent",
                Some(InputMode::Append),
            ))
            .into(),
        )
        .unwrap();
    let cut = parent.sequence();

    parent
        .append(
            EventKind::BranchCreate(BranchCreateData {
                replace: false,
                creation_key: None,
                at: BranchCreateAt::Create {},
                source: BranchSource::Host {
                    operation_id: "test-branch".into(),
                },
                branch: "child".into(),
                prompt: "child".into(),
                title: None,
            })
            .into(),
        )
        .unwrap();

    let child = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "incremental".into(),
            branch_id: "child".into(),
        },
        vec![("main".into(), cut)],
        store.clone(),
    );
    let renderer = HistoryRenderer::default();

    child
        .append(
            EventKind::BranchStart(BranchStartData {
                parent: Some("main".into()),
                create_event: Some(cut),
            })
            .into(),
        )
        .unwrap();
    let t0 = child.sequence();
    let fold0 = renderer
        .rendered_stream_incremental(&child, t0, 2, None)
        .await
        .unwrap();
    assert_eq!(
        fold0.context(),
        &renderer.rendered_stream(&child, t0, 2).await.unwrap()
    );
    let inherited = child
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: delayed.id.clone(),
            })
            .into(),
        )
        .unwrap();
    let update = child
        .append(
            EventKind::InputMessage(InputMessageData {
                blocks: vec![
                    InputBlock::Raw {
                        text: "state v2".into(),
                        key: Some("k1".into()),
                        retire: false,
                    },
                    InputBlock::Raw {
                        text: "retire k1".into(),
                        key: Some("k1".into()),
                        retire: true,
                    },
                ],
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: "child prompt".into(),
                    }],
                }),
                mode: Some(InputMode::Queue),
                web_search: None,
                submission_id: None,
                handover: None,
                references: Vec::new(),
            })
            .into(),
        )
        .unwrap();
    child
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: update.id.clone(),
            })
            .into(),
        )
        .unwrap();
    let turn_open = child
        .append(
            EventKind::TurnStart(TurnStartData {
                turn_id: "t1".into(),
            })
            .into(),
        )
        .unwrap();
    let model_start = child
        .append(
            EventKind::ModelStart(ModelStartData {
                turn_id: "t1".into(),
                request_id: "r1".into(),
            })
            .into(),
        )
        .unwrap();
    child
        .append(
            EventKind::ToolUseStart(ToolUseStartData {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                call_id: "c1".into(),
                name: "echo".into(),
            })
            .into(),
        )
        .unwrap();
    child
        .append(
            EventKind::ToolUse(ToolUseData {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                call: ToolCall {
                    id: "c1".into(),
                    name: "echo".into(),
                    input: serde_json::from_value(serde_json::json!({ "text": "hi" })).unwrap(),
                },
            })
            .into(),
        )
        .unwrap();
    let model_end = child
        .append(
            EventKind::ModelOutputEnd(ModelOutputEndData {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                outcome: ModelOutputOutcome::Completed {
                    finish_reason: FinishReason::ToolUse,
                },
            })
            .into(),
        )
        .unwrap();
    child
        .append(
            EventKind::ToolResult(ToolResultData {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                call_event_id: Some("call-evt-1".into()),
                results: vec![ToolCallResult {
                    call_id: "c1".into(),
                    result: ToolResult::text("hi"),
                }],
            })
            .into(),
        )
        .unwrap();
    let t1 = child.sequence();
    for at in [model_start.sequence, model_end.sequence] {
        let expected = dim_agent_capabilities::history::validate_context_boundary(
            &renderer.replay_context(&child, at).await.unwrap(),
        );
        assert!(expected.is_err());
        assert_eq!(
            validate_context_boundary_at(&child, at).await.unwrap(),
            expected
        );
    }
    assert_eq!(
        validate_context_boundary_at(&child, t1).await.unwrap(),
        Ok(())
    );

    store.context_pages.lock().unwrap().clear();
    let fold1 = renderer
        .rendered_stream_incremental(&child, t1, 2, Some(fold0))
        .await
        .unwrap();
    assert!(
        fold1
            .context()
            .history
            .iter()
            .any(|entry| entry.event_id == inherited.id)
    );
    let pages1 = store.context_pages.lock().unwrap().clone();
    assert!(!pages1.is_empty());
    assert!(
        pages1
            .iter()
            .all(|page| page.branch == "child" && page.from == t0 + 1),
        "child incremental extension must not re-read ancestor branch: {pages1:?}"
    );
    assert_eq!(
        fold1.context(),
        &renderer.rendered_stream(&child, t1, 2).await.unwrap()
    );

    store.context_pages.lock().unwrap().clear();
    let fold1_same = renderer
        .rendered_stream_incremental(&child, t1, 2, Some(fold1.clone()))
        .await
        .unwrap();
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "extending to the same through performs no store reads"
    );
    assert_eq!(fold1_same.context(), fold1.context());

    child
        .append(
            EventKind::ToolStart(ToolStartData {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                call_event_id: "call-evt-1".into(),
                call_id: "c1".into(),
            })
            .into(),
        )
        .unwrap();
    let t2 = child.sequence();
    let fold2 = renderer
        .rendered_stream_incremental(&child, t2, 2, Some(fold1_same))
        .await
        .unwrap();
    assert_eq!(
        fold2.context(),
        &renderer.rendered_stream(&child, t2, 2).await.unwrap()
    );

    let compaction = child
        .append(completed(&turn_open.id, "compacted", t2, vec![]).into())
        .unwrap();
    let saved = renderer
        .snapshot(
            &renderer.replay_context(&child, t2).await.unwrap(),
            &turn_open.id,
            &compaction,
        )
        .unwrap();
    child.save_snapshot(saved).await.unwrap();
    let t3 = child.sequence();
    let fold3 = renderer
        .rendered_stream_incremental(&child, t3, 2, Some(fold2))
        .await
        .unwrap();
    assert_eq!(
        fold3.context(),
        &renderer.rendered_stream(&child, t3, 2).await.unwrap()
    );
    assert!(fold3.context().compaction.is_some());
    assert!(fold3.context().compaction_cut.is_some());
    assert!(
        !fold3
            .context()
            .history
            .iter()
            .any(|entry| entry.event_id == inherited.id)
    );
    assert_eq!(
        validate_context_boundary_at(&child, t3).await.unwrap(),
        Ok(())
    );

    let post = child
        .append(EventKind::InputMessage(InputMessageData::text("after compaction", None)).into())
        .unwrap();
    child
        .append(
            EventKind::InputConsumed(InputConsumedData {
                input_id: post.id.clone(),
            })
            .into(),
        )
        .unwrap();
    let t4 = child.sequence();
    store.context_pages.lock().unwrap().clear();
    let fold4 = renderer
        .rendered_stream_incremental(&child, t4, 2, Some(fold3))
        .await
        .unwrap();
    let pages4 = store.context_pages.lock().unwrap().clone();
    assert!(
        !pages4.is_empty()
            && pages4
                .iter()
                .all(|page| page.branch == "child" && page.from == t3 + 1),
        "post-compaction extension reads only events after the compaction: {pages4:?}"
    );
    assert_eq!(
        fold4.context(),
        &renderer.rendered_stream(&child, t4, 2).await.unwrap()
    );

    let regressed = renderer
        .rendered_stream_incremental(&child, t1, 2, Some(fold4.clone()))
        .await
        .unwrap();
    assert_eq!(
        regressed.context(),
        &renderer.rendered_stream(&child, t1, 2).await.unwrap()
    );

    let other_branch = renderer
        .rendered_stream_incremental(&parent, cut, 2, Some(fold4))
        .await
        .unwrap();
    assert_eq!(
        other_branch.context(),
        &renderer.rendered_stream(&parent, cut, 2).await.unwrap()
    );

    dim_agent_runtime::core::close_timeline(&child)
        .await
        .unwrap();
    dim_agent_runtime::core::close_timeline(&parent)
        .await
        .unwrap();
}

#[tokio::test]
async fn multi_step_turn_invalidates_incremental_fold_after_automatic_compaction() {
    let store = Arc::new(CountContextReads::default());
    let model = Arc::new(ScriptedToolTurns::new(vec![
        Some("x".repeat(1_200)),
        Some("after-compaction".into()),
        None,
    ]));
    let mut builder = builder_with_context(
        model,
        HistoryRenderer::default(),
        Context {
            threshold: Some(900.),
            ..Context::default()
        },
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();

    session
        .submit("start".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let history = chain_events(&session, "main", ..).await.unwrap();
    assert!(
        history.iter().any(|event| matches!(
            &event.kind,
            EventKind::ContextCompaction(data)
                if matches!(data.outcome, ContextCompactionResult::Completed { .. })
        )),
        "automatic compaction ran during the multi-step turn"
    );
    let calls: Vec<_> = history
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 3, "all three model steps completed");
    let last_call = calls.last().unwrap();
    assert_eq!(
        last_call.request.messages[0].as_ref(),
        &summary_message("short"),
        "post-compaction step reflects compacted prefix instead of stale fold"
    );
    assert!(
        !last_call
            .request
            .messages
            .iter()
            .any(|msg| format!("{msg:?}").contains(&"x".repeat(1_200))),
        "pre-compaction payload is excluded after compaction"
    );

    let last_prepare = history
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) => Some(data),
            _ => None,
        })
        .unwrap();
    let timeline = Timeline::restore(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: session.id().into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    )
    .await
    .unwrap();
    let (context, full) = HistoryRenderer::default()
        .rendered_context(&timeline, last_prepare.through)
        .await
        .unwrap();
    let expected = dim_agent_capabilities::history::context_messages(&context, &full);
    assert_eq!(last_prepare.request.messages, expected);
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_root_binding_restart_recovers_a_pending_update_in_the_same_registry() {
    use dim_agent_capabilities::{
        host_config::{UpdateError, get, update},
        prompt::testing::hold_host_restore,
        tool_registry::ToolRegistry,
    };
    tokio::time::timeout(FLOW_GUARD, async {
        let (publication, mut events) =
            tokio::sync::mpsc::unbounded_channel::<DeferredPublication>();
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let (release, resume) = tokio::sync::oneshot::channel();
        let publisher = tokio::spawn(async move {
            let mut hold = Some((entered, resume));
            while let Some((batch, publish, result)) = events.recv().await {
                if batch
                    .iter()
                    .any(|stored| stored.event.kind.key() == "host-config/updated")
                    && let Some((entered, resume)) = hold.take()
                {
                    entered.send(()).unwrap();
                    resume.await.unwrap();
                }
                publish(result);
            }
        });
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::install(&mut builder);
        defaults::mock_hosts(&mut builder);
        builder.timeline_store(TimelineStoreBinding::new(Arc::new(CountContextReads {
            publication: Some(publication),
            ..Default::default()
        })));
        let host = MinimalHost::start(&builder).await.unwrap();
        let session = host
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let registry = || session.session_service::<ToolRegistry>().unwrap();
        let initial_registry = registry();
        let initial = get(&session).unwrap();
        let first = update(
            &session,
            initial.clone(),
            0,
            dim_agent_capabilities::host_config::Patch {
                tools: Some(vec!["echo".into()]),
                ..Default::default()
            },
        );
        tokio::pin!(first);
        assert!(futures_util::poll!(&mut first).is_pending());
        waiting.await.unwrap();
        let mut held = hold_host_restore(session.id(), "main");
        let during = async {
            while get(&session).is_ok() {
                tokio::task::yield_now().await;
            }
            release.send(()).unwrap();
            assert!(matches!(first.await, Err(UpdateError::Runtime(_))));
            held.arrived().await;
            assert!(Arc::ptr_eq(&initial_registry, &registry()));
            assert!(matches!(get(&session), Err(AgentError::Reloading(_))));
            let refused = update(
                &session,
                initial,
                0,
                dim_agent_capabilities::host_config::Patch {
                    tools: Some(vec![]),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(refused, Err(UpdateError::Runtime(_))));
            held.release();
        };
        let (restart, ()) = tokio::join!(host.loader().restart("ToolExecution"), during);
        restart.unwrap();
        let restored = loop {
            if let Ok(state) = get(&session) {
                break state;
            }
            tokio::task::yield_now().await;
        };
        assert!(Arc::ptr_eq(&initial_registry, &registry()));
        let version = restored.version;
        assert!(version > 0);
        assert_eq!(restored.settings.tools.as_ref().unwrap(), &["echo"]);
        let next = update(
            &session,
            restored,
            version,
            dim_agent_capabilities::host_config::Patch {
                tools: Some(vec![]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(next.version > version);
        assert_eq!(get(&session).unwrap().version, next.version);
        let history = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            history
                .iter()
                .filter(|event| event.kind.key() == "host-config/updated")
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            [version, next.version]
        );
        host.close().await.unwrap();
        publisher.abort();
    })
    .await
    .expect("root binding reload and the next update must complete");
}
