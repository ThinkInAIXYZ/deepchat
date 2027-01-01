use super::*;
use dim_agent_capabilities::history::summary_message;
use dim_agent_runtime::testing::chain_events;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Overshoot {
    planned: f64,
    summaries: Vec<&'static str>,
    skip_continuation: bool,
    next: AtomicUsize,
    cuts: std::sync::Mutex<Vec<String>>,
    diagnostics: StrategyDiagnostics,
}
impl Overshoot {
    fn new(planned: f64, summaries: Vec<&'static str>) -> Arc<Self> {
        Self::build(planned, summaries, false)
    }
    fn skipping(planned: f64, summaries: Vec<&'static str>) -> Arc<Self> {
        Self::build(planned, summaries, true)
    }
    fn build(planned: f64, summaries: Vec<&'static str>, skip_continuation: bool) -> Arc<Self> {
        Arc::new(Self {
            planned,
            summaries,
            skip_continuation,
            next: AtomicUsize::new(0),
            cuts: Default::default(),
            diagnostics: StrategyDiagnostics {
                model_call_count: 1,
                model_usage: None,
                record: CompactionStrategyRecord {
                    kind: "test".into(),
                    details: JsonObject::new(),
                },
            },
        })
    }
    fn cuts(&self) -> Vec<String> {
        self.cuts.lock().unwrap().clone()
    }
}
impl CompactionStrategy for Overshoot {
    fn name(&self) -> &str {
        "test"
    }
    fn replacement_size(&self, _: &dyn ContextModel, _: f64) -> f64 {
        self.planned
    }
    fn compact(
        &self,
        input: CompactionInput,
        _: CancellationToken,
    ) -> HostFuture<'_, StrategyOutcome> {
        Box::pin(async move {
            if self.skip_continuation && input.prior.is_some() {
                return Ok(StrategyOutcome::Skipped {
                    reason: "continuation_not_needed".into(),
                    diagnostics: self.diagnostics.clone(),
                });
            }
            let Some(cut) = input.cut().cloned() else {
                return Ok(StrategyOutcome::Skipped {
                    reason: "nothing_to_compact".into(),
                    diagnostics: self.diagnostics.clone(),
                });
            };
            self.cuts.lock().unwrap().push(cut.retain_from.clone());
            let next = self.next.fetch_add(1, Ordering::SeqCst);
            Ok(StrategyOutcome::Completed {
                retain_from: cut.retain_from,
                replacement: vec![summary_message(
                    self.summaries.get(next).copied().unwrap_or("short"),
                )],
                diagnostics: self.diagnostics.clone(),
            })
        })
    }
}

fn facts() -> Context {
    Context {
        window: 10_240.,
        output: 4_096.,
        threshold: Some(50_000.),
        ..Context::default()
    }
}

async fn replanned_session(
    driver: Arc<dyn ModelDriver>,
    strategy: Arc<Overshoot>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    replanned_session_with(facts(), driver, strategy).await
}

async fn replanned_session_with(
    facts: Context,
    driver: Arc<dyn ModelDriver>,
    strategy: Arc<Overshoot>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(driver)))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(facts)))))
        .session_value(Arc::new(CompactionStrategyHost(Some(strategy))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(ModelSelection {
                provider_id: "mock".into(),
                model_id: "echo".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
        }),
    );
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    (agent, session)
}

async fn turns(session: &dim_agent_runtime::Session, turns: usize, chars: usize) {
    for _ in 0..turns {
        session
            .submit("x".repeat(chars), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
}

async fn compact_now(session: &dim_agent_runtime::Session) -> (u64, Vec<Arc<AgentEvent>>) {
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::agent_loop::AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(session, "main", ..).await.unwrap();
            if events.iter().any(|event| {
                matches!(&event.kind, EventKind::ContextCompaction(data)
                    if data.command == Some(command))
            }) {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the manual compaction");
    (command, events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_candidates_keep_their_size_and_report_the_failed_condition() {
    for (chars, summary, window, expected) in [
        (20, 500, 4096., "does not reduce input"),
        (6000, 4500, 4096., "does not fit the model window"),
    ] {
        let summary: &str = Box::leak("s".repeat(summary).into_boxed_str());
        let strategy = Overshoot::new(1., vec![summary; 4]);
        let (agent, session) = replanned_session_with(
            Context {
                window,
                output: 64.,
                threshold: Some(f64::MAX),
                ..Context::default()
            },
            Arc::new(EchoModel),
            strategy.clone(),
        )
        .await;
        turns(&session, 2, chars).await;
        let calls_before = strategy.cuts().len();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let before = dim_agent_capabilities::history::HistoryRenderer::default()
            .context(
                session.line_of("main").unwrap().timeline(),
                events.last().unwrap().sequence,
            )
            .await
            .unwrap();
        let history = project_context_history(&before).unwrap();
        let messages = dim_agent_capabilities::history::context_messages(&before, &history);
        for _ in 0..2 {
            let (command, events) = compact_now(&session).await;
            let (error, diagnostics) = events
                .iter()
                .find_map(|event| match &event.kind {
                    EventKind::ContextCompaction(ContextCompactionData {
                        command: Some(id),
                        outcome: ContextCompactionResult::Failed { error, diagnostics },
                        ..
                    }) if *id == command => Some((error, diagnostics.as_ref().unwrap())),
                    _ => None,
                })
                .expect("the rejected candidate has a failed fact and diagnostics");
            assert!(error.contains(expected), "{error}");
            let after = diagnostics
                .estimated_output_tokens
                .expect("the candidate size");
            if expected == "does not reduce input" {
                assert!(after >= diagnostics.estimated_input_tokens);
            } else {
                assert!(after < diagnostics.estimated_input_tokens);
                assert!(after >= window);
            }
            assert_eq!(diagnostics.entries_replaced, 0);
            assert_eq!(diagnostics.model_call_count, 1);
            let context = dim_agent_capabilities::history::HistoryRenderer::default()
                .context(
                    session.line_of("main").unwrap().timeline(),
                    events.last().unwrap().sequence,
                )
                .await
                .unwrap();
            let history = project_context_history(&context).unwrap();
            assert_eq!(
                dim_agent_capabilities::history::context_messages(&context, &history),
                messages
            );
        }
        assert_eq!(
            strategy.cuts().len(),
            calls_before + 2,
            "manual attempts still invoke the strategy"
        );
        agent.close().await.unwrap();
    }
}

fn completed(
    events: &[Arc<AgentEvent>],
    command: u64,
) -> (CompactionDiagnosticsRecord, Vec<Message>) {
    let data = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) if data.command == Some(command) => Some(data),
            _ => None,
        })
        .expect("the compaction result");
    match &data.outcome {
        ContextCompactionResult::Completed {
            replacement,
            diagnostics,
            ..
        } => ((**diagnostics).clone(), replacement.clone()),
        outcome => panic!("expected a completion, got {outcome:?}"),
    }
}

fn order(events: &[Arc<AgentEvent>], id: &str) -> usize {
    events
        .iter()
        .position(|event| event.id == id)
        .unwrap_or_else(|| panic!("{id} is an event of the branch"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_over_its_plan_moves_the_cut() {
    let strategy = Overshoot::new(400., vec![Box::leak("d".repeat(2_100).into_boxed_str())]);
    let (agent, session) = replanned_session(Arc::new(EchoModel), strategy.clone()).await;
    turns(&session, 8, 300).await;
    let (command, events) = compact_now(&session).await;
    let (diagnostics, _) = completed(&events, command);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
            .count(),
        1,
        "one start for the one compaction"
    );
    let cuts = strategy.cuts();
    assert_eq!(cuts.len(), 2, "the strategy runs a second pass");
    assert!(
        order(&events, &cuts[1]) > order(&events, &cuts[0]),
        "the re-plan takes a later cut: {cuts:?}"
    );
    assert_eq!(diagnostics.model_call_count, 2, "both passes are counted");
    assert_eq!(diagnostics.insufficient_space, None, "within the bound");
    let after = diagnostics.estimated_output_tokens.expect("the after size");
    assert!(after <= 0.5 * 6_144., "{after}");
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_summary_that_overshoots_completes_marked() {
    let strategy = Overshoot::new(
        400.,
        vec![
            Box::leak("d".repeat(2_100).into_boxed_str()),
            Box::leak("e".repeat(3_300).into_boxed_str()),
        ],
    );
    let (agent, session) = replanned_session(Arc::new(EchoModel), strategy.clone()).await;
    turns(&session, 9, 300).await;
    let (command, events) = compact_now(&session).await;
    let (diagnostics, _) = completed(&events, command);
    assert_eq!(strategy.cuts().len(), 2, "there is no third pass");
    let mark = diagnostics
        .insufficient_space
        .expect("the result is still over the bound");
    assert_eq!(mark.parts[0].part, InsufficientSpacePartName::Summary);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_modest_second_overshoot_is_marked() {
    let strategy = Overshoot::new(
        400.,
        vec![
            Box::leak("d".repeat(2_715).into_boxed_str()),
            Box::leak("e".repeat(3_400).into_boxed_str()),
        ],
    );
    let (agent, session) = replanned_session_with(
        Context {
            window: 12_288.,
            ..facts()
        },
        Arc::new(EchoModel),
        strategy.clone(),
    )
    .await;
    turns(&session, 7, 500).await;
    let (command, events) = compact_now(&session).await;
    let (diagnostics, _) = completed(&events, command);
    assert_eq!(strategy.cuts().len(), 2, "the strategy runs a second pass");
    let after = diagnostics.estimated_output_tokens.expect("the after size");
    assert!(
        after > 0.5 * 8_192.,
        "the result is above the bound: {after}"
    );
    let mark = diagnostics
        .insufficient_space
        .expect("the result above the bound is marked");
    assert_eq!(mark.parts.len(), 1, "{:?}", mark.parts);
    assert_eq!(mark.parts[0].part, InsufficientSpacePartName::Summary);
    assert!(
        mark.parts[0].tokens < 0.5 * 8_192.,
        "the resident parts fit on their own: {:?}",
        mark.parts
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skipped_re_plan_leaves_the_first_result_marked() {
    let strategy = Overshoot::skipping(400., vec![Box::leak("d".repeat(2_100).into_boxed_str())]);
    let (agent, session) = replanned_session(Arc::new(EchoModel), strategy.clone()).await;
    turns(&session, 8, 300).await;
    let (command, events) = compact_now(&session).await;
    let (diagnostics, _) = completed(&events, command);
    assert_eq!(
        strategy.cuts().len(),
        1,
        "the continuation cut nothing before it skipped"
    );
    let after = diagnostics.estimated_output_tokens.expect("the after size");
    assert!(
        after > 0.5 * 6_144.,
        "the first result is above the bound: {after}"
    );
    let mark = diagnostics
        .insufficient_space
        .expect("the standing first result is marked");
    assert_eq!(mark.parts[0].part, InsufficientSpacePartName::Summary);
    assert!(
        mark.parts[0].tokens < 0.5 * 6_144.,
        "the resident parts fit on their own: {:?}",
        mark.parts
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_that_replaced_everything_is_not_re_planned() {
    let strategy = Overshoot::new(400., vec![Box::leak("f".repeat(3_300).into_boxed_str())]);
    let (agent, session) = replanned_session(Arc::new(EchoModel), strategy.clone()).await;
    turns(&session, 2, 1_600).await;
    let (command, events) = compact_now(&session).await;
    let (diagnostics, replacement) = completed(&events, command);
    assert_eq!(strategy.cuts().len(), 1, "no later cut exists");
    assert_eq!(replacement.len(), 3);
    assert_eq!(replacement[1].role, Role::User);
    assert!(
        serde_json::to_string(&replacement[1])
            .unwrap()
            .contains("[input ")
    );
    assert_eq!(replacement[2], handoff());
    let mark = diagnostics
        .insufficient_space
        .expect("only the summary is too large");
    assert_eq!(mark.parts[0].part, InsufficientSpacePartName::Summary);
    agent.close().await.unwrap();
}

struct BudgetAfter {
    calls: AtomicUsize,
    fail_after: usize,
}
impl ModelDriver for BudgetAfter {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if self.calls.fetch_add(1, Ordering::SeqCst) < self.fail_after {
            return EchoModel.invoke(request, connection, cancel);
        }
        Box::pin(async {
            Err(HostError::Failed {
                kind: HostErrorKind::Other,
                message: "Provider output budget exhausted".into(),
                model: None,
                presentation: None,
                budget: Some(ProviderOutputBudgetFacts {
                    input_tokens: 7_000.,
                    context_window: 10_240.,
                    requested_max_tokens: 4_096.,
                    allowed_max_tokens: 3_240.,
                    ratio: 1.,
                }),
            })
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovery_compaction_is_re_planned_once() {
    let strategy = Overshoot::new(400., vec![Box::leak("d".repeat(1_900).into_boxed_str())]);
    let driver = Arc::new(BudgetAfter {
        calls: AtomicUsize::new(0),
        fail_after: 6,
    });
    let (agent, session) = replanned_session(driver, strategy.clone()).await;
    turns(&session, 6, 400).await;
    session
        .submit("y".repeat(400), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let starts: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompactionStart(data) => Some(data.trigger),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [CompactionTrigger::ProviderOutputBudgetExhausted],
        "one recovery compaction, not two"
    );
    assert_eq!(strategy.cuts().len(), 2, "its re-plan is a second pass");
    let diagnostics = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { diagnostics, .. },
                ..
            }) => Some(&diagnostics.model_call_count),
            _ => None,
        })
        .expect("the recovery compaction completed");
    assert_eq!(*diagnostics, 2, "both passes are counted in one result");
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_replan_threshold_scales_with_the_compaction_budget() {
    let big: &'static str = Box::leak("s".repeat(400).into_boxed_str());
    let strategy = Overshoot::new(40., vec![big, "short", "short", "short"]);
    let (agent, session) = replanned_session_with(
        Context {
            compaction: 2_500.,
            threshold: Some(1_200.),
            ..Context::default()
        },
        Arc::new(EchoModel),
        strategy.clone(),
    )
    .await;
    for _ in 0..12 {
        session
            .submit("q".repeat(150), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    let first = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data)
                if matches!(data.outcome, ContextCompactionResult::Completed { .. }) =>
            {
                Some(data.clone())
            }
            _ => None,
        })
        .expect("an automatic compaction");
    let ContextCompactionResult::Completed { diagnostics, .. } = &first.outcome else {
        unreachable!()
    };
    assert_eq!(diagnostics.trigger, CompactionTrigger::Threshold);
    assert_eq!(
        diagnostics.model_call_count, 2,
        "the overshooting first pass is re-planned once at the compaction budget's bound"
    );
    agent.close().await.unwrap();
}
