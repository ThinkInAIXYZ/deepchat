use super::*;
use dim_agent_capabilities::context::block as context_block;
use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_runtime::testing::chain_events;

async fn compact_after_small_turns(
    block: InputBlock,
    replacement: Option<f64>,
) -> (Vec<Arc<AgentEvent>>, usize) {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(3_600.),
            replacement,
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .input(
            InputMessageData {
                blocks: vec![block, context_block::raw("x".repeat(2_400), None)],
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    for index in 0.. {
        assert!(index < 30, "no automatic compaction");
        session
            .submit(format!("small {index}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let cut = events.iter().find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { retain_from, .. },
                ..
            }) => Some(retain_from.clone()),
            _ => None,
        });
        if let Some(cut) = cut {
            let cut = events.iter().position(|event| event.id == cut).unwrap();
            let kept = events[cut..]
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
                .count();
            agent.close().await.unwrap();
            return (events, kept);
        }
    }
    unreachable!()
}

#[tokio::test]
async fn a_cut_on_the_retention_window_boundary_stays_a_legal_cut() {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(3_000.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("x".repeat(1_350), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let mut events = Vec::new();
    for index in 0.. {
        assert!(index < 30, "no automatic compaction");
        session
            .submit(format!("small {index}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        events = chain_events(&session, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(ContextCompactionData {
                    outcome: ContextCompactionResult::Completed { .. },
                    ..
                })
            )
        }) {
            break;
        }
    }
    let starts: Vec<_> = events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
        .collect();
    assert!(
        starts.len() > 2,
        "a later turn start must follow the cut for the window to matter"
    );
    let cut = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { retain_from, .. },
                ..
            }) => Some(retain_from.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        cut, starts[1].id,
        "the second turn's start keeps the tail the rule allows"
    );
    agent.close().await.unwrap();
}

fn first_call_after_compaction(events: &[Arc<AgentEvent>]) -> Arc<ModelRequest> {
    let compaction = events
        .iter()
        .position(|event| matches!(event.kind, EventKind::ContextCompaction(_)))
        .unwrap();
    events[compaction..]
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(data.request.clone()),
            _ => None,
        })
        .unwrap()
}

fn kept_tokens(request: &ModelRequest) -> f64 {
    Context::default().count_tokens(&ModelRequest {
        messages: request.messages[1..].to_vec(),
        ..ModelRequest::new("mock", "echo", Vec::new())
    })
}

#[tokio::test]
async fn retention_keeps_the_longest_tail_the_bound_allows() {
    let block = "k".repeat(400);
    let (events, plain) =
        compact_after_small_turns(context_block::raw(block.clone(), None), None).await;
    assert!(plain > 2, "kept {plain} turns");
    let request = first_call_after_compaction(&events);
    let sent = serde_json::to_string(&request.messages).unwrap();
    assert!(!sent.contains("xxxx") && !sent.contains("kkkk"));
    assert!(
        kept_tokens(&request) <= 0.5 * (4096. - 64.),
        "{:?}",
        request.messages
    );

    let (_, plain) =
        compact_after_small_turns(context_block::raw(block.clone(), None), Some(950.)).await;
    let (events, keyed) = compact_after_small_turns(
        context_block::raw(block.clone(), Some("state".into())),
        Some(950.),
    )
    .await;
    assert!(keyed < plain, "keyed {keyed}, plain {plain}");
    let request = first_call_after_compaction(&events);
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|m| ***m == Message::text(Role::User, &block))
            .count(),
        1
    );
    assert!(
        kept_tokens(&request) <= 0.5 * (4096. - 64.),
        "{:?}",
        request.messages
    );
}

#[tokio::test]
async fn a_tail_that_cannot_fit_the_bound_is_replaced_entirely() {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(3_300.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .input(
            InputMessageData {
                blocks: vec![context_block::raw("k".repeat(200), Some("state".into()))],
                ..InputMessageData::text("x".repeat(1_200), Some(InputMode::Queue))
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    for text in ["z".repeat(800), "w".repeat(800), "final".into()] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    let at = events
        .iter()
        .position(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(ContextCompactionData {
                    outcome: ContextCompactionResult::Completed { .. },
                    ..
                })
            )
        })
        .expect("no automatic compaction");
    let (retain_from, replaced) = match &events[at].kind {
        EventKind::ContextCompaction(ContextCompactionData {
            outcome:
                ContextCompactionResult::Completed {
                    retain_from,
                    diagnostics,
                    ..
                },
            ..
        }) => (retain_from.clone(), diagnostics.entries_replaced),
        _ => unreachable!(),
    };
    let start = events[..at]
        .iter()
        .rposition(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
        .unwrap();
    let cut = events
        .iter()
        .position(|event| event.id == retain_from)
        .unwrap();
    assert!(cut < start, "the cut replaces every event before it");
    let context = ContextHistory {
        checkpoint: None,
        ancestry: Vec::new(),
        positions: events[..at]
            .iter()
            .map(|event| TimelinePosition {
                branch_id: "main".into(),
                sequence: event.sequence,
            })
            .collect(),
        events: events[..at].to_vec(),
    };
    assert_eq!(
        replaced as usize,
        project_context_history(&context).unwrap().len()
    );
    let request = first_call_after_compaction(&events);
    assert_eq!(request.messages.len(), 5, "{:?}", request.messages);
    assert!(
        serde_json::to_string(&request.messages[0])
            .unwrap()
            .contains("<dim-summary>")
    );
    let MessageContent::Text(reply) = &request
        .messages
        .iter()
        .find(|m| m.role == Role::Assistant)
        .unwrap()
        .content
    else {
        panic!("expected a shortened reply")
    };
    let id = reply
        .rsplit_once("[event ")
        .unwrap()
        .1
        .strip_suffix(']')
        .unwrap();
    let result =
        dim_agent_capabilities::agent_loop::narrative::recall::testing::Narrative::new(&events)
            .answer(
                "later",
                serde_json::json!({"open": id}).as_object().unwrap(),
            );
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert!(matches!(result.content, ToolContent::Text(text) if text.contains(&"x".repeat(1200))));
    assert_eq!(*request.messages[3], handoff());
    assert!(
        !serde_json::to_string(&request.messages[1])
            .unwrap()
            .contains("kkkk"),
        "a keyed block is replayed from the baseline, never pinned"
    );
    assert_eq!(
        *request.messages[4],
        Message::text(Role::User, "k".repeat(200))
    );
    assert_eq!(
        *request.messages[2],
        Message::text(Role::User, "z".repeat(800))
    );
    agent.close().await.unwrap();
}

struct ReportedPrompt(f64);
impl ModelDriver for ReportedPrompt {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let usage = Usage {
            prompt_tokens: self.0,
            completion_tokens: 1.,
            total_tokens: self.0 + 1.,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            cost: None,
            currency: None,
        };
        Box::pin(async move {
            let stream = EchoModel
                .invoke(request, ModelConnection::Local, cancel)
                .await?;
            Ok(
                Box::pin(stream.chain(futures_util::stream::once(async move {
                    Ok(ModelChunk::Usage(usage))
                }))) as ModelStream,
            )
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_compares_the_provider_baseline_estimate_with_the_input_budget() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for (prompt, recovers) in [(4_000., true), (2_000., false)] {
            let store = Arc::new(MemoryTimelineStore::default());
            store
                .create_session("provider-recovery", &SessionConfig::default())
                .await
                .unwrap();
            let timeline = Timeline::new(
                Ctx::root().unwrap(),
                TimelineKey {
                    session_id: "provider-recovery".into(),
                    branch_id: "main".into(),
                },
                vec![],
                store.clone(),
            );
            timeline
                .append(
                    EventKind::ContextConfigured(ContextConfiguredData {
                        timeline: "main".into(),
                        revision: "fixture".into(),
                        previous: None,
                        prompt: None,
                        settings: Box::new(ModelConfiguration {
                            provider_id: "mock".into(),
                            model_id: "echo".into(),
                            capability_snapshot: None,
                            tools: Some(vec![]),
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
            dim_agent_runtime::core::close_timeline(&timeline)
                .await
                .unwrap();
            let mut profile = builder(Arc::new(ReportedPrompt(prompt)));
            profile.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
            let agent = MinimalHost::start(&profile).await.unwrap();
            let session = agent
                .restore_session("provider-recovery".into(), Default::default())
                .await
                .unwrap();
            for text in ["x".repeat(1_500), "second".into()] {
                session
                    .submit(text, InputMode::Queue, "main")
                    .await
                    .unwrap();
                session.idle("main").await.unwrap();
            }
            let events = chain_events(&session, "main", ..).await.unwrap();
            assert!(
                events.iter().all(|event| !matches!(
                    &event.kind,
                    EventKind::ModelOutputEnd(ModelOutputEndData {
                        outcome: ModelOutputOutcome::Failed { .. },
                        ..
                    })
                )),
                "local budget recovery must not publish an intermediate failure"
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event.kind, EventKind::ContextPrepare(_)))
                    .count(),
                2,
                "local budget recovery stays in the original preparation"
            );
            let budget = events
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::ContextBudget(data) => Some(data),
                    _ => None,
                })
                .nth(1)
                .unwrap();
            assert_eq!(budget.baseline_source, BaselineSource::ProviderBaseline);
            assert_eq!(
                budget.estimated_input_tokens > 4096. - 64.,
                recovers,
                "{budget:?}"
            );
            let starts: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::ContextCompactionStart(data) => Some(data.trigger),
                    _ => None,
                })
                .collect();
            if recovers {
                assert_eq!(
                    starts,
                    [CompactionTrigger::ProviderOutputBudgetExhausted],
                    "prompt={prompt}"
                );
                assert!(events.iter().any(|event| matches!(
                    &event.kind,
                    EventKind::ContextCompaction(ContextCompactionData {
                        outcome: ContextCompactionResult::Completed { .. },
                        ..
                    })
                )));
            } else {
                assert!(starts.is_empty(), "prompt={prompt}");
            }
            assert!(
                events
                    .iter()
                    .filter_map(|event| match &event.kind {
                        EventKind::TurnEnd(data) => Some(&data.outcome),
                        _ => None,
                    })
                    .all(|outcome| matches!(outcome, TurnOutcome::Completed { .. })),
                "prompt={prompt}"
            );
            agent.close().await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn automatic_compaction_waits_for_a_quarter_of_the_budget_of_new_history() {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(900.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let starts = |events: &[Arc<AgentEvent>]| {
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
            .count()
    };
    session
        .input(
            InputMessageData {
                user: InputMessageData::text("x".repeat(400), None).user,
                ..transcript_input("r".repeat(1_500))
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Completed { .. },
            ..
        })
    )));
    assert_eq!(starts(&events), 1);

    session
        .submit("y".repeat(200), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        starts(&events),
        1,
        "no automatic repeat on the same history"
    );

    session
        .submit("z".repeat(400), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(starts(&events), 2, "the quarter of new history is reached");
    agent.close().await.unwrap();
}

async fn compact_marked(
    window: f64,
    output: f64,
    threshold: f64,
    block: usize,
    keyed: bool,
) -> Vec<Arc<AgentEvent>> {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(threshold),
            window,
            output,
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .input(
            InputMessageData {
                blocks: vec![
                    context_block::raw("r".repeat(2_000), None),
                    context_block::raw("k".repeat(block), keyed.then(|| "state".to_owned())),
                ],
                ..InputMessageData::text("x".repeat(200), Some(InputMode::Queue))
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    for index in 0..30 {
        let events = chain_events(&session, "main", ..).await.unwrap();

        if events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(ContextCompactionData {
                    outcome: ContextCompactionResult::Completed { .. },
                    ..
                })
            )
        }) {
            agent.close().await.unwrap();
            return events;
        }
        session
            .submit(format!("small {index}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    panic!("no automatic compaction");
}

fn completed_mark(events: &[Arc<AgentEvent>]) -> Option<InsufficientSpace> {
    events.iter().find_map(|event| match &event.kind {
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Completed { diagnostics, .. },
            ..
        }) => diagnostics.insufficient_space.clone(),
        _ => None,
    })
}

#[tokio::test]
async fn a_compaction_whose_resident_parts_exceed_half_the_budget_is_marked() {
    let events = compact_marked(32_000., 8_000., 15_500., 12_400, true).await;
    let mark = completed_mark(&events).expect("a mark");
    assert_eq!(mark.parts[0].part, InsufficientSpacePartName::KeyedBaseline);
    assert!(mark.parts[0].tokens > 12_000., "{:?}", mark.parts);
    assert!(mark.parts.iter().all(|part| part.tokens > 1_000.));

    let events = compact_marked(200_000., 64_000., 60_600., 60_000, false).await;
    assert!(completed_mark(&events).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_that_overshoots_the_budget_fails_the_recovery_request() {
    let budget = 8_192. - 2_048.;
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            window: 8_192.,
            output: 2_048.,
            summary: Some(Box::leak("s".repeat(5_553).into_boxed_str())),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .input(transcript_input("x".repeat(8_000)), "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let starts = events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
        .count();
    assert_eq!(starts, 1, "budget recovery compacts once, and never again");
    let mark = completed_mark(&events).expect("the completed compaction is marked");
    assert_eq!(mark.parts[0].part, InsufficientSpacePartName::Summary);
    let tokens = mark.parts[0].tokens;
    assert!(tokens > budget / 2., "{tokens}");
    let error = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::TurnEnd(data) => match &data.outcome {
                TurnOutcome::Failed { error } => Some(error.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("the turn failed");
    assert!(
        error.contains("Context recovery could not fit the request"),
        "{error}"
    );
    assert!(
        error.contains(&format!("summary {tokens:.0} tokens")),
        "{error}"
    );
    let kept = manual_compaction::projected(&session, "main").await;
    let messages = serde_json::to_vec(&kept).unwrap().len() - 2;
    assert!(
        error.contains(&format!("messages {messages} tokens")),
        "{error}"
    );
    let failure = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => match &data.outcome {
                ModelOutputOutcome::Failed { failure, .. } => failure.as_deref(),
                _ => None,
            },
            _ => None,
        })
        .expect("a local overflow has a safe display reason");
    assert_eq!(failure.kind, ModelFailureKind::ContextTooLong);
    assert_eq!((failure.attempts, failure.waited_ms), (0, 0));
    let (failed, facts) = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => match &data.outcome {
                ModelOutputOutcome::Failed { error, budget, .. } => {
                    Some((error.clone(), budget.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .expect("the recovered request failed");
    assert!(
        failed.contains("Context recovery could not fit"),
        "{failed}"
    );
    assert!(
        facts.is_none(),
        "terminal recovery failure must not request another recovery"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ModelOutputEnd(_)))
            .count(),
        1,
        "only the terminal recovery failure is published"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_branch_regrows_from_its_own_history() {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(EchoModel),
        HistoryRenderer::default(),
        Context {
            threshold: Some(3_000.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    for text in ["p".repeat(1_500), "q".repeat(100)] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                &event.kind,
                EventKind::ContextCompaction(ContextCompactionData {
                    outcome: ContextCompactionResult::Completed { .. },
                    ..
                })
            ))
            .count(),
        1,
        "the parent compacts once"
    );
    let at = session.sequence("main").unwrap();
    let child = session
        .branch(
            "main".into(),
            at,
            BranchOptions {
                prompt: "child".into(),
                source: BranchSource::Host {
                    operation_id: "test-branch".into(),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    session.idle(&child).await.unwrap();
    session
        .submit("c".repeat(1_000), InputMode::Queue, &child)
        .await
        .unwrap();
    session.idle(&child).await.unwrap();
    let child_events = chain_events(&session, &child, ..).await.unwrap();
    let budget = child_events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data.estimated_input_tokens),
            _ => None,
        })
        .expect("the child's preparation");
    let inherited = events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ContextCompactionStart(_)))
        .count();
    let starts: Vec<_> = child_events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompactionStart(data) => Some(data.trigger),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts.len(),
        inherited + 1,
        "the child compacts on the history it wrote: {starts:?} at {budget}"
    );
    assert_eq!(
        starts.last(),
        Some(&CompactionTrigger::Threshold),
        "at the threshold, without overflow recovery"
    );
    assert!(
        (3_000.0..=4_032.0).contains(&budget),
        "the estimate reaches the threshold within the input budget: {budget}"
    );
    agent.close().await.unwrap();
}
struct BudgetAfterSummary(AtomicUsize);
impl ModelDriver for BudgetAfterSummary {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarized = request.messages.first().is_some_and(|message| {
            matches!(&message.content, MessageContent::Text(text) if text.contains("<dim-summary>"))
        });
        if summarized && self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            return Box::pin(async {
                Err(HostError::Failed {
                    kind: HostErrorKind::Other,
                    message: "Provider output budget exhausted".into(),
                    model: None,
                    presentation: None,
                    budget: Some(ProviderOutputBudgetFacts {
                        input_tokens: 800.,
                        context_window: 1000.,
                        requested_max_tokens: 400.,
                        allowed_max_tokens: 200.,
                        ratio: 1.,
                    }),
                })
            });
        }
        EchoModel.invoke(request, connection, cancel)
    }
}

#[tokio::test]
async fn a_budget_retry_reuses_a_cut_before_the_latest_turn_start() {
    let agent = MinimalHost::start(&builder_with_context(
        Arc::new(BudgetAfterSummary(AtomicUsize::new(0))),
        HistoryRenderer::default(),
        Context {
            threshold: Some(3_000.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("x".repeat(1_200), InputMode::Queue, "main")
        .await
        .unwrap();
    for index in 0..12 {
        session
            .submit(format!("small {index}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    let first = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome:
                    ContextCompactionResult::Completed {
                        retain_from,
                        diagnostics,
                        ..
                    },
                through,
                ..
            }) => Some((
                event.sequence,
                *through,
                retain_from.clone(),
                diagnostics.clone(),
            )),
            _ => None,
        })
        .expect("a threshold compaction");
    let cut = events
        .iter()
        .position(|event| event.id == first.2)
        .expect("the cut is an event");
    let later = events[cut..]
        .iter()
        .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
        .count();
    assert!(
        later > 0,
        "the cut is an earlier turn start, not the latest: {later} later starts"
    );
    let projected = first
        .3
        .estimated_output_tokens
        .expect("the compaction projected a request");

    let retry = events
        .iter()
        .filter(|event| event.sequence > first.0)
        .find_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) if data.recovery.is_some() => Some(data),
            _ => None,
        })
        .expect("a budget-recovery retry");
    assert_eq!(
        retry.through, first.1,
        "the retry prepares at the compaction's boundary"
    );
    let estimate = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextBudget(data) if data.request_id == retry.request_id => {
                Some(data.estimated_input_tokens)
            }
            _ => None,
        })
        .expect("the retry's budget");
    assert_eq!(
        estimate, projected,
        "the retry estimated the compacted request, not the branch's history"
    );
    assert!(
        events.iter().any(
            |event| matches!(&event.kind, EventKind::ContextCompactionStart(data)
                if event.sequence > first.0
                    && data.trigger == CompactionTrigger::ProviderOutputBudgetExhausted)
        ),
        "the retry's own recovery step"
    );
    agent.close().await.unwrap();
}
