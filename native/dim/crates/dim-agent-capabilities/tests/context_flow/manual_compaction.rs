use super::context_reads::{CountContextReads, TASK_READS};
use super::*;
use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_capabilities::{
    agent_loop::AgentLoop,
    history::{context_messages, summary_message},
};
use dim_agent_runtime::testing::{branch_events, chain_events, timeline_events};
use rutis::host::CtxHost;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Cut,
    TwoMessages,
    InsideRetained,
    FailFirst,
}

#[derive(Default)]
struct Scripted {
    mode: Mode,
    context: Context,
    calls: AtomicUsize,
    hold: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
impl Scripted {
    fn new(mode: Mode) -> Arc<Self> {
        Arc::new(Self {
            mode,
            ..Self::default()
        })
    }
}
impl CompactionStrategy for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }
    fn replacement_size(&self, model: &dyn ContextModel, _: f64) -> f64 {
        let messages = match self.mode {
            Mode::TwoMessages => vec![
                Message::text(Role::User, "first replacement"),
                Message::text(Role::User, "second replacement"),
            ],
            _ => vec![summary_message("short")],
        };
        model.count_tokens(&ModelRequest::new("", "", messages))
    }
    fn compact(
        &self,
        input: CompactionInput,
        cancel: CancellationToken,
    ) -> HostFuture<'_, StrategyOutcome> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.hold.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        return Err(HostError::Cancelled("strategy cancelled".into()));
                    }
                    _ = self.release.notified() => {}
                }
            }
            if self.mode == Mode::FailFirst && call == 0 {
                return Err(HostError::failed("summarizer unavailable"));
            }
            let cut = match self.mode {
                Mode::InsideRetained => input.cuts.last(),
                _ => input.cut(),
            };
            let Some(cut) = cut else {
                return Ok(StrategyOutcome::Skipped {
                    reason: "nothing_to_compact".into(),
                    diagnostics: test_diagnostics(),
                });
            };
            let replacement = match self.mode {
                Mode::TwoMessages => vec![
                    Message::text(Role::User, "first replacement"),
                    Message::text(Role::User, "second replacement"),
                ],
                _ => vec![summary_message("short")],
            };
            Ok(StrategyOutcome::Completed {
                retain_from: cut.retain_from.clone(),
                replacement,
                diagnostics: test_diagnostics(),
            })
        })
    }
}

#[derive(Default)]
struct ToolOnRequest {
    hold: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    text: std::sync::Mutex<String>,
}
impl ModelDriver for ToolOnRequest {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let asks = matches!(&request.messages.last().unwrap().content,
            MessageContent::Text(text) if text == "use the tool");
        Box::pin(async move {
            if !asks {
                return EchoModel.invoke(request, connection, cancel).await;
            }
            if self.hold.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            let text = self.text.lock().unwrap().clone();
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "tool".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "echo-call".into(),
                    name: "echo".into(),
                }),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "echo-call".into(),
                    name: "echo".into(),
                    input: serde_json::from_value(serde_json::json!({ "text": text })).unwrap(),
                })),
                Ok(ModelChunk::MessageStop {
                    message_id: "tool".into(),
                    reason: ModelStopReason::ToolUse,
                }),
            ])) as ModelStream)
        })
    }
}

#[derive(Clone, Default)]
struct StrategyReload(Arc<std::sync::Mutex<Vec<rutis::host::FiberView>>>);
struct StrategyOwner {
    key: rutis::host::Key<CompactionStrategyHost>,
    strategy: Arc<Scripted>,
    views: Arc<std::sync::Mutex<Vec<rutis::host::FiberView>>>,
}
impl Plugin for StrategyOwner {
    type Deps = ();
    fn name(&self) -> &str {
        "test.strategy-owner"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        let view = mount_active(
            ctx,
            StrategyProvider(self.key.clone(), self.strategy.clone()),
        )
        .await?;
        self.views.lock().unwrap().push(view);
        Ok(())
    }
}
struct StrategyProvider(rutis::host::Key<CompactionStrategyHost>, Arc<Scripted>);
impl Plugin for StrategyProvider {
    type Deps = ();
    fn name(&self) -> &str {
        "test.strategy"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide_at(
            self.0.clone(),
            Arc::new(CompactionStrategyHost(Some(self.1.clone()))),
        )?;
        Ok(())
    }
}

fn builder_with_strategy(
    model: Arc<dyn ModelDriver>,
    history: HistoryRenderer,
    strategy: Arc<Scripted>,
    reload: Option<&StrategyReload>,
) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(model)))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(history))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(strategy.context)))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    match reload {
        Some(reload) => {
            let views = reload.0.clone();
            builder.require_feature(Feature::new("test.strategy-owner").session(
                "test.strategy-owner",
                move |names| {
                    Ok(Box::new(StrategyOwner {
                        key: names.key()?,
                        strategy: strategy.clone(),
                        views: views.clone(),
                    }))
                },
            ));
        }
        None => {
            builder.session_value(Arc::new(CompactionStrategyHost(Some(strategy))));
        }
    }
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
    builder
}

fn first() -> String {
    "first ".repeat(100)
}

async fn turns(session: &Session, texts: &[&str]) {
    for text in texts {
        session
            .submit((*text).into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
}

pub(super) async fn until(
    session: &Session,
    done: impl Fn(&[Arc<AgentEvent>]) -> bool,
) -> Vec<Arc<AgentEvent>> {
    let mut published = session
        .publication("main")
        .expect("main is a published line")
        .watch();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(session, "main", ..).await.unwrap();
            if done(&events) {
                return events;
            }
            if published.changed().await.is_err() {
                panic!("the branch closed before the expected facts");
            }
        }
    })
    .await
    .expect("the expected facts are committed")
}

fn result_for(events: &[Arc<AgentEvent>], command: u64) -> Option<&ContextCompactionData> {
    events.iter().find_map(|event| match &event.kind {
        EventKind::ContextCompaction(data) if data.command == Some(command) => Some(data),
        _ => None,
    })
}

fn results_of(events: &[Arc<AgentEvent>], command: u64) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(&event.kind,
            EventKind::ContextCompaction(data) if data.command == Some(command))
        })
        .count()
}

pub(super) async fn consumed(session: &Session, sequence: u64) {
    let mut dispatch = session.dispatch_watch("main").unwrap();
    while dispatch.borrow().sequence < sequence {
        dispatch.changed().await.unwrap();
    }
}

fn starts_of(events: &[Arc<AgentEvent>]) -> Vec<Option<u64>> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompactionStart(data) => Some(data.command),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_cut_points_keep_the_physical_scale_under_a_narrow_window() {
    let strategy = Arc::new(Scripted {
        mode: Mode::Cut,
        context: Context {
            threshold: Some(10_000.),
            window: 8_192.,
            compaction: 1_500.,
            ..Context::default()
        },
        ..Scripted::default()
    });
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy,
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    for text in ["x".repeat(600), "y".repeat(600)] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    let result = result_for(&events, command).unwrap();
    let ContextCompactionResult::Completed { diagnostics, .. } = &result.outcome else {
        panic!("the manual compaction completes, {events:#?}");
    };
    let output = diagnostics
        .estimated_output_tokens
        .expect("a completed compaction reports its projected size");
    assert!(
        output >= 1_500.,
        "the retained tail scales with the physical budget, not the compaction window, {output}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ContextCompactionStart(data) if data.trigger == CompactionTrigger::Threshold
        )),
        "no automatic compaction ran: the tail's size is the manual step's"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_above_the_compaction_window_validates_at_the_physical_scale() {
    let strategy = Arc::new(Scripted {
        mode: Mode::Cut,
        context: Context {
            threshold: Some(10_000.),
            window: 8_192.,
            compaction: 1_500.,
            ..Context::default()
        },
        ..Scripted::default()
    });
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy,
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("x".repeat(2_000), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(
        !events.iter().any(|event| matches!(
            &event.kind,
            EventKind::TurnEnd(data) if matches!(&data.outcome, TurnOutcome::Failed { .. })
        )),
        "the turn completes: validation reads the physical budget, {events:#?}"
    );
    assert!(
        events.iter().any(
            |event| matches!(&event.kind, EventKind::ModelOutputEnd(data)
            if matches!(&data.outcome, ModelOutputOutcome::Completed { .. }))
        ),
        "the model output completes"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steers_wait_for_compaction_and_explicit_interrupts_still_cancel() {
    for (trigger, interrupt) in [
        (CompactionTrigger::Threshold, false),
        (CompactionTrigger::ProviderOutputBudgetExhausted, false),
        (CompactionTrigger::Manual, false),
        (CompactionTrigger::Threshold, true),
        (CompactionTrigger::ProviderOutputBudgetExhausted, true),
    ] {
        let strategy = Arc::new(Scripted {
            context: Context {
                threshold: (trigger == CompactionTrigger::Threshold).then_some(3_600.),
                ..Context::default()
            },
            ..Scripted::default()
        });
        let agent = MinimalHost::start(&builder_with_strategy(
            Arc::new(EchoModel),
            HistoryRenderer::default(),
            strategy.clone(),
            None,
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        turns(&session, &[first().as_str(), "second", "third"]).await;
        assert_eq!(strategy.calls.load(Ordering::SeqCst), 0);
        strategy.hold.store(true, Ordering::SeqCst);
        if trigger == CompactionTrigger::Manual {
            session
                .line("main")
                .and_then(|owner| owner.service::<AgentLoop>())
                .unwrap()
                .compact()
                .unwrap();
        } else {
            session
                .submit(
                    "working ".repeat(if trigger == CompactionTrigger::Threshold {
                        300
                    } else {
                        350
                    }),
                    InputMode::Queue,
                    "main",
                )
                .await
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), strategy.entered.notified())
            .await
            .expect("the requested compaction starts");
        let before = chain_events(&session, "main", ..).await.unwrap();
        let start = before
            .iter()
            .find(|event| {
                matches!(
                    &event.kind,
                    EventKind::ContextCompactionStart(data) if data.trigger == trigger
                )
            })
            .unwrap()
            .sequence;
        let user = session
            .submit("USER-STEER-ONE".into(), InputMode::Steer, "main")
            .await
            .unwrap();
        let report = session
            .input(
                InputMessageData {
                    blocks: vec![dim_agent_capabilities::context::block::raw(
                        "<dim-branch-message from=\"child\" to=\"main\" final=\"true\">\nBRANCH-FINAL-MARKER\n</dim-branch-message>".into(),
                        None,
                    )],
                    mode: Some(InputMode::Steer),
                    ..Default::default()
                },
                "main",
            )
            .await
            .unwrap();
        let last = session
            .submit("USER-STEER-TWO".into(), InputMode::Steer, "main")
            .await
            .unwrap();
        let applied = until(&session, |events| {
            events.iter().any(|event| {
                matches!(
                    &event.kind,
                    EventKind::InputApplied(data) if data.input_id == last.id
                )
            })
        })
        .await;
        let through = applied.last().unwrap().sequence;
        consumed(&session, through).await;
        let held = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            !held.iter().any(|event| event.sequence > start
                && matches!(
                    event.kind,
                    EventKind::ContextCompaction(_)
                        | EventKind::ModelStart(_)
                        | EventKind::InputConsumed(_)
                )),
            "inputs wait while {trigger:?} compaction runs"
        );
        if interrupt {
            session.stop("main", "user stop".into()).await.unwrap();
        } else {
            strategy.release.notify_one();
        }
        until(&session, |events| {
            events.iter().any(|event| {
                matches!(
                    &event.kind,
                    EventKind::ContextCompaction(data) if data.start == Some(start)
                )
            })
        })
        .await;
        tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
            .await
            .unwrap()
            .unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(strategy.calls.load(Ordering::SeqCst), 1, "{trigger:?}");
        assert_paired(&events);
        let result = events
            .iter()
            .find(|event| {
                matches!(
                    &event.kind,
                    EventKind::ContextCompaction(data) if data.start == Some(start)
                )
            })
            .unwrap();
        let EventKind::ContextCompaction(data) = &result.kind else {
            unreachable!()
        };
        if interrupt {
            assert!(matches!(
                &data.outcome,
                ContextCompactionResult::Cancelled { reason } if reason == "user stop"
            ));
        } else {
            assert!(matches!(
                data.outcome,
                ContextCompactionResult::Completed { .. }
            ));
            for input in [&user, &report, &last] {
                let consumption: Vec<_> = events
                    .iter()
                    .filter(|event| {
                        matches!(
                            &event.kind,
                            EventKind::InputConsumed(data) if data.input_id == input.id
                        )
                    })
                    .collect();
                assert_eq!(consumption.len(), 1);
                assert!(consumption[0].sequence > result.sequence);
            }
            let request = events
                .iter()
                .find_map(|event| match &event.kind {
                    EventKind::ModelCall(data) if event.sequence > result.sequence => {
                        Some(&data.request)
                    }
                    _ => None,
                })
                .unwrap();
            assert_eq!(*request.messages[0], summary_message("short"));
            let sent = serde_json::to_string(&request.messages).unwrap();
            let mut previous = 0;
            for marker in ["USER-STEER-ONE", "BRANCH-FINAL-MARKER", "USER-STEER-TWO"] {
                assert_eq!(sent.matches(marker).count(), 1);
                let at = sent.find(marker).unwrap();
                assert!(at > previous);
                previous = at;
            }
            assert!(matches!(
                events
                    .iter()
                    .rev()
                    .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                    .unwrap()
                    .kind,
                EventKind::TurnEnd(TurnEndData {
                    outcome: TurnOutcome::Completed { .. },
                    ..
                })
            ));
        }
        agent.close().await.unwrap();
    }
}

pub(crate) fn assert_paired(events: &[Arc<AgentEvent>]) {
    for event in events {
        match &event.kind {
            EventKind::ContextCompactionStart(start) => {
                let results: Vec<_> = events
                    .iter()
                    .filter_map(|other| match &other.kind {
                        EventKind::ContextCompaction(data)
                            if data.start == Some(event.sequence) =>
                        {
                            Some(data)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(results.len(), 1, "start {}", event.sequence);
                let result = results[0];
                assert_eq!(
                    (
                        &result.turn_id,
                        &result.request_id,
                        result.command,
                        result.through
                    ),
                    (
                        &start.turn_id,
                        &start.request_id,
                        start.command,
                        start.through
                    )
                );
            }
            EventKind::ContextCompaction(ContextCompactionData {
                start: Some(start), ..
            }) => assert!(events.iter().any(|other| other.sequence == *start
                && matches!(other.kind, EventKind::ContextCompactionStart(_)))),
            _ => {}
        }
    }
}

pub(super) async fn projected(timeline_session: &Session, branch: &str) -> Vec<Message> {
    let through = timeline_session.sequence(branch).unwrap();
    let context = dim_agent_capabilities::history::HistoryRenderer::default()
        .context(
            timeline_session.line_of(branch).unwrap().timeline(),
            through,
        )
        .await
        .unwrap();
    let history = project_context_history(&context).unwrap();
    context_messages(&context, &history)
        .into_iter()
        .map(Arc::unwrap_or_clone)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_compaction_with_no_turn_writes_only_its_facts() {
    let strategy = Scripted::new(Mode::Cut);
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy.clone(),
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    let after: Vec<_> = events
        .iter()
        .filter(|event| event.sequence >= command)
        .filter(|event| {
            !matches!(&event.kind, EventKind::Extension(data)
            if data.domain() == "context-usage" && matches!(data.name(), "node" | "recovered"))
        })
        .collect();
    assert_eq!(after.len(), 3, "{after:#?}");
    let EventKind::ContextCompactionStart(start) = &after[1].kind else {
        panic!("expected the start, got {:?}", after[1].kind)
    };
    assert_eq!(
        start,
        &ContextCompactionStartData {
            turn_id: None,
            request_id: None,
            command: Some(command),
            through: command,
            trigger: CompactionTrigger::Manual,
            strategy: "scripted".into(),
        }
    );
    let EventKind::ContextCompaction(result) = &after[2].kind else {
        panic!("expected the result")
    };
    assert_eq!(
        (result.command, result.start, result.through),
        (Some(command), Some(after[1].sequence), command)
    );
    let ContextCompactionResult::Completed {
        retain_from,
        strategy: name,
        diagnostics,
        ..
    } = &result.outcome
    else {
        panic!("expected completion, got {:?}", result.outcome)
    };
    let starts: Vec<_> = events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
        .collect();
    assert_eq!(retain_from, &starts[2].id);
    assert_eq!(name, "scripted");
    assert_eq!(diagnostics.reason, CompactionReason::Manual);
    assert_eq!(diagnostics.retain_limit.as_ref(), Some(&starts[2].id));
    turns(&session, &["fourth"]).await;
    let events = chain_events(&session, "main", ..).await.unwrap();
    let request = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .unwrap();
    assert_eq!(*request.messages[0], summary_message("short"));
    let text = serde_json::to_string(&request.messages).unwrap();
    assert_eq!(*request.messages[1], Message::text(Role::User, first()));
    assert_eq!(*request.messages[2], Message::text(Role::User, "second"));
    assert_eq!(*request.messages[3], handoff());
    assert!(text.contains("third"));
    assert!(!text.contains("Echo: first") && !text.contains("Echo: second"));
    assert_paired(&events);
    agent.close().await.unwrap();
}

static RENDERS: AtomicUsize = AtomicUsize::new(0);

fn counting_render(context: &ContextHistory) -> std::result::Result<Vec<HistoryEntry>, String> {
    RENDERS.fetch_add(1, Ordering::SeqCst);
    project_context_history(context)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checkpointed_step_renders_its_context_once() {
    let store = Arc::new(CountContextReads::default());
    let mut builder = builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer {
            render: counting_render,
            ..HistoryRenderer::default()
        },
        Scripted::new(Mode::Cut),
        None,
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    assert!(matches!(
        result_for(&events, command).unwrap().outcome,
        ContextCompactionResult::Completed { .. }
    ));
    let through = session.sequence("main").unwrap();
    let key = TimelineKey {
        session_id: session.id().into(),
        branch_id: "main".into(),
    };
    let default = HistoryRenderer::default();
    let snapshot = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = store
                .latest_snapshot(&key, through, default.checkpoint_interpreter)
                .await
                .unwrap();
            if let Some(snapshot) = snapshot {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the compaction step saves its snapshot");
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let anchor = events
        .iter()
        .find(|event| event.id == snapshot.event_id)
        .unwrap();
    let checkpoint = (default.decode_checkpoint)(&snapshot, anchor).unwrap();
    store.context_pages.lock().unwrap().clear();
    RENDERS.store(0, Ordering::SeqCst);
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    assert!(result_for(&events, command).is_some());
    assert!(
        store
            .context_pages
            .lock()
            .unwrap()
            .iter()
            .any(|page| page.branch == "main" && page.from == checkpoint.resume.sequence),
        "the step must read from the checkpoint's resume"
    );
    assert_eq!(
        RENDERS.load(Ordering::SeqCst),
        1,
        "a checkpointed read and its use render once"
    );
    agent.close().await.unwrap();
}

pub(super) struct ShortReply;
impl ModelDriver for ShortReply {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "reply".into(),
                }),
                Ok(ModelChunk::Text("ok".into())),
                Ok(ModelChunk::MessageStop {
                    message_id: "reply".into(),
                    reason: ModelStopReason::EndTurn,
                }),
            ])) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_compaction_preserves_requests_before_the_latest_turn_tail() {
    for (model, latest) in [
        (
            Arc::new(EchoModel) as Arc<dyn ModelDriver>,
            "second".to_owned(),
        ),
        (Arc::new(ShortReply), "y".repeat(1_500)),
    ] {
        let large = latest.len() > 100;
        let agent = MinimalHost::start(&builder_with_strategy(
            model,
            HistoryRenderer::default(),
            Scripted::new(Mode::Cut),
            None,
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        turns(&session, &[first().as_str(), latest.as_str()]).await;
        let command = session
            .line("main")
            .and_then(|owner| owner.service::<AgentLoop>())
            .unwrap()
            .compact()
            .unwrap();
        let events = until(&session, |events| result_for(events, command).is_some()).await;
        let ContextCompactionResult::Completed { retain_from, .. } =
            &result_for(&events, command).unwrap().outcome
        else {
            panic!("a manual step on two turns compacts")
        };
        let position = |id: &str| events.iter().position(|event| event.id == id).unwrap();
        let starts: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
            .collect();
        if large {
            assert!(position(retain_from) > position(&starts[1].id));
        } else {
            assert_eq!(retain_from, &starts[1].id);
        }
        let messages = projected(&session, "main").await;
        let text = serde_json::to_string(&messages).unwrap();
        assert_eq!(text.contains("first"), !large);
        assert_eq!(text.contains("yyyy"), large);
        assert_eq!(text.contains("[input "), large);
        assert_eq!(text.contains("second"), !large);
        assert_paired(&events);
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_compaction_inside_a_turn_runs_at_the_next_step_boundary() {
    let model = Arc::new(ToolOnRequest::default());
    *model.text.lock().unwrap() = "tool output".into();
    let agent = MinimalHost::start(&builder_with_strategy(
        model.clone(),
        HistoryRenderer::default(),
        Scripted::new(Mode::Cut),
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second"]).await;
    model.hold.store(true, Ordering::SeqCst);
    session
        .submit("use the tool".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    model.entered.notified().await;
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let mut dispatch = session.dispatch_watch("main").unwrap();
    while dispatch.borrow().sequence < command {
        dispatch.changed().await.unwrap();
    }
    assert!(
        result_for(&chain_events(&session, "main", ..).await.unwrap(), command).is_none(),
        "no step runs while a request is in flight"
    );
    model.release.notify_one();
    session.idle("main").await.unwrap();
    let events = until(&session, |events| {
        matches!(
            events.iter().rev().find_map(|event| match &event.kind {
                EventKind::TurnEnd(_) => Some(&event.kind),
                _ => None,
            }),
            Some(EventKind::TurnEnd(_))
        )
    })
    .await;
    let position = |predicate: &dyn Fn(&EventKind) -> bool| {
        events
            .iter()
            .position(|event| predicate(&event.kind))
            .unwrap()
    };
    let turn = match &events[position(&|kind| matches!(kind, EventKind::ToolCall(_)))].kind {
        EventKind::ToolCall(data) => data.turn_id.clone(),
        _ => unreachable!(),
    };
    let result = position(
        &|kind| matches!(kind, EventKind::ToolResult(data) if data.call_event_id.is_some()),
    );
    let start = position(&|kind| matches!(kind, EventKind::ContextCompactionStart(_)));
    let fact = position(&|kind| matches!(kind, EventKind::ContextCompaction(_)));
    let next = events
        .iter()
        .enumerate()
        .skip(fact)
        .find(|(_, event)| matches!(event.kind, EventKind::ModelStart(_)))
        .map(|(index, _)| index)
        .unwrap();
    assert!(result < start && start < fact && fact < next);
    let EventKind::ContextCompactionStart(data) = &events[start].kind else {
        unreachable!()
    };
    assert_eq!(
        (data.turn_id.as_ref(), data.command, data.through),
        (Some(&turn), Some(command), events[result].sequence)
    );
    let EventKind::ContextCompaction(data) = &events[fact].kind else {
        unreachable!()
    };
    assert_eq!(
        (data.turn_id.as_ref(), data.command, data.start),
        (Some(&turn), Some(command), Some(events[start].sequence))
    );
    assert!(matches!(
        data.outcome,
        ContextCompactionResult::Completed { .. }
    ));
    let request = events[next..]
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .unwrap();
    assert_eq!(*request.messages[0], summary_message("short"));
    let text = serde_json::to_string(&request.messages).unwrap();
    assert!(text.contains("tool output"));
    assert_eq!(*request.messages[1], Message::text(Role::User, first()));
    assert_eq!(*request.messages[2], Message::text(Role::User, "second"));
    assert_eq!(
        *request.messages[3],
        Message::text(Role::Assistant, "Echo: second")
    );
    assert_eq!(*request.messages[4], handoff());
    assert_eq!(
        *request.messages[5],
        Message::text(Role::User, "use the tool")
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
            .count(),
        3
    );
    assert!(matches!(
        &events
            .iter()
            .rev()
            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            .unwrap()
            .kind,
        EventKind::TurnEnd(TurnEndData {
            outcome: TurnOutcome::Completed { .. },
            ..
        })
    ));
    assert_paired(&events);
    agent.close().await.unwrap();
}

struct OpeningReads {
    store: Arc<super::context_reads::CountContextReads>,
    armed: Arc<AtomicBool>,
    reads: Arc<std::sync::Mutex<Option<ContextReads>>>,
    timeline: Key<Timeline>,
    identity: Key<BranchLifecycle>,
}
impl OpeningReads {
    fn new(
        names: &Names<'_>,
        store: Arc<super::context_reads::CountContextReads>,
        armed: Arc<AtomicBool>,
        reads: Arc<std::sync::Mutex<Option<ContextReads>>>,
    ) -> rutis::Result<Self> {
        Ok(Self {
            store,
            armed,
            reads,
            timeline: names.key()?,
            identity: names.key()?,
        })
    }
}
type ContextReads = (Vec<(String, std::ops::RangeInclusive<u64>)>, String);
impl DynPlugin for OpeningReads {
    fn name(&self) -> &str {
        "test.opening-reads"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase(), self.identity.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let identity = ctx.require_at(&self.identity)?;
            let store = &self.store;
            if !self.armed.load(Ordering::SeqCst) {
                timeline_events(
                    &timeline,
                    TimelineQueryScope::Branch,
                    ..=timeline.committed(),
                )
                .await?;
                return Ok(Effect::Done);
            }
            if identity.identity().branch_id != "main" {
                timeline_events(&timeline, TimelineQueryScope::Chain, ..=0).await?;
                let (context, reads) = TASK_READS
                    .scope(Default::default(), async {
                        let context = dim_agent_capabilities::history::HistoryRenderer::default()
                            .context(&timeline, timeline.committed())
                            .await;
                        (context, TASK_READS.with(|reads| reads.take()))
                    })
                    .await;
                let resume = context?
                    .checkpoint
                    .map(|checkpoint| checkpoint.resume.branch_id);
                *self.reads.lock().unwrap() = Some((reads, resume.unwrap_or_default()));
                return Ok(Effect::Done);
            }
            let held = timeline.clone();
            let reader = tokio::spawn(async move {
                let through = held.committed();
                timeline_events(&held, TimelineQueryScope::Branch, ..=through).await
            });
            ctx.effect(move || async move {
                reader.abort();
                let _ = reader.await;
                Ok(())
            })?;
            store.entered.notified().await;
            timeline_events(&timeline, TimelineQueryScope::Branch, 2..).await?;
            let (whole, ()) = tokio::join!(
                timeline_events(
                    &timeline,
                    TimelineQueryScope::Branch,
                    ..=timeline.committed()
                ),
                async {
                    store.release.notify_one();
                }
            );
            whole?;
            Ok(Effect::Done)
        })
    }
}

fn renamed_history(context: &ContextHistory) -> std::result::Result<Vec<HistoryEntry>, String> {
    let mut history = project_context_history(context)?;
    for (index, entry) in history.iter_mut().enumerate() {
        entry.id = format!("other-scheme-{index}");
    }
    Ok(history)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_strategy_is_replayed_by_the_same_rule_and_checked_by_the_policy() {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let mut builder = builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Scripted::new(Mode::TwoMessages),
        None,
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    let fact = events.last().unwrap().sequence;
    let messages = projected(&session, "main").await;
    assert_eq!(
        messages[..2],
        [
            Message::text(Role::User, "first replacement"),
            Message::text(Role::User, "second replacement"),
        ]
    );
    let child = session
        .branch(
            "main".into(),
            fact,
            BranchOptions {
                prompt: "continue".into(),
                source: BranchSource::Host {
                    operation_id: "fork-after-compaction".into(),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    session.idle(&child).await.unwrap();
    assert!(projected(&session, &child).await.starts_with(&messages));
    for turn in 0..4 {
        session
            .submit(format!("child turn {turn}"), InputMode::Queue, &child)
            .await
            .unwrap();
        session.idle(&child).await.unwrap();
    }
    let context = dim_agent_capabilities::history::HistoryRenderer::default()
        .context(session.line_of("main").unwrap().timeline(), fact)
        .await
        .unwrap();
    let renamed = renamed_history(&context).unwrap();
    assert_eq!(
        context_messages(&context, &renamed)
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect::<Vec<_>>(),
        messages
    );
    let id = session.id().to_owned();
    agent.close().await.unwrap();
    let head = async |branch: &str| {
        let key = TimelineKey {
            session_id: id.clone(),
            branch_id: branch.into(),
        };
        store.head(&key).await.unwrap()
    };

    let reload = StrategyReload::default();
    let mut builder = builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer {
            render: renamed_history,
            ..HistoryRenderer::default()
        },
        Scripted::new(Mode::InsideRetained),
        Some(&reload),
    );
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let (probe, armed) = (store.clone(), Arc::new(AtomicBool::new(false)));
    let child_reads = Arc::new(std::sync::Mutex::new(None));
    let (arm, child_probe) = (armed.clone(), child_reads.clone());
    builder.require_feature(Feature::new("test.opening-reads").branch(
        "test.opening-reads",
        move |names| {
            Ok(Box::new(OpeningReads::new(
                names,
                probe.clone(),
                arm.clone(),
                child_probe.clone(),
            )?))
        },
    ));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let main_head = head("main").await;
    *store.fail_range.lock().unwrap() = Some(("main".into(), 1..=main_head, 1));
    let failed = agent.restore_session(id.clone(), Default::default()).await;
    assert!(
        matches!(&failed, Err(error) if error.to_string().contains("injected history read failure")),
        "{:?}",
        failed.err()
    );
    let main_head = head("main").await;
    store.queries.lock().unwrap().clear();
    *store.hold_range.lock().unwrap() = Some(("main".into(), 1..=main_head, 2));
    armed.store(true, Ordering::SeqCst);
    let session = tokio::time::timeout(
        Duration::from_secs(5),
        agent.restore_session(id, Default::default()),
    )
    .await
    .expect("a read of a part does not wait for the held read")
    .unwrap();
    let queries = std::mem::take(&mut *store.queries.lock().unwrap());
    assert!(
        queries
            .iter()
            .any(|(branch, range)| branch == "main" && *range.start() == 1),
        "queries={queries:?}"
    );
    assert!(
        queries
            .iter()
            .any(|(branch, range)| branch == &child && *range.start() == 1),
        "queries={queries:?}"
    );
    let (context_reads, resume) = child_reads.lock().unwrap().take().unwrap();
    assert_eq!(resume, "main");
    assert!(
        context_reads
            .iter()
            .all(|(branch, range)| *branch == child || range.start() == range.end()),
        "{context_reads:?}"
    );
    let published = session.sequence("main").unwrap();
    branch_events(&session, "main", ..).await.unwrap();
    assert!(
        store
            .queries
            .lock()
            .unwrap()
            .contains(&("main".into(), 1..=published))
    );
    let timeline_context = dim_agent_capabilities::history::HistoryRenderer::default()
        .context(session.line_of("main").unwrap().timeline(), fact)
        .await
        .unwrap();
    let history = renamed_history(&timeline_context).unwrap();
    assert_eq!(
        context_messages(&timeline_context, &history)
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect::<Vec<_>>(),
        messages
    );
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    assert!(matches!(
        &result_for(&events, command).unwrap().outcome,
        ContextCompactionResult::Failed { error, .. }
            if error == "Compaction cut lies inside the retained tail."
    ));
    assert_eq!(projected(&session, "main").await, messages);
    assert_paired(&events);
    let generation = |branch: &str| {
        session
            .branch_diagnostics(branch)
            .unwrap()
            .plugins
            .into_iter()
            .find(|plugin| plugin.name == "Loop")
            .map(|plugin| (plugin.generation, plugin.state))
    };
    let before = [generation("main"), generation(&child)].map(|loop_| loop_.unwrap().0);
    store.queries.lock().unwrap().clear();
    let view = reload.0.lock().unwrap().last().cloned().unwrap();
    view.restart().await.unwrap();
    for (branch, before) in ["main", child.as_str()].into_iter().zip(before) {
        while !generation(branch).is_some_and(|(generation, state)| {
            generation > before && state == rutis::host::FiberState::Active
        }) {
            tokio::task::yield_now().await;
        }
    }
    let through = session.sequence("main").unwrap();
    assert!(
        store
            .queries
            .lock()
            .unwrap()
            .contains(&("main".into(), 1..=through)),
        "the reloaded Loop reads the branch from its start"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupt_cancels_a_running_step_and_a_pending_command() {
    let strategy = Scripted::new(Mode::Cut);
    let model = Arc::new(ToolOnRequest::default());
    *model.text.lock().unwrap() = "tool output".into();
    let agent = MinimalHost::start(&builder_with_strategy(
        model.clone(),
        HistoryRenderer::default(),
        strategy.clone(),
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    strategy.hold.store(true, Ordering::SeqCst);
    let loop_service = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap();
    let command = loop_service.compact().unwrap();
    strategy.entered.notified().await;
    session.interrupt("main", "user stop".into()).unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    let result = result_for(&events, command).unwrap();
    assert!(result.start.is_some());
    assert!(matches!(&result.outcome,
        ContextCompactionResult::Cancelled { reason } if reason == "user stop"));
    assert_eq!(strategy.calls.load(Ordering::SeqCst), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        results_of(&chain_events(&session, "main", ..).await.unwrap(), command),
        1,
        "settled once"
    );
    model.hold.store(true, Ordering::SeqCst);
    session
        .submit("use the tool".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    model.entered.notified().await;
    let command = loop_service.compact().unwrap();
    let mut dispatch = session.dispatch_watch("main").unwrap();
    while dispatch.borrow().sequence < command {
        dispatch.changed().await.unwrap();
    }
    session.interrupt("main", "user stop".into()).unwrap();
    model.release.notify_one();
    session.idle("main").await.unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    let result = result_for(&events, command).unwrap();
    assert_eq!(result.start, None);
    assert!(matches!(&result.outcome,
        ContextCompactionResult::Cancelled { reason } if reason == "user stop"));
    assert_eq!(strategy.calls.load(Ordering::SeqCst), 1);
    assert_paired(&events);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_during_a_step_settles_it_without_another_strategy_call() {
    let strategy = Scripted::new(Mode::Cut);
    let reload = StrategyReload::default();
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy.clone(),
        Some(&reload),
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    let before = projected(&session, "main").await;
    strategy.hold.store(true, Ordering::SeqCst);
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    strategy.entered.notified().await;
    let view = reload.0.lock().unwrap().last().cloned().unwrap();
    view.restart().await.unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    let result = result_for(&events, command).unwrap();
    assert!(result.start.is_some());
    assert!(matches!(&result.outcome,
        ContextCompactionResult::Cancelled { reason } if reason == CAPABILITY_RELOADING));
    assert_eq!(projected(&session, "main").await, before);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        results_of(&chain_events(&session, "main", ..).await.unwrap(), command),
        1,
        "settled once"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(strategy.calls.load(Ordering::SeqCst), 1);
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    assert!(matches!(
        result_for(&events, command).unwrap().outcome,
        ContextCompactionResult::Completed { .. }
    ));
    assert_eq!(strategy.calls.load(Ordering::SeqCst), 2);
    assert_paired(&events);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_manual_compaction_lets_the_turn_continue_and_recovery_compacts() {
    let model = Arc::new(ToolOnRequest::default());
    *model.text.lock().unwrap() = "t".repeat(1_500);
    let agent = MinimalHost::start(&builder_with_strategy(
        model.clone(),
        HistoryRenderer::default(),
        Scripted::new(Mode::FailFirst),
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let first = "f".repeat(1_000);
    turns(&session, &[first.as_str(), "second"]).await;
    model.hold.store(true, Ordering::SeqCst);
    session
        .submit("use the tool".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    model.entered.notified().await;
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let mut dispatch = session.dispatch_watch("main").unwrap();
    while dispatch.borrow().sequence < command {
        dispatch.changed().await.unwrap();
    }
    model.release.notify_one();
    session.idle("main").await.unwrap();
    let events = until(&session, |events| {
        matches!(
            events.iter().rev().find_map(|event| match &event.kind {
                EventKind::TurnEnd(_) => Some(&event.kind),
                _ => None,
            }),
            Some(EventKind::TurnEnd(_))
        )
    })
    .await;
    let manual = result_for(&events, command).unwrap();
    assert!(manual.start.is_some());
    assert!(matches!(&manual.outcome,
        ContextCompactionResult::Failed { error, .. } if error.contains("summarizer unavailable")));
    let recovered = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) if data.command.is_none() => Some(data),
            _ => None,
        })
        .expect("budget recovery compacts");
    let ContextCompactionResult::Completed { diagnostics, .. } = &recovered.outcome else {
        panic!("expected completion, got {:?}", recovered.outcome)
    };
    assert!(
        events.iter().all(|event| !matches!(
            &event.kind,
            EventKind::ModelOutputEnd(ModelOutputEndData {
                outcome: ModelOutputOutcome::Failed { .. },
                ..
            })
        )),
        "local recovery bypasses regrowth without a model failure"
    );
    assert_eq!(
        diagnostics.trigger,
        CompactionTrigger::ProviderOutputBudgetExhausted
    );
    assert!(matches!(
        &events
            .iter()
            .rev()
            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            .unwrap()
            .kind,
        EventKind::TurnEnd(TurnEndData {
            outcome: TurnOutcome::Completed { .. },
            ..
        })
    ));
    assert_paired(&events);
    agent.close().await.unwrap();
}

pub(super) struct RawTimeline {
    timeline_cell: Arc<std::sync::OnceLock<Arc<Timeline>>>,
    timeline: Key<Timeline>,
}
impl RawTimeline {
    pub(super) fn new(
        names: &Names<'_>,
        timeline_cell: Arc<std::sync::OnceLock<Arc<Timeline>>>,
    ) -> rutis::Result<Self> {
        Ok(Self {
            timeline_cell,
            timeline: names.key()?,
        })
    }
}
impl DynPlugin for RawTimeline {
    fn name(&self) -> &str {
        "test.raw-timeline"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let _ = self.timeline_cell.set(timeline);
            Ok(Effect::Done)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_and_concurrent_requests_join_the_outstanding_command() {
    let strategy = Scripted::new(Mode::Cut);
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy.clone(),
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    let before = session.sequence("main").unwrap();
    let loop_service = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap();
    strategy.hold.store(true, Ordering::SeqCst);
    let concurrent: Vec<_> = (0..4)
        .map(|_| {
            let loop_service = loop_service.clone();
            tokio::spawn(async move { loop_service.compact().unwrap() })
        })
        .collect();
    let mut commands = Vec::new();
    for call in concurrent {
        commands.push(call.await.unwrap());
    }
    let command = commands[0];
    assert!(commands.iter().all(|joined| *joined == command));
    strategy.entered.notified().await;
    assert_eq!(loop_service.compact().unwrap(), command);
    strategy.release.notify_one();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.sequence > before
                && matches!(event.kind, EventKind::ContextCompact(_)))
            .count(),
        1
    );
    assert_eq!(starts_of(&events), [Some(command)]);
    assert_eq!(results_of(&events, command), 1);
    assert_eq!(strategy.calls.load(Ordering::SeqCst), 1);
    let result = events
        .iter()
        .find(|event| {
            matches!(&event.kind,
            EventKind::ContextCompaction(data) if data.command == Some(command))
        })
        .unwrap()
        .sequence;
    consumed(&session, result).await;
    assert_paired(&events);
    assert!(loop_service.compact().unwrap() > result);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_command_consumed_while_one_is_outstanding_is_skipped() {
    let strategy = Scripted::new(Mode::Cut);
    let timeline = Arc::new(std::sync::OnceLock::new());
    let mut builder = builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy.clone(),
        None,
    );
    let captured = timeline.clone();
    builder.require_feature(
        Feature::new("test.raw-timeline").branch("test.raw-timeline", move |names| {
            Ok(Box::new(RawTimeline::new(names, captured.clone())?))
        }),
    );
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    strategy.hold.store(true, Ordering::SeqCst);
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    strategy.entered.notified().await;
    let raw = timeline
        .get()
        .unwrap()
        .append(EventKind::ContextCompact(ContextCompactData {}).into())
        .unwrap()
        .sequence;
    let events = until(&session, |events| result_for(events, raw).is_some()).await;
    let skipped = result_for(&events, raw).unwrap();
    assert_eq!((skipped.start, skipped.through), (None, raw));
    assert!(matches!(&skipped.outcome,
        ContextCompactionResult::Skipped { reason, .. }
            if reason == dim_agent_capabilities::agent_loop::ALREADY_IN_PROGRESS));
    strategy.release.notify_one();
    let events = until(&session, |events| result_for(events, command).is_some()).await;
    assert!(matches!(
        result_for(&events, command).unwrap().outcome,
        ContextCompactionResult::Completed { .. }
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(starts_of(&events), [Some(command)]);
    assert_eq!(results_of(&events, raw), 1);
    assert_eq!(strategy.calls.load(Ordering::SeqCst), 1);
    assert_paired(&events);
    agent.close().await.unwrap();
}

fn trigger_of(outcome: &ContextCompactionResult) -> Option<CompactionTrigger> {
    match outcome {
        ContextCompactionResult::Completed { diagnostics, .. }
        | ContextCompactionResult::Skipped { diagnostics, .. } => Some(diagnostics.trigger),
        ContextCompactionResult::Failed {
            diagnostics: Some(diagnostics),
            ..
        } => Some(diagnostics.trigger),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn budget_recovery_keeps_the_physical_scale_under_a_narrow_window() {
    let strategy = Arc::new(Scripted {
        mode: Mode::Cut,
        context: Context {
            threshold: Some(10_000.),
            window: 8_192.,
            compaction: 1_500.,
            ..Context::default()
        },
        ..Scripted::default()
    });
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy,
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(
        &session,
        &[
            "a".repeat(400).as_str(),
            "b".repeat(400).as_str(),
            "c".repeat(400).as_str(),
            "d".repeat(400).as_str(),
            "e".repeat(400).as_str(),
            "f".repeat(400).as_str(),
            "g".repeat(400).as_str(),
            "h".repeat(400).as_str(),
            "i".repeat(400).as_str(),
            "j".repeat(400).as_str(),
        ],
    )
    .await;
    let events = chain_events(&session, "main", ..).await.unwrap();
    let recoveries: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompaction(data)
                if trigger_of(&data.outcome)
                    == Some(CompactionTrigger::ProviderOutputBudgetExhausted) =>
            {
                Some(data)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        recoveries.len(),
        1,
        "the rejection compacts once, {events:#?}"
    );
    let ContextCompactionResult::Completed { diagnostics, .. } = &recoveries[0].outcome else {
        panic!(
            "the recovery compaction completes, {:?}",
            recoveries[0].outcome
        )
    };
    let output = diagnostics
        .estimated_output_tokens
        .expect("a completed compaction reports its projected size");
    assert!(
        output >= 1_500.,
        "recovery keeps the tail the physical budget allows, not the compaction window's quarter, {output}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ContextCompaction(data)
                if trigger_of(&data.outcome) == Some(CompactionTrigger::Threshold)
        )),
        "no automatic compaction ran: the tail's size is the recovery step's"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_idle_manual_compaction_delivers_queued_inputs_in_order_and_accepts_later_ones() {
    let strategy = Scripted::new(Mode::Cut);
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy.clone(),
        None,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;
    strategy.hold.store(true, Ordering::SeqCst);
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    strategy.entered.notified().await;
    let first_queued = session
        .submit("QUEUED-ONE".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let second_queued = session
        .submit("QUEUED-TWO".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    consumed(&session, second_queued.sequence).await;
    let held = chain_events(&session, "main", ..).await.unwrap();
    assert!(
        !held.iter().any(|event| matches!(
            &event.kind,
            EventKind::InputApplied(data)
                if data.input_id == first_queued.id || data.input_id == second_queued.id
        )),
        "queued inputs stay held while idle manual compaction runs"
    );
    assert_eq!(
        session
            .line("main")
            .map(|owner| owner.get::<InputSnapshot>())
            .unwrap()
            .unwrap()
            .queued,
        2
    );
    session.stop("main", "user stop".into()).await.unwrap();
    until(&session, |events| result_for(events, command).is_some()).await;
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let compaction = events
        .iter()
        .find(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(data) if data.command == Some(command)
            )
        })
        .unwrap();
    let EventKind::ContextCompaction(compaction_data) = &compaction.kind else {
        unreachable!()
    };
    assert!(matches!(
        &compaction_data.outcome,
        ContextCompactionResult::Cancelled { reason } if reason == "user stop"
    ));
    let applied_one = events
        .iter()
        .find(|event| {
            matches!(&event.kind, EventKind::InputApplied(data) if data.input_id == first_queued.id)
        })
        .expect("first queued input is applied after cancelled compaction")
        .sequence;
    let applied_two = events
        .iter()
        .find(|event| {
            matches!(
                &event.kind,
                EventKind::InputApplied(data) if data.input_id == second_queued.id
            )
        })
        .expect("second queued input is applied after first turn ends")
        .sequence;
    let completed_after: Vec<_> = events
        .iter()
        .filter(|event| {
            event.sequence > compaction.sequence
                && matches!(
                    &event.kind,
                    EventKind::TurnEnd(TurnEndData {
                        outcome: TurnOutcome::Completed { .. },
                        ..
                    })
                )
        })
        .map(|event| event.sequence)
        .collect();
    assert_eq!(completed_after.len(), 2, "{events:#?}");
    assert!(
        compaction.sequence < applied_one
            && applied_one < completed_after[0]
            && completed_after[0] < applied_two
            && applied_two < completed_after[1]
    );
    let texts_after: Vec<_> = events
        .iter()
        .filter(|event| event.sequence > compaction.sequence)
        .filter_map(|event| match &event.kind {
            EventKind::Text(data) => Some(data.delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts_after, ["Echo: QUEUED-ONE", "Echo: QUEUED-TWO"]);
    assert_eq!(
        session
            .line("main")
            .map(|owner| owner.get::<InputSnapshot>())
            .unwrap()
            .unwrap()
            .queued,
        0
    );
    let third_queued = session
        .submit("QUEUED-THREE".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    let final_events = chain_events(&session, "main", ..).await.unwrap();
    let applied_three = final_events
        .iter()
        .find(|event| {
            matches!(
                &event.kind,
                EventKind::InputApplied(data) if data.input_id == third_queued.id
            )
        })
        .expect("third queued input is applied")
        .sequence;
    assert!(applied_three > completed_after[1]);
    let final_texts: Vec<_> = final_events
        .iter()
        .filter(|event| event.sequence > compaction.sequence)
        .filter_map(|event| match &event.kind {
            EventKind::Text(data) => Some(data.delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        final_texts,
        ["Echo: QUEUED-ONE", "Echo: QUEUED-TWO", "Echo: QUEUED-THREE"]
    );
    assert_eq!(
        session
            .line("main")
            .map(|owner| owner.get::<InputSnapshot>())
            .unwrap()
            .unwrap()
            .queued,
        0
    );
    assert_paired(&final_events);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_or_reloading_idle_manual_compaction_delivers_single_and_reloaded_queues() {
    let strategy = Scripted::new(Mode::Cut);
    let reload = StrategyReload::default();
    let agent = MinimalHost::start(&builder_with_strategy(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        strategy.clone(),
        Some(&reload),
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    turns(&session, &[first().as_str(), "second", "third"]).await;

    strategy.hold.store(true, Ordering::SeqCst);
    let single_command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    strategy.entered.notified().await;
    let single = session
        .submit("SINGLE-QUEUED".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    consumed(&session, single.sequence).await;
    session.stop("main", "user stop".into()).await.unwrap();
    until(&session, |events| {
        result_for(events, single_command).is_some()
    })
    .await;
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    let after_single = chain_events(&session, "main", ..).await.unwrap();
    assert!(matches!(
        &result_for(&after_single, single_command).unwrap().outcome,
        ContextCompactionResult::Cancelled { reason } if reason == "user stop"
    ));
    assert!(after_single.iter().any(|event| {
        event.sequence > single_command
            && matches!(&event.kind, EventKind::Text(data) if data.delta == "Echo: SINGLE-QUEUED")
    }));
    assert_eq!(
        session
            .line("main")
            .map(|owner| owner.get::<InputSnapshot>())
            .unwrap()
            .unwrap()
            .queued,
        0
    );

    strategy.hold.store(true, Ordering::SeqCst);
    let reload_command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    strategy.entered.notified().await;
    let first_reload = session
        .submit("RELOAD-ONE".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let second_reload = session
        .submit("RELOAD-TWO".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    consumed(&session, second_reload.sequence).await;
    let view = reload.0.lock().unwrap().last().cloned().unwrap();
    view.restart().await.unwrap();
    until(&session, |events| {
        result_for(events, reload_command).is_some()
    })
    .await;
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    session
        .submit("RELOAD-THREE".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    let final_events = chain_events(&session, "main", ..).await.unwrap();
    let reload_compaction = final_events
        .iter()
        .find(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(data) if data.command == Some(reload_command)
            )
        })
        .unwrap();
    let EventKind::ContextCompaction(reload_data) = &reload_compaction.kind else {
        unreachable!()
    };
    assert!(matches!(
        &reload_data.outcome,
        ContextCompactionResult::Cancelled { reason } if reason == CAPABILITY_RELOADING
    ));
    let applied_first = final_events
        .iter()
        .find(|event| {
            matches!(
                &event.kind,
                EventKind::InputApplied(data) if data.input_id == first_reload.id
            )
        })
        .expect("first reloaded queued input is applied")
        .sequence;
    assert!(applied_first > reload_compaction.sequence);
    let reload_texts: Vec<_> = final_events
        .iter()
        .filter(|event| event.sequence > reload_compaction.sequence)
        .filter_map(|event| match &event.kind {
            EventKind::Text(data) => Some(data.delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        reload_texts,
        ["Echo: RELOAD-ONE", "Echo: RELOAD-TWO", "Echo: RELOAD-THREE"]
    );
    assert_eq!(
        session
            .line("main")
            .map(|owner| owner.get::<InputSnapshot>())
            .unwrap()
            .unwrap()
            .queued,
        0
    );
    assert_paired(&final_events);
    agent.close().await.unwrap();
}
