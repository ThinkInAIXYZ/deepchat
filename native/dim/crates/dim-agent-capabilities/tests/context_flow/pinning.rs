use super::*;
use dim_agent_capabilities::context::block as context_block;
use dim_agent_capabilities::history::summary_message;
use dim_agent_runtime::testing::chain_events;

#[derive(Default)]
struct ToolWait {
    text: std::sync::Mutex<String>,
    waits: AtomicUsize,
}
impl ModelDriver for ToolWait {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let asks = matches!(&request.messages.last().unwrap().content,
            MessageContent::Text(text) if text == "use the tool")
            && self.waits.fetch_add(1, Ordering::SeqCst) < 2;
        Box::pin(async move {
            if !asks {
                return EchoModel.invoke(request, connection, cancel).await;
            }
            let text = self.text.lock().unwrap().clone();
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "tool".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "wait-call".into(),
                    name: "wait".into(),
                }),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "wait-call".into(),
                    name: "wait".into(),
                    input: serde_json::from_value(
                        serde_json::json!({ "millis": 300, "text": text }),
                    )
                    .unwrap(),
                })),
                Ok(ModelChunk::MessageStop {
                    message_id: "tool".into(),
                    reason: ModelStopReason::ToolUse,
                }),
            ])) as ModelStream)
        })
    }
}

async fn turn_with_steer(session: &dim_agent_runtime::Session, steer: &str) {
    session
        .submit("use the tool".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let events = chain_events(session, "main", ..).await.unwrap();
            if events
                .iter()
                .any(|event| matches!(event.kind, EventKind::ToolCall(_)))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the tool call starts");
    session
        .submit(steer.into(), InputMode::Steer, "main")
        .await
        .unwrap();
}

async fn tool_session(
    model: Arc<ToolWait>,
    threshold: f64,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let agent = MinimalHost::start(&builder_with_context(
        model,
        HistoryRenderer::default(),
        Context {
            threshold: Some(threshold),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["wait".into()]),
                permission_policy: dim_agent_runtime::PermissionPolicy {
                    preset: dim_agent_runtime::PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    (agent, session)
}

fn configured(model: Arc<dyn ModelDriver>, context: Context) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(model)))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(context)))))
        .session_value(Arc::new(CompactionStrategyHost(Some(Arc::new(context)))))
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
    builder
}

fn completed(
    events: &[Arc<AgentEvent>],
) -> (
    &ContextCompactionData,
    Vec<Message>,
    Option<ReplacementParts>,
) {
    let data = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data)
                if matches!(data.outcome, ContextCompactionResult::Completed { .. }) =>
            {
                Some(data)
            }
            _ => None,
        })
        .expect("no completed compaction");
    let ContextCompactionResult::Completed {
        replacement,
        replacement_parts,
        ..
    } = &data.outcome
    else {
        unreachable!()
    };
    (data, replacement.clone(), *replacement_parts)
}

#[tokio::test]
async fn a_cut_inside_the_running_turn_pins_its_input_verbatim() {
    let model = Arc::new(ToolWait::default());
    *model.text.lock().unwrap() = "t".repeat(2_000);
    let (agent, session) = tool_session(model, 3_000.).await;
    session
        .submit("use the tool".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (_, replacement, parts) = completed(&events);
    assert_eq!(replacement.len(), 3, "{replacement:?}");
    assert_eq!(replacement[0], summary_message("short"));
    assert_eq!(
        replacement[1],
        Message::text(Role::User, "use the tool"),
        "the running turn's input is pinned verbatim"
    );
    assert_eq!(
        parts,
        Some(ReplacementParts {
            strategy: 1,
            digest: 0
        })
    );
    let at = events
        .iter()
        .position(|event| {
            matches!(&event.kind, EventKind::ContextCompaction(data)
                if matches!(data.outcome, ContextCompactionResult::Completed { .. }))
        })
        .unwrap();
    let call = events[at..]
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .expect("the request after the compaction");
    assert_eq!(
        call.messages[0].as_ref(),
        &summary_message("short"),
        "the pin follows the summary"
    );
    assert_eq!(
        call.messages[1].as_ref(),
        &Message::text(Role::User, "use the tool")
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_that_joined_the_turn_is_pinned_in_order() {
    let model = Arc::new(ToolWait::default());
    *model.text.lock().unwrap() = "t".repeat(1_200);
    let (agent, session) = tool_session(model, 3_000.).await;
    turn_with_steer(&session, "use the tool").await;
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (_, replacement, parts) = completed(&events);
    assert_eq!(replacement.len(), 4, "{replacement:?}");
    assert_eq!(replacement[0], summary_message("short"));
    assert_eq!(
        replacement[1],
        Message::text(Role::User, "use the tool"),
        "the turn's first input comes first"
    );
    assert_eq!(
        replacement[2],
        Message::text(Role::User, "use the tool"),
        "the steer that joined the turn follows it"
    );
    assert_eq!(
        parts,
        Some(ReplacementParts {
            strategy: 1,
            digest: 0
        })
    );
    agent.close().await.unwrap();
}

#[derive(Default)]
struct WaitOnInput {
    text: String,
    asked: std::sync::Mutex<std::collections::HashSet<String>>,
}
impl ModelDriver for WaitOnInput {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let asked = match &request.messages.last().unwrap().content {
            MessageContent::Text(text) if text.starts_with("run ") => {
                self.asked.lock().unwrap().insert(text.clone())
            }
            _ => false,
        };
        let text = self.text.clone();
        let request = request.clone();
        Box::pin(async move {
            if !asked {
                return EchoModel.invoke(request, connection, cancel).await;
            }
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "tool".into(),
                }),
                Ok(ModelChunk::Thinking("private notes".into())),
                Ok(ModelChunk::ThinkingEnd {
                    thinking: "private notes".into(),
                }),
                Ok(ModelChunk::Text("Checking now".into())),
                Ok(ModelChunk::TextEnd),
                Ok(ModelChunk::ToolStart {
                    id: "wait-call".into(),
                    name: "wait".into(),
                }),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "wait-call".into(),
                    name: "wait".into(),
                    input: serde_json::from_value(
                        serde_json::json!({ "millis": 300, "text": text }),
                    )
                    .unwrap(),
                })),
                Ok(ModelChunk::MessageStop {
                    message_id: "tool".into(),
                    reason: ModelStopReason::ToolUse,
                }),
            ])) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_input_consumed_at_the_next_turns_start_is_pinned() {
    let model = Arc::new(WaitOnInput {
        text: "t".repeat(4_000),
        ..Default::default()
    });
    let agent = MinimalHost::start(&builder_with_context(
        model,
        HistoryRenderer::default(),
        Context {
            threshold: Some(3_000.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["wait".into()]),
                permission_policy: dim_agent_runtime::PermissionPolicy {
                    preset: dim_agent_runtime::PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    session
        .submit("run one".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events
                .iter()
                .any(|event| matches!(event.kind, EventKind::ToolCall(_)))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first turn runs");
    session
        .submit("run two".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let input = queued(&events, "run two");
    let consumed = events
        .iter()
        .position(
            |event| matches!(&event.kind, EventKind::InputConsumed(data) if data.input_id == input),
        )
        .expect("the second turn consumes the queued input");
    let start = events[..consumed]
        .iter()
        .rposition(|event| matches!(event.kind, EventKind::TurnStart(_)))
        .expect("the second turn started");
    assert!(
        events[start..consumed]
            .iter()
            .all(|event| !matches!(event.kind, EventKind::InputMessage(_))),
        "the queued input's message precedes the turn's start"
    );
    let first = &replacements(&events)[0];
    assert_eq!(
        first,
        &[
            summary_message("short"),
            Message::text(Role::User, "run one"),
            Message::text(Role::Assistant, "Checking now"),
            handoff()
        ]
    );
    for event in &events {
        if let EventKind::ModelCall(data) = &event.kind {
            assert!(!data.request.messages.windows(2).any(|messages| {
                messages
                    .iter()
                    .all(|message| message.role == Role::Assistant)
            }));
        }
    }
    let pinned = replacements(&events)
        .into_iter()
        .flatten()
        .any(|message| serde_json::to_string(&message).unwrap().contains("run two"));
    assert!(pinned, "a cut inside the turn pins the queued input");
    agent.close().await.unwrap();
}

fn queued(events: &[Arc<AgentEvent>], text: &str) -> String {
    events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::InputMessage(InputMessageData {
                user: Some(user), ..
            }) if user.content.iter().any(
                |block| matches!(block, ContentBlock::Text { text: block } if block == text),
            ) =>
            {
                Some(event.id.clone())
            }
            _ => None,
        })
        .expect("the queued input")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_input_consumed_at_the_cut_is_not_duplicated() {
    let model = Arc::new(ToolWait::default());
    *model.text.lock().unwrap() = "t".repeat(2_000);
    let (agent, session) = tool_session(model, 3_000.).await;
    turn_with_steer(&session, "STEER-MARKER").await;
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (_, replacement, parts) = completed(&events);
    assert_eq!(
        replacement,
        vec![
            summary_message("short"),
            Message::text(Role::User, "use the tool"),
            handoff(),
        ],
        "the input before the cut is pinned; the steer at it is not"
    );
    assert_eq!(
        parts,
        Some(ReplacementParts {
            strategy: 1,
            digest: 0
        })
    );
    let at = events
        .iter()
        .position(|event| {
            matches!(&event.kind, EventKind::ContextCompaction(data)
                if matches!(data.outcome, ContextCompactionResult::Completed { .. }))
        })
        .unwrap();
    let call = events[at..]
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .expect("the request after the compaction");
    let occurrences = call
        .messages
        .iter()
        .filter(|message| {
            serde_json::to_string(message.as_ref())
                .unwrap()
                .contains("STEER-MARKER")
        })
        .count();
    assert_eq!(occurrences, 1, "{:?}", call.messages);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_compaction_keeps_earlier_requests_and_the_complete_latest_turn() {
    let agent = MinimalHost::start(&configured(Arc::new(EchoModel), Context::default()))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    for text in ["x".repeat(1_500), "second".into()] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::agent_loop::AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events.iter().any(|event| {
                matches!(&event.kind,
                    EventKind::ContextCompaction(data) if data.command == Some(command))
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (data, replacement, parts) = completed(&events);
    assert_eq!(data.command, Some(command));
    assert_eq!(replacement.len(), 3);
    assert_eq!(replacement[0], summary_message("short"));
    assert_eq!(
        parts,
        Some(ReplacementParts {
            strategy: 1,
            digest: 0
        })
    );
    let pin = text(&replacement[1..replacement.len() - 1]);
    assert!(pin.contains("xxx") && pin.contains("[input "));
    let projected = super::manual_compaction::projected(&session, "main").await;
    assert_eq!(&projected[..3], replacement);
    assert_eq!(projected[3], Message::text(Role::User, "second"));
    assert_eq!(projected[4].role, Role::Assistant);
    assert_eq!(projected.len(), 5);
    agent.close().await.unwrap();
}

const MARKED: &str = "MARKED-INPUT-0001";

struct WaitCycles {
    cycles: usize,
    calls: AtomicUsize,
    text: String,
}
impl ModelDriver for WaitCycles {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let done = self.calls.fetch_add(1, Ordering::SeqCst);
        let (cycles, text) = (self.cycles, self.text.clone());
        Box::pin(async move {
            if done >= cycles {
                return EchoModel.invoke(request, connection, cancel).await;
            }
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "tool".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "wait-call".into(),
                    name: "wait".into(),
                }),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "wait-call".into(),
                    name: "wait".into(),
                    input: serde_json::from_value(
                        serde_json::json!({ "millis": 300, "text": text }),
                    )
                    .unwrap(),
                })),
                Ok(ModelChunk::MessageStop {
                    message_id: "tool".into(),
                    reason: ModelStopReason::ToolUse,
                }),
            ])) as ModelStream)
        })
    }
}

async fn cycles_session(
    cycles: usize,
    planned: Option<f64>,
    renderer: HistoryRenderer,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let model = Arc::new(WaitCycles {
        cycles,
        calls: AtomicUsize::new(0),
        text: "p".repeat(700),
    });
    let agent = MinimalHost::start(&builder_with_context(
        model,
        renderer,
        Context {
            threshold: Some(3_000.),
            replacement: planned,
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["wait".into()]),
                permission_policy: dim_agent_runtime::PermissionPolicy {
                    preset: dim_agent_runtime::PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    (agent, session)
}

fn replacements(events: &[Arc<AgentEvent>]) -> Vec<Vec<Message>> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { replacement, .. },
                ..
            }) => Some(replacement.clone()),
            _ => None,
        })
        .collect()
}

fn steer() -> String {
    format!("STEER-MARKER {}", "s".repeat(260))
}

fn text(messages: &[Message]) -> String {
    serde_json::to_string(messages).unwrap()
}

pub(super) async fn until(
    session: &dim_agent_runtime::Session,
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
                panic!("the branch closed before the expected event");
            }
        }
    })
    .await
    .expect("the expected event")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_turns_pins_do_not_depend_on_a_snapshot() {
    let run = |renderer| async move {
        let (agent, session) = cycles_session(6, None, renderer).await;
        session
            .submit(MARKED.into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        agent.close().await.unwrap();
        replacements(&events)
    };
    let cached = run(HistoryRenderer::default()).await;
    let replayed = run(HistoryRenderer {
        encode_checkpoint: |_, _| Err("snapshot encoding disabled".into()),
        ..HistoryRenderer::default()
    })
    .await;
    assert_eq!(cached, replayed, "a snapshot is only a cache");
    assert!(cached.len() >= 2, "the turn compacts twice: {cached:?}");
    assert!(
        cached.iter().all(
            |replacement| replacement
                .iter()
                .any(|message| serde_json::to_string(message).unwrap().contains(MARKED))
        ),
        "the running turn's input is pinned by every compaction: {cached:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_after_a_compaction_is_pinned_after_the_carried_pin() {
    let (agent, session) = cycles_session(8, Some(1_300.), HistoryRenderer::default()).await;
    session
        .submit(MARKED.into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let events = until(&session, |events| !replacements(events).is_empty()).await;
    let at = events.len();
    until(&session, |events| {
        events[at..]
            .iter()
            .any(|event| matches!(event.kind, EventKind::ToolCall(_)))
    })
    .await;
    session
        .submit(steer(), InputMode::Steer, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let all = replacements(&events);
    let second = all
        .iter()
        .find(|replacement| text(replacement).contains("STEER-MARKER"))
        .unwrap_or_else(|| panic!("a compaction after the steer: {all:?}"));
    assert_eq!(second[0], summary_message("short"));
    let carried = second
        .iter()
        .position(|message| text(std::slice::from_ref(message)).contains(MARKED))
        .expect("the carried pin");
    let steer = second
        .iter()
        .position(|message| text(std::slice::from_ref(message)).contains("STEER-MARKER"))
        .expect("the steer's pin");
    assert_eq!(
        (carried, steer),
        (1, 2),
        "the carried pin comes first, then the steer the turn consumed since: {second:?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merged_pin_over_the_share_keeps_each_inputs_handle() {
    let (agent, session) = cycles_session(8, Some(1_300.), HistoryRenderer::default()).await;
    session
        .submit(
            format!("{MARKED} {}", "m".repeat(800)),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    let events = until(&session, |events| !replacements(events).is_empty()).await;
    let at = events.len();
    until(&session, |events| {
        events[at..]
            .iter()
            .any(|event| matches!(event.kind, EventKind::ToolCall(_)))
    })
    .await;
    let steer = format!("STEER-MARKER {}", "s".repeat(210));
    session
        .submit(steer.clone(), InputMode::Steer, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let all = replacements(&events);
    let second = all
        .iter()
        .find(|replacement| text(replacement).contains("STEER-MARKER"))
        .unwrap_or_else(|| panic!("a compaction after the steer: {all:?}"));
    let ids: Vec<String> = events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::InputMessage(_)))
        .map(|event| event.id.clone())
        .collect();
    assert_eq!(second.len(), 4, "{second:?}");
    assert_eq!(second[0], summary_message("short"));
    let carried = serde_json::to_string(&second[1]).unwrap();

    assert!(
        carried.contains(MARKED),
        "the carried pin keeps its head: {carried}"
    );
    assert!(
        carried.contains(&format!("[input {}]", ids[0])),
        "the carried pin names its own input: {carried}"
    );
    assert_eq!(second[2], Message::text(Role::User, steer));
    assert!(events.iter().any(|e| matches!(&e.kind, EventKind::ContextCompaction(ContextCompactionData {
        outcome: ContextCompactionResult::Completed { replacement, pinned_inputs: Some(pins), .. }, ..
    }) if replacement == second && pins == &ids)));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pinned_share_scales_with_the_compaction_budget() {
    let model = Arc::new(WaitCycles {
        cycles: 4,
        calls: AtomicUsize::new(0),
        text: "t".repeat(700),
    });
    let agent = MinimalHost::start(&builder_with_context(
        model,
        HistoryRenderer::default(),
        Context {
            threshold: Some(500.),
            compaction: 2_800.,
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["wait".into()]),
                permission_policy: dim_agent_runtime::PermissionPolicy {
                    preset: dim_agent_runtime::PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let input = format!("PINHEAD{}PINEND", "q".repeat(700));
    session
        .submit(input.clone(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Completed { diagnostics, .. }, ..
        }) if diagnostics.trigger == CompactionTrigger::Threshold
    )));
    let first = replacements(&events)
        .first()
        .cloned()
        .expect("at least one compaction");
    let pin = first
        .iter()
        .find(|message| serde_json::to_string(message).unwrap().contains("PINHEAD"))
        .expect("the running turn's input is pinned");
    assert_ne!(
        *pin,
        Message::text(Role::User, &input),
        "the pin is truncated at the compaction budget's share"
    );
    let rendered = serde_json::to_string(pin).unwrap();
    assert!(
        rendered.contains("[input "),
        "the truncated pin keeps a handle to its input: {rendered}"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn repeated_compaction_keeps_only_operator_blocks_and_the_latest_reply_in_order() {
    let context = Context {
        window: 32_000.,
        output: 16_000.,
        threshold: Some(12_800.),
        ..Context::default()
    };
    let model = super::digest::Script::replies(&[
        "ready",
        "Echo: start",
        "Echo: step 1",
        "Echo: step 2",
        "Echo: step 3",
    ]);
    let agent = MinimalHost::start(&configured(model, context))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let typed = "<dim-skill>typed</dim-skill>";
    let mut input = InputMessageData::text(typed, Some(InputMode::Queue));
    for tag in ["dim-skill", "dim-hooks", "dim-thread"] {
        input
            .user
            .as_mut()
            .unwrap()
            .content
            .push(ContentBlock::Text {
                text: format!("<{tag}>injected</{tag}>"),
            });
    }
    session.input(input, "main").await.unwrap();
    session.idle("main").await.unwrap();
    session
        .submit("start".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    for n in 1..=3 {
        let mut input = InputMessageData::text(format!("step {n}"), Some(InputMode::Queue));
        input.blocks = [
            "notification",
            "agent-report",
            "shell-input",
            "goal",
            "scheduler",
            "hooks",
        ]
        .map(|tag| context_block::raw(format!("<dim-{tag}>injected</dim-{tag}>"), None))
        .into();
        input
            .blocks
            .push(context_block::raw("r".repeat(13_000), None));
        session.input(input, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let all = replacements(&events);
        assert_eq!(all.len(), n);
        let after = all.last().unwrap();
        let mut expected = vec![
            Message::text(Role::User, typed),
            Message::text(Role::User, "start"),
        ];
        expected.extend((1..n).map(|i| Message::text(Role::User, format!("step {i}"))));
        let last = if n == 1 {
            "start".into()
        } else {
            format!("step {}", n - 1)
        };
        expected.push(Message::text(Role::Assistant, format!("Echo: {last}")));
        expected.push(Message::text(Role::User, format!("step {n}")));
        assert_eq!(after.last(), Some(&handoff()));
        assert_eq!(&after[1..after.len() - 1], expected);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::InputMessage(_)))
                .count(),
            2 + n
        );
        let projected = super::manual_compaction::projected(&session, "main").await;
        let context = HistoryRenderer::default()
            .replay_context(
                session.line_of("main").unwrap().timeline(),
                session.sequence("main").unwrap(),
            )
            .await
            .unwrap();
        let history = project_context_history(&context).unwrap();
        let replay = dim_agent_capabilities::history::context_messages(&context, &history);
        assert_eq!(
            serde_json::to_vec(&replay).unwrap(),
            serde_json::to_vec(&projected).unwrap()
        );
        assert_eq!(&projected[..after.len()], after);
        assert!(!text(&projected).contains("injected"));
        assert_eq!(text(&projected).matches(typed).count(), 1);
        assert!(
            !projected
                .windows(2)
                .any(|pair| pair.iter().all(|m| m.role == Role::Assistant))
        );
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn only_the_runtime_handoff_expires_when_the_model_quotes_it() {
    let context = Context {
        window: 32_000.,
        output: 16_000.,
        threshold: Some(12_800.),
        ..Context::default()
    };
    let agent = MinimalHost::start(&configured(Arc::new(EchoModel), context))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    for request in ["first", "second"] {
        let mut input = InputMessageData::text(request, Some(InputMode::Queue));
        input
            .blocks
            .push(context_block::raw("r".repeat(13_000), None));
        session.input(input, "main").await.unwrap();
        session.idle("main").await.unwrap();
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    let all = replacements(&events);
    assert_eq!(all.len(), 2);
    let MessageContent::Text(reminder) = handoff().content else {
        unreachable!()
    };
    assert_eq!(
        &all[1][1..],
        &[
            Message::text(Role::User, "first"),
            Message::text(Role::Assistant, format!("Echo: {reminder}")),
            Message::text(Role::User, "second"),
            handoff(),
        ]
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn planning_counts_cross_turn_inputs_at_both_window_sizes() {
    for (window, output, limit) in [(32_000., 16_000., 4_000.), (272_000., 128_000., 32_000.)] {
        let context = Context {
            window,
            output,
            threshold: Some(window),
            ..Context::default()
        };
        let agent = MinimalHost::start(&configured(Arc::new(EchoModel), context))
            .await
            .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let long = format!("begin{}end", "字".repeat(limit as usize / 2));
        let mut original = InputMessageData::text(&long, Some(InputMode::Queue));
        original.blocks.push(context_block::raw(
            "k".repeat((context.compaction_budget() * 0.08) as usize),
            Some("state".into()),
        ));
        session.input(original, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let tail = "tail".repeat((context.compaction_budget() * 0.027) as usize);
        session
            .submit(tail.clone(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let command = session
            .line("main")
            .unwrap()
            .service::<AgentLoop>()
            .unwrap()
            .compact()
            .unwrap();
        let events = until(&session, |events| {
            events.iter().any(|e|
            matches!(&e.kind, EventKind::ContextCompaction(d) if d.command == Some(command)))
        })
        .await;
        let (data, replacement, parts) = completed(&events);
        let ContextCompactionResult::Completed { diagnostics, .. } = &data.outcome else {
            unreachable!()
        };
        assert_eq!(diagnostics.model_call_count, 1);
        assert!(diagnostics.estimated_output_tokens.unwrap() <= context.compaction_budget() / 2.);
        let parts = parts.unwrap();
        let kept = &replacement[(parts.strategy + parts.digest) as usize..replacement.len() - 1];
        assert_eq!(kept.last(), Some(&Message::text(Role::User, tail)));
        let tokens = context.count_tokens(&ModelRequest::new("", "", kept.to_vec())) - 2.;
        assert!(tokens <= limit && tokens > limit - 16., "{tokens}");
        let pin = text(kept);
        assert!(
            pin.contains("begin")
                && pin.contains("end")
                && pin.contains(&format!("[input {}]", queued(&events, &long)))
        );
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_compacted_image_from_an_earlier_turn_is_not_the_current_input() {
    let driver = Arc::new(WaitCycles {
        cycles: 3,
        calls: AtomicUsize::new(3),
        text: "output".repeat(160),
    });
    let agent = MinimalHost::start(&configured(
        driver.clone(),
        Context {
            threshold: Some(2_800.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let mut original = InputMessageData::text("image", Some(InputMode::Queue));
    original
        .user
        .as_mut()
        .unwrap()
        .content
        .push(ContentBlock::Image {
            source: ImageSource {
                file_id: None,
                source_type: ImageSourceType::Base64,
                media_type: "image/gif".into(),
                data: Some("R0lGODlhAQABAIAAAAUEBA==".into()),
                url: None,
            },
        });
    original
        .user
        .as_mut()
        .unwrap()
        .content
        .push(ContentBlock::Text {
            text: "<dim-skill>extra</dim-skill>".into(),
        });
    original.web_search = Some(true);
    for current in [false, true] {
        let session = agent
            .create_session(
                SessionConfig {
                    tools: Some(vec!["wait".into()]),
                    permission_policy: dim_agent_runtime::PermissionPolicy {
                        preset: dim_agent_runtime::PermissionPreset::FullAccess,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        let input = if current {
            original.clone()
        } else {
            session.input(original.clone(), "main").await.unwrap();
            session.idle("main").await.unwrap();
            transcript_input("background update")
        };
        driver.calls.store(0, Ordering::SeqCst);
        session.input(input, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let (_, replacement, _) = completed(&events);
        assert!(replacement.iter().any(|message| matches!(&message.content,
        MessageContent::Parts(parts) if parts.iter().any(|part| matches!(part, MessagePart::Image {..})))));
        let next = events
            .iter()
            .skip_while(|e| !matches!(&e.kind, EventKind::ContextCompaction(_)))
            .find_map(|e| match &e.kind {
                EventKind::ContextPrepare(data) => Some(&data.request),
                _ => None,
            })
            .expect("a later step rebuilds from the compaction");
        let sent = events
            .iter()
            .skip_while(|e| !matches!(&e.kind, EventKind::ContextCompaction(_)))
            .find_map(|e| match &e.kind {
                EventKind::ModelCall(data) => Some(&data.request),
                _ => None,
            })
            .unwrap();
        for request in [sent, next] {
            assert_eq!(
                request.metadata.as_ref().unwrap().web_search,
                current.then_some(true)
            );
            assert!(
                !request
                    .messages
                    .windows(2)
                    .any(|pair| pair.iter().all(|m| m.role == Role::Assistant))
            );
            let input = request.metadata.as_ref().unwrap().turn_input;
            if current {
                let Some(TurnInput::Operator(index)) = input else {
                    panic!("the current image belongs to the operator")
                };
                assert_eq!(request.messages[index].role, Role::User);
                let MessageContent::Parts(parts) = &request.messages[index].content else {
                    panic!("the original image is present")
                };
                assert!(matches!(
                    parts.as_slice(),
                    [MessagePart::Text { .. }, MessagePart::Image { .. }]
                ));
            } else {
                assert_eq!(input, Some(TurnInput::Background));
            }
        }
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_automatic_cut_with_no_gain_after_retention_skips_the_summary() {
    let agent = MinimalHost::start(&configured(
        Arc::new(EchoModel),
        Context {
            threshold: Some(500.),
            ..Context::default()
        },
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let input = "x".repeat(900);
    session
        .submit(input.clone(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(events.iter().any(
        |e| matches!(&e.kind, EventKind::ContextCompaction(ContextCompactionData {
        outcome: ContextCompactionResult::Skipped {reason, diagnostics}, ..
    }) if reason == "nothing_to_compact" && diagnostics.model_call_count == 0)
    ));
    let projected = super::manual_compaction::projected(&session, "main").await;
    assert_eq!(projected[0], Message::text(Role::User, input));
    assert!(!projected.contains(&handoff()));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn over_half_resident_preserves_the_last_tool_pair() {
    let context = Context {
        window: 32_000.,
        output: 16_000.,
        threshold: Some(12_800.),
        ..Context::default()
    };
    let agent = MinimalHost::start(&configured(
        Arc::new(WaitOnInput {
            text: "proof".repeat(50),
            ..Default::default()
        }),
        context,
    ))
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["wait".into()]),
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let mut input = InputMessageData::text("run once", Some(InputMode::Queue));
    input.blocks = vec![
        context_block::raw("k".repeat(8500), Some("state".into())),
        context_block::raw("d".repeat(3800), None),
    ];
    session.input(input, "main").await.unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (data, _, _) = completed(&events);
    assert_eq!(
        match &data.outcome {
            ContextCompactionResult::Completed { diagnostics, .. } => diagnostics.trigger,
            _ => unreachable!(),
        },
        CompactionTrigger::Threshold
    );
    let sent = events
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .unwrap();
    assert_eq!(sent.messages.last().unwrap().role, Role::ToolResult);
    assert!(
        serde_json::to_string(&sent.messages)
            .unwrap()
            .contains("proof")
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn recovery_resizes_excerpts_to_the_written_summary() {
    let long = std::str::from_utf8(&[b's'; 1800]).unwrap();
    let large = format!("head{}tail", "x".repeat(4200));
    for (standing, summary, latest, whole_request_only) in [
        (14_800, "short", "continue", false),
        (12_000, long, large.as_str(), false),
        (12_000, long, large.as_str(), true),
        (12_001, long, large.as_str(), true),
    ] {
        let context = Context {
            window: 32_000.,
            output: 16_000.,
            threshold: Some(16_000.),
            replacement: Some(1_600.),
            whole_request_only,
            summary: Some(summary),
            ..Context::default()
        };
        let agent = MinimalHost::start(&configured(Arc::new(EchoModel), context))
            .await
            .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let mut input = InputMessageData::text(latest, Some(InputMode::Queue));
        input.blocks = vec![
            context_block::raw("k".repeat(standing), Some("state".into())),
            context_block::raw("d".repeat(2100), None),
        ];
        session.input(input, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let (data, replacement, _) = completed(&events);
        assert_eq!(
            match &data.outcome {
                ContextCompactionResult::Completed { diagnostics, .. } => diagnostics.trigger,
                _ => unreachable!(),
            },
            CompactionTrigger::ProviderOutputBudgetExhausted
        );
        let pins = text(&replacement);
        if latest == "continue" {
            assert!(replacement.contains(&Message::text(Role::User, latest)));
        } else {
            assert!(
                pins.contains("head")
                    && pins.contains("tail")
                    && pins.contains(&format!("[input {}]", queued(&events, latest)))
            );
        }
        let sent = events
            .iter()
            .find_map(|e| match &e.kind {
                EventKind::ModelCall(data) => Some(&data.request),
                _ => None,
            })
            .expect("the recovered request was sent");
        assert!(context.count_tokens(sent) <= 16_000.);
        agent.close().await.unwrap();
    }
}
