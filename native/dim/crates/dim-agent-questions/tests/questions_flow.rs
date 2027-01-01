use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_capabilities::{
    agent_loop::AgentLoop,
    defaults,
    defaults::adapters::{DefaultPrepareModelPlugin, MockTools},
    history::HistoryRenderer,
    hooks::{
        CallbackHookEvent, HookCallbackDecision, HookCallbackRegistration, HookCallbackReply,
        HookSourceId, HookSourceSnapshot, HookSourceState, HookSources, HookSourcesSnapshot,
        OnFailure, ReadHookSources,
    },
    host::session_broadcast::{
        AttentionChanged, SessionBroadcast, SessionBroadcastEvent, session_channel,
    },
    host::*,
    host_platform::{HostFacts, HostPlatform, ShellStatus},
    methods::{RpcError, SessionMethods},
    permission::{AdviceReply, Permission},
    tool_registry::{AdoptionId, ClaimCalls, RunCall, ToolError, ToolRegistry},
};
use dim_agent_runtime::testing::branch_events;
use dim_agent_runtime::{testing::MinimalHost, *};
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    result::Result,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const CANCELLED: &str = "The question was cancelled before the user answered.";
const RELOADED: &str = "Tool execution cancelled: capability reloading";

#[derive(Default)]
struct Script {
    batches: Mutex<VecDeque<Vec<ToolCall>>>,
    requests: Mutex<Vec<Arc<ModelRequest>>>,
}
impl Script {
    fn push(&self, calls: &[(&str, &str, Value)]) {
        let calls = calls
            .iter()
            .map(|(name, id, input)| ToolCall {
                id: (*id).into(),
                name: (*name).into(),
                input: input.as_object().unwrap().clone(),
            })
            .collect();
        self.batches.lock().unwrap().push_back(calls);
    }
    fn last_request(&self) -> Arc<ModelRequest> {
        self.requests.lock().unwrap().last().unwrap().clone()
    }
}
impl ModelDriver for Script {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request);
            let id = format!("m{}", self.requests.lock().unwrap().len());
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: id.clone(),
            })];
            let reason = match self.batches.lock().unwrap().pop_front() {
                Some(calls) => {
                    for call in calls {
                        chunks.push(Ok(ModelChunk::ToolStart {
                            id: call.id.clone(),
                            name: call.name.clone(),
                        }));
                        chunks.push(Ok(ModelChunk::ToolUse(call)));
                    }
                    ModelStopReason::ToolUse
                }
                None => {
                    chunks.push(Ok(ModelChunk::Text("done".into())));
                    chunks.push(Ok(ModelChunk::TextEnd));
                    ModelStopReason::EndTurn
                }
            };
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: id,
                reason,
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

#[derive(Clone)]
struct ChannelCall {
    branch_id: String,
    request_id: String,
    call_id: String,
}

struct Channel {
    calls: Arc<Mutex<Vec<ChannelCall>>>,
    wake: Arc<tokio::sync::Notify>,
    _disposer: rutis::Disposer,
}
impl Channel {
    fn attach(root: &Ctx, session: &str) -> Self {
        let calls = Arc::new(Mutex::new(Vec::<ChannelCall>::new()));
        let recorded = calls.clone();
        let wake = Arc::new(tokio::sync::Notify::new());
        let woken = wake.clone();
        let disposer = root
            .listen::<SessionBroadcast>()
            .name(session_channel(session))
            .on(move |record, _| {
                if let SessionBroadcastEvent::Event { branch_id, event } = &record.record
                    && let EventKind::ToolCall(data) = &event.kind
                {
                    for call in data.calls.iter().filter(|call| call.name == "ask_user") {
                        recorded.lock().unwrap().push(ChannelCall {
                            branch_id: branch_id.clone(),
                            request_id: data.request_id.clone(),
                            call_id: call.id.clone(),
                        });
                    }
                    woken.notify_one();
                }
                Box::pin(async { Ok(None) })
            })
            .unwrap();
        Self {
            calls,
            wake,
            _disposer: disposer,
        }
    }
    async fn call(&self, call: &str) -> ChannelCall {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(found) = self
                    .calls
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|seen| seen.call_id == call)
                {
                    return found.clone();
                }
                self.wake.notified().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{call} was never published"))
    }
}

type ProbeSlot = Arc<Mutex<Option<(Arc<ToolRegistry>, Ctx)>>>;

#[derive(Clone, Default)]
struct Probe(ProbeSlot);
impl Probe {
    fn adopt(&self) -> (Arc<ToolRegistry>, Ctx, AdoptionId) {
        let (registry, ctx) = self.0.lock().unwrap().clone().unwrap();
        let declarations = registry.declarations();
        let adoption = registry
            .adopt(&ctx, declarations.tools, declarations.sources)
            .unwrap()
            .adoption;
        (registry, ctx, adoption)
    }
}
struct ProbePlugin {
    probe: Probe,
    registry: Key<ToolRegistry>,
}
impl DynPlugin for ProbePlugin {
    fn name(&self) -> &str {
        "test.questions-probe"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            *self.probe.0.lock().unwrap() = Some((registry, ctx.clone()));
            Ok(Effect::Done)
        })
    }
}

struct Gate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    once: std::sync::atomic::AtomicBool,
    timeline: Mutex<Option<dim_agent_runtime::Timeline>>,
}
impl Default for Gate {
    fn default() -> Self {
        Self {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            once: std::sync::atomic::AtomicBool::new(false),
            timeline: Mutex::new(None),
        }
    }
}
struct Hold {
    gate: Arc<Gate>,
    agent_loop: Key<AgentLoop>,
    timeline: Key<dim_agent_runtime::Timeline>,
    dispatcher: Key<dim_agent_runtime::Dispatcher>,
}
impl DynPlugin for Hold {
    fn name(&self) -> &str {
        "test.questions-hold"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.agent_loop.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            *self.gate.timeline.lock().unwrap() = Some((*timeline).clone());
            let gate = self.gate.clone();
            dispatcher.listen(
                ctx,
                "test.questions-hold".to_owned(),
                vec!["step/model-output-end".to_owned()],
                Arc::new(move |_| {
                    let gate = gate.clone();
                    Box::pin(async move {
                        if !gate.once.swap(true, std::sync::atomic::Ordering::SeqCst) {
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

struct Fixture {
    agent: MinimalHost,
    model: Arc<Script>,
    probe: Probe,
}
impl Fixture {
    async fn new() -> Self {
        Self::build(None).await
    }
    async fn holding_before_tool_dispatch() -> (Self, Arc<Gate>) {
        let gate = Arc::new(Gate::default());
        (Self::build(Some(gate.clone())).await, gate)
    }
    async fn build(gate: Option<Arc<Gate>>) -> Self {
        let model = Arc::new(Script::default());
        let probe = Probe::default();
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
                MemoryTimelineStore::default(),
            )))
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(model.clone())))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        if let Some(gate) = gate {
            builder.require_feature(Feature::new("test.questions-hold").branch(
                "test.questions-hold",
                move |names| {
                    Ok(Box::new(Hold {
                        gate: gate.clone(),
                        agent_loop: names.key()?,
                        timeline: names.key()?,
                        dispatcher: names.key()?,
                    }))
                },
            ));
        }
        defaults::install(&mut builder);
        defaults::tool_host(&mut builder, Arc::new(MockTools));
        dim_agent_questions::install(&mut builder);
        let slot = probe.clone();
        builder.require_feature(Feature::new("test.questions-probe").session(
            "test.questions-probe",
            move |names| {
                Ok(Box::new(ProbePlugin {
                    probe: slot.clone(),
                    registry: names.key()?,
                }))
            },
        ));
        let agent = MinimalHost::start(&builder).await.unwrap();
        Self {
            agent,
            model,
            probe,
        }
    }
    async fn session(&self, interactive: bool) -> Session {
        self.agent
            .create_session(
                SessionConfig {
                    tools: Some(vec!["ask_user".into(), "wait".into()]),
                    interactive,
                    ..SessionConfig::default()
                },
                Default::default(),
            )
            .await
            .unwrap()
    }
    async fn restart(&self, diagnostics: rutis::host::diagnostics::RuntimeDiagnostics, name: &str) {
        let id = diagnostics
            .plugins
            .iter()
            .find(|plugin| plugin.name == name)
            .unwrap()
            .id;
        self.agent.root().view(id).unwrap().restart().await.unwrap();
    }
    async fn shutdown(self) {
        self.agent.close().await.unwrap();
    }
}

fn database() -> Value {
    json!({"header":"Database","question":"Which database should the service use?",
        "options":[{"label":"PostgreSQL","description":"managed, relational"},{"label":"SQLite","description":"single file"}]})
}
fn features() -> Value {
    json!({"question":"Which features ship first?","multiSelect":true,
        "options":[{"label":"Auth"},{"label":"Billing"},{"label":"Search"}]})
}
fn today() -> Value {
    json!({"id":"ship","question":"Ship today?","allowCustom":false,
        "options":[{"label":"Yes"},{"label":"No"}]})
}

async fn pending(session: &Session, branch: &str, through: Option<u64>) -> Value {
    let methods = session.session_service::<SessionMethods>().unwrap();
    let accepted = SessionMethods::call(
        &methods,
        "session.question.pending".into(),
        json!({"sessionId":session.id(),"branchId":branch,"through":through}),
        None,
        CancellationToken::new(),
        |_| {},
    )
    .unwrap();
    accepted.reply.await.unwrap().unwrap()
}

async fn respond(session: &Session, params: Value) -> Result<Value, RpcError> {
    let methods = session.session_service::<SessionMethods>().unwrap();
    let accepted = SessionMethods::call(
        &methods,
        "session.question.respond".into(),
        params,
        None,
        CancellationToken::new(),
        |_| {},
    )?;
    accepted.reply.await.unwrap()
}

#[tokio::test]
async fn pending_questions_are_selected_at_a_fixed_cut_without_unrelated_tool_arguments() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    fixture.model.push(&[
        ("ask_user", "c1", json!({"questions":[database()]})),
        (
            "wait",
            "other",
            json!({"unrelated": "not-question-data".repeat(10_000)}),
        ),
    ]);
    session
        .submit("plan".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let asked = waiting(&session, "main", "c1").await;
    for _ in 0..300 {
        session
            .submit("later queued input".into(), InputMode::Queue, "main")
            .await
            .unwrap();
    }
    let methods = session.session_service::<SessionMethods>().unwrap();
    let read = |through: Option<u64>| {
        SessionMethods::call(
            &methods,
            "session.question.pending".into(),
            json!({"sessionId":session.id(),"branchId":"main","through":through}),
            None,
            CancellationToken::new(),
            |_| {},
        )
        .unwrap()
    };
    let first = read(None).reply.await.unwrap().unwrap();
    let through = first["through"].as_u64().unwrap();
    assert_eq!(first["branchId"], "main");
    assert!(first["next"].is_null());
    let batches: Vec<PendingQuestionBatch> =
        serde_json::from_value(first["batches"].clone()).unwrap();
    assert_eq!(batches.len(), 1);
    assert!(
        through - batches[0].sequence >= 300,
        "the question predates the transcript window"
    );
    assert_eq!(batches[0].request_id, asked.1);
    assert_eq!(batches[0].calls.len(), 1);
    assert_eq!(batches[0].calls[0].id, "c1");
    assert_eq!(batches[0].calls[0].input["questions"], json!([database()]));
    assert!(!first.to_string().contains("not-question-data"));
    session
        .interrupt("main", "finish inventory test".into())
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(
        read(None).reply.await.unwrap().unwrap()["batches"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        read(Some(through)).reply.await.unwrap().unwrap(),
        first,
        "a terminal fact after the fixed cut does not change the inventory page"
    );
    fixture.agent.close().await.unwrap();
}
type Asked = (String, String, String);
fn params(session: &Session, (branch, request, call): &Asked, answers: Value) -> Value {
    json!({"sessionId":session.id(),"branchId":branch,"requestId":request,"callId":call,"answers":answers})
}
fn declined(session: &Session, (branch, request, call): &Asked) -> Value {
    json!({"sessionId":session.id(),"branchId":branch,"requestId":request,"callId":call,"declined":true})
}
fn code(error: &RpcError) -> &str {
    &error.data.as_ref().unwrap().app_error
}

async fn waits(session: &Session, asked: &Asked) -> bool {
    match respond(session, params(session, asked, json!([]))).await {
        Err(error) if code(&error) == "invalid_params" => true,
        Err(error) if code(&error) == "question_not_pending" => false,
        other => panic!("{asked:?}: {other:?}"),
    }
}
fn named(events: &[Arc<AgentEvent>], branch: &str, call: &str) -> Option<Asked> {
    events.iter().rev().find_map(|event| match &event.kind {
        EventKind::ToolCall(data) if data.calls.iter().any(|c| c.id == call) => {
            Some((branch.to_owned(), data.request_id.clone(), call.to_owned()))
        }
        _ => None,
    })
}
async fn waiting(session: &Session, branch: &str, call: &str) -> Asked {
    for _ in 0..2000 {
        let events = branch_events(session, branch, ..).await.unwrap();
        if let Some(asked) = named(&events, branch, call)
            && waits(session, &asked).await
        {
            return asked;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{call} never waited");
}

fn result(events: &[Arc<AgentEvent>], call: &str) -> ToolResult {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) => data
                .results
                .iter()
                .find(|result| result.call_id == call)
                .map(|result| result.result.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no result for {call}"))
}
fn text(result: &ToolResult) -> &str {
    match &result.content {
        ToolContent::Text(text) => text,
        ToolContent::Blocks(_) => panic!("ask_user returns text"),
    }
}
fn last_turn(events: &[Arc<AgentEvent>]) -> TurnOutcome {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::TurnEnd(data) => Some(data.outcome.clone()),
            _ => None,
        })
        .unwrap()
}
async fn turn(session: &Session, branch: &str) -> Vec<Arc<AgentEvent>> {
    tokio::time::timeout(Duration::from_secs(10), session.idle(branch))
        .await
        .unwrap()
        .unwrap();
    branch_events(session, branch, ..).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn answers_and_declines_become_the_results_the_model_reads() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    fixture.model.push(&[(
        "ask_user",
        "c1",
        json!({"questions":[database(), features(), today()]}),
    )]);
    session
        .submit("plan".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c1 = waiting(&session, "main", "c1").await;
    let valid = json!([
        {"questionId":"ship","selected":["Yes"]},
        {"questionId":"1","selected":["PostgreSQL"]},
        {"questionId":"2","selected":["Auth","Search"],"custom":"audit log"}
    ]);
    for (answers, reason) in [
        (json!([{"questionId":"1","selected":["MySQL"]}]), "MySQL"),
        (
            json!([{"questionId":"1","selected":["PostgreSQL","SQLite"]},{"questionId":"2","selected":["Auth"]},{"questionId":"ship","selected":["No"]}]),
            "question 1 takes a single answer",
        ),
        (
            json!([{"questionId":"1","selected":["SQLite"]},{"questionId":"2","selected":["Auth"]},{"questionId":"ship","selected":[],"custom":"Friday"}]),
            "question ship does not accept a custom answer",
        ),
        (
            json!([{"questionId":"1","selected":[]},{"questionId":"2","selected":["Auth"]},{"questionId":"ship","selected":["No"]}]),
            "question 1 has no answer",
        ),
        (
            json!([{"questionId":"1","selected":["SQLite"]},{"questionId":"ship","selected":["No"]}]),
            "question 2 needs exactly one answer",
        ),
        (
            json!([{"questionId":"9","selected":["SQLite"]}]),
            "unknown question id",
        ),
        (
            json!([{"questionId":"1","selected":["SQLite"]},{"questionId":"1","selected":["PostgreSQL"]},{"questionId":"2","selected":["Auth"]},{"questionId":"ship","selected":["No"]}]),
            "question 1 needs exactly one answer",
        ),
        (
            json!([{"questionId":"1","selected":["SQLite"]},{"questionId":"2","selected":["Auth","Auth"]},{"questionId":"ship","selected":["No"]}]),
            "\"Auth\" is not an option of question 2 or is selected twice",
        ),
        (
            json!([{"questionId":"1","selected":["SQLite"]},{"questionId":"2","selected":[],"custom":" "},{"questionId":"ship","selected":["No"]}]),
            "the custom answer of question 2 is empty",
        ),
    ] {
        let error = respond(&session, params(&session, &c1, answers))
            .await
            .unwrap_err();
        assert_eq!(code(&error), "invalid_params", "{reason}");
        assert!(error.message.contains(reason), "{}", error.message);
    }
    let mut both = params(&session, &c1, valid.clone());
    both["declined"] = json!(true);
    let mut neither = both.clone();
    neither.as_object_mut().unwrap().remove("answers");
    neither.as_object_mut().unwrap().remove("declined");
    let mut unnamed = params(&session, &c1, valid.clone());
    unnamed.as_object_mut().unwrap().remove("requestId");
    for wrong in [both, neither, unnamed] {
        assert_eq!(
            code(&respond(&session, wrong).await.unwrap_err()),
            "invalid_params"
        );
    }
    let (first, second) = tokio::join!(
        respond(&session, params(&session, &c1, valid.clone())),
        respond(&session, params(&session, &c1, valid.clone())),
    );
    let mut replies = [first, second];
    replies.sort_by_key(Result::is_err);
    assert_eq!(replies[0].as_ref().unwrap(), &json!({}));
    assert_eq!(
        code(replies[1].as_ref().unwrap_err()),
        "question_not_pending"
    );
    let events = turn(&session, "main").await;
    let answered = result(&events, "c1");
    let expected = "User answered:\n1. Which database should the service use?\n   -> PostgreSQL\n2. Which features ship first?\n   -> Auth, Search, (custom) audit log\n3. Ship today?\n   -> Yes";
    assert_eq!(text(&answered), expected);
    assert_eq!(answered.is_error, None);
    assert_eq!(
        Value::Object(answered.structured_content.clone().unwrap()),
        json!({"declined":false,"answers":[
            {"questionId":"1","selected":["PostgreSQL"]},
            {"questionId":"2","selected":["Auth","Search"],"custom":"audit log"},
            {"questionId":"ship","selected":["Yes"]}]})
    );
    let request = fixture.model.last_request();
    let read = request
        .messages
        .iter()
        .find_map(|message| match &message.content {
            MessageContent::Parts(parts) => parts.iter().find_map(|part| match part {
                MessagePart::ToolResult {
                    tool_use_id,
                    content,
                    ..
                } if tool_use_id == "c1" => Some(content.clone()),
                _ => None,
            }),
            MessageContent::Text(_) => None,
        });
    assert_eq!(read, Some(ToolContent::Text(expected.into())));
    let declared = request
        .tools
        .as_ref()
        .unwrap()
        .iter()
        .find(|tool| tool.name == "ask_user")
        .unwrap();
    assert_eq!(declared.risk.as_deref(), Some("session"));

    fixture
        .model
        .push(&[("ask_user", "c2", json!({"questions":[today()]}))]);
    session
        .submit("again".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c2 = waiting(&session, "main", "c2").await;
    assert_eq!(
        respond(&session, declined(&session, &c2)).await.unwrap(),
        json!({})
    );
    let events = turn(&session, "main").await;
    let declined = result(&events, "c2");
    assert_eq!(
        text(&declined),
        "User declined to answer. Proceed without these answers."
    );
    assert_eq!(declined.is_error, None);
    assert_eq!(
        Value::Object(declined.structured_content.unwrap()),
        json!({"answers":[],"declined":true})
    );
    assert!(matches!(last_turn(&events), TurnOutcome::Completed { .. }));
    assert!(
        events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Extension(_)))
            .all(|event| matches!(
                event.kind.key(),
                "input-queue/node" | "input-queue/recovered" | "prompt-state/recovered"
            )),
        "Questions adds no extension facts beyond queue and prompt recovery"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_input_non_interactive_sessions_and_duplicate_ids_never_wait() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    let two = |options: Value| json!({"questions":[{"question":"Pick","options":options}]});
    fixture.model.push(&[
        ("ask_user", "none", json!({"questions":[]})),
        (
            "ask_user",
            "five",
            json!({"questions":[today(), database(), features(), {"question":"a","options":[{"label":"x"},{"label":"y"}]}, {"question":"b","options":[{"label":"x"},{"label":"y"}]}]}),
        ),
        ("ask_user", "single", two(json!([{"label":"only"}]))),
        ("ask_user", "same", two(json!([{"label":"a"},{"label":"a"}]))),
        (
            "ask_user",
            "header",
            json!({"questions":[{"header":"h".repeat(41),"question":"Pick","options":[{"label":"a"},{"label":"b"}]}]}),
        ),
        (
            "ask_user",
            "ids",
            json!({"questions":[{"id":"2","question":"a","options":[{"label":"x"},{"label":"y"}]},{"question":"b","options":[{"label":"x"},{"label":"y"}]}]}),
        ),
        (
            "ask_user",
            "unknown",
            json!({"questions":[database()],"timeoutMs":5}),
        ),
        (
            "ask_user",
            "blank",
            json!({"questions":[{"question":" ","options":[{"label":"a"},{"label":"b"}]}]}),
        ),
        ("ask_user", "empty", two(json!([{"label":"a"},{"label":" "}]))),
    ]);
    session
        .submit("bad".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let events = turn(&session, "main").await;
    for (call, reason) in [
        ("none", "questions must hold 1 to 4 questions"),
        ("five", "questions must hold 1 to 4 questions"),
        ("single", "question 1 must offer 2 to 6 options"),
        ("same", "must be non-empty and unique"),
        ("header", "exceeds 40 characters"),
        ("ids", "question id \"2\" is empty or not unique"),
        ("unknown", "unknown field `timeoutMs`"),
        ("blank", "question 1 has no text"),
        ("empty", "must be non-empty and unique"),
    ] {
        let rejected = result(&events, call);
        assert_eq!(rejected.is_error, Some(true), "{call}");
        assert!(
            text(&rejected).starts_with("Invalid ask_user input: ")
                && text(&rejected).contains(reason),
            "{call}: {}",
            text(&rejected)
        );
        let asked = named(&events, "main", call).unwrap();
        assert_eq!(
            code(
                &respond(&session, params(&session, &asked, json!([])))
                    .await
                    .unwrap_err()
            ),
            "question_not_pending"
        );
    }
    let interactive_tools = fixture.model.last_request().tools.clone();

    let (registry, _, adoption) = fixture.probe.adopt();
    let call = ToolCall {
        id: "dup".into(),
        name: "ask_user".into(),
        input: json!({"questions":[today()]}).as_object().unwrap().clone(),
    };
    let context = ToolExecutionContext {
        turn_id: "t".into(),
        request_id: "r".into(),
        branch_id: "main".into(),
        env_cwd: None,
    };
    let dup: Asked = ("main".into(), "r".into(), "dup".into());
    let (first_registry, first_adoption, first_call, first_context) = (
        registry.clone(),
        adoption.clone(),
        call.clone(),
        context.clone(),
    );
    let first = tokio::spawn(async move {
        first_registry
            .run(
                RunCall {
                    adoption: first_adoption,
                    call: first_call,
                    caller: first_context,
                },
                cancelled_on(&CancellationToken::new()),
            )
            .await
    });
    let mut registered = false;
    for _ in 0..2000 {
        registered = waits(&session, &dup).await;
        if registered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(registered, "dup never waited");
    let duplicate = tokio::time::timeout(
        Duration::from_secs(10),
        registry.run(
            RunCall {
                adoption: adoption.clone(),
                call: call.clone(),
                caller: context.clone(),
            },
            cancelled_on(&CancellationToken::new()),
        ),
    )
    .await
    .expect("a duplicate never waits")
    .unwrap();
    assert_eq!(duplicate.is_error, Some(true));
    assert_eq!(
        text(&duplicate),
        "Invalid ask_user input: duplicate call id dup"
    );
    let fired = CancellationToken::new();
    fired.cancel();
    match registry
        .run(
            RunCall {
                adoption,
                call,
                caller: context,
            },
            cancelled_on(&fired),
        )
        .await
    {
        Err(ToolError::Cancelled { message }) => assert_eq!(message, CANCELLED),
        other => panic!("{other:?}"),
    }
    assert!(waits(&session, &dup).await);
    let answer = json!([{"questionId":"ship","selected":["No"]}]);
    respond(&session, params(&session, &dup, answer))
        .await
        .unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(10), first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(text(&answered), "User answered:\n1. Ship today?\n   -> No");

    let quiet = fixture.session(false).await;
    fixture
        .model
        .push(&[("ask_user", "c1", json!({"questions":[database()]}))]);
    quiet
        .submit("ask".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let events = turn(&quiet, "main").await;
    let refused = result(&events, "c1");
    assert_eq!(refused.is_error, Some(true));
    assert_eq!(
        text(&refused),
        "No one is available to answer questions in this session. Proceed without asking."
    );
    assert_eq!(fixture.model.last_request().tools, interactive_tools);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupt_reload_and_close_settle_a_waiting_call() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    let ask = || json!({"questions":[today()]});
    let yes = || json!([{"questionId":"ship","selected":["Yes"]}]);

    fixture.model.push(&[("ask_user", "c1", ask())]);
    session
        .submit("stop".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c1 = waiting(&session, "main", "c1").await;
    session.stop("main", "user stopped".into()).await.unwrap();
    let events = turn(&session, "main").await;
    let cancelled = result(&events, "c1");
    assert_eq!(cancelled.is_error, Some(true));
    assert_eq!(text(&cancelled), CANCELLED);
    assert!(matches!(last_turn(&events), TurnOutcome::Cancelled { .. }));
    assert_eq!(
        code(
            &respond(&session, params(&session, &c1, yes()))
                .await
                .unwrap_err()
        ),
        "question_not_pending"
    );

    fixture.model.push(&[
        ("ask_user", "c2", ask()),
        ("wait", "slow", json!({"millis":60000})),
    ]);
    session
        .submit("answer".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c2 = waiting(&session, "main", "c2").await;
    respond(&session, params(&session, &c2, yes()))
        .await
        .unwrap();
    session.stop("main", "user stopped".into()).await.unwrap();
    let events = turn(&session, "main").await;
    let kept = result(&events, "c2");
    assert_eq!(text(&kept), "User answered:\n1. Ship today?\n   -> Yes");
    assert_eq!(kept.is_error, None);
    assert_eq!(result(&events, "slow").is_error, Some(true));
    assert!(matches!(last_turn(&events), TurnOutcome::Cancelled { .. }));

    fixture.model.push(&[("ask_user", "c3", ask())]);
    session
        .submit("reload".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c3 = waiting(&session, "main", "c3").await;
    let (unloaded_registry, _, unloaded_adoption) = fixture.probe.adopt();
    fixture
        .restart(session.diagnostics().unwrap(), "Questions")
        .await;
    let events = turn(&session, "main").await;
    assert_eq!(text(&result(&events, "c3")), RELOADED);
    assert!(matches!(last_turn(&events), TurnOutcome::Failed { .. }));
    assert_eq!(
        code(
            &respond(&session, params(&session, &c3, yes()))
                .await
                .unwrap_err()
        ),
        "question_not_pending"
    );
    let late = ToolCall {
        id: "late".into(),
        name: "ask_user".into(),
        input: ask().as_object().unwrap().clone(),
    };
    let context = ToolExecutionContext {
        turn_id: "t".into(),
        request_id: "r".into(),
        branch_id: "main".into(),
        env_cwd: None,
    };
    let closed = tokio::time::timeout(
        Duration::from_secs(10),
        unloaded_registry.run(
            RunCall {
                adoption: unloaded_adoption,
                call: late,
                caller: context,
            },
            cancelled_on(&CancellationToken::new()),
        ),
    )
    .await
    .expect("the unloaded generation never waits");
    match closed {
        Err(ToolError::Reloading { message }) => assert_eq!(message, CAPABILITY_RELOADING),
        other => panic!("{other:?}"),
    }
    fixture.model.push(&[("ask_user", "c3b", ask())]);
    session
        .submit("after reload".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c3b = waiting(&session, "main", "c3b").await;
    respond(&session, params(&session, &c3b, yes()))
        .await
        .unwrap();
    let events = turn(&session, "main").await;
    assert_eq!(
        text(&result(&events, "c3b")),
        "User answered:\n1. Ship today?\n   -> Yes"
    );
    assert!(matches!(last_turn(&events), TurnOutcome::Completed { .. }));

    let session = fixture.session(true).await;
    fixture.model.push(&[("ask_user", "c4", ask())]);
    session
        .submit("executor".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c4 = waiting(&session, "main", "c4").await;
    fixture
        .restart(session.branch_diagnostics("main").unwrap(), "ToolExecutor")
        .await;
    let events = turn(&session, "main").await;
    assert_eq!(text(&result(&events, "c4")), RELOADED);
    assert!(matches!(last_turn(&events), TurnOutcome::Failed { .. }));
    assert_eq!(
        code(
            &respond(&session, params(&session, &c4, yes()))
                .await
                .unwrap_err()
        ),
        "question_not_pending"
    );

    let session = fixture.session(true).await;
    fixture.model.push(&[("ask_user", "c5", ask())]);
    session
        .submit("close".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    waiting(&session, "main", "c5").await;
    tokio::time::timeout(Duration::from_secs(10), session.close())
        .await
        .unwrap()
        .unwrap();
    let restored = fixture
        .agent
        .restore_session(session.id().to_owned(), Default::default())
        .await
        .unwrap();
    let events = turn(&restored, "main").await;
    let settled = result(&events, "c5");
    assert_eq!(settled.is_error, Some(true));
    assert_eq!(text(&settled), CANCELLED);
    assert!(matches!(last_turn(&events), TurnOutcome::Cancelled { .. }));
    let calls = events
        .iter()
        .filter(|event| matches!(&event.kind, EventKind::ToolCall(data) if data.calls.iter().any(|call| call.id == "c5")))
        .count();
    assert_eq!(calls, 1, "a settled question is never asked again");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn branches_answer_their_own_questions_by_branch_id() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    session
        .submit("start".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    turn(&session, "main").await;
    let at = session.sequence("main").unwrap();
    fixture
        .model
        .push(&[("ask_user", "c1", json!({"questions":[database()]}))]);
    session
        .submit("main asks".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let main_c1 = waiting(&session, "main", "c1").await;
    fixture
        .model
        .push(&[("ask_user", "c1", json!({"questions":[today()]}))]);
    let child = session
        .branch(
            "main".into(),
            at,
            BranchOptions {
                prompt: "child asks".into(),
                source: BranchSource::Host {
                    operation_id: "questions-test".into(),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    let child_c1 = waiting(&session, &child, "c1").await;
    respond(
        &session,
        params(
            &session,
            &child_c1,
            json!([{"questionId":"ship","selected":["No"]}]),
        ),
    )
    .await
    .unwrap();
    assert!(waits(&session, &main_c1).await);
    respond(
        &session,
        params(
            &session,
            &main_c1,
            json!([{"questionId":"1","selected":["SQLite"]}]),
        ),
    )
    .await
    .unwrap();
    let child_events = turn(&session, &child).await;
    assert_eq!(
        text(&result(&child_events, "c1")),
        "User answered:\n1. Ship today?\n   -> No"
    );
    let main_events = turn(&session, "main").await;
    assert_eq!(
        text(&result(&main_events, "c1")),
        "User answered:\n1. Which database should the service use?\n   -> SQLite"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_answer_never_reaches_a_later_call_that_reuses_its_id() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    let ask = |question: &str| {
        json!({"questions":[{"id":"decision","question":question,"allowCustom":false,
            "options":[{"label":"Yes"},{"label":"No"}]}]})
    };
    let choose = |label: &str| json!([{"questionId":"decision","selected":[label]}]);
    fixture
        .model
        .push(&[("ask_user", "c1", ask("Deploy staging?"))]);
    session
        .submit("deploy".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let first = waiting(&session, "main", "c1").await;
    assert_eq!(
        respond(&session, params(&session, &first, choose("Yes")))
            .await
            .unwrap(),
        json!({})
    );
    turn(&session, "main").await;

    fixture
        .model
        .push(&[("ask_user", "c1", ask("Delete production data?"))]);
    session
        .submit("clean up".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let second = waiting(&session, "main", "c1").await;
    assert_ne!(first.1, second.1, "the later call has its own request");
    for late in [
        params(&session, &first, choose("Yes")),
        declined(&session, &first),
    ] {
        assert_eq!(
            code(&respond(&session, late).await.unwrap_err()),
            "question_not_pending"
        );
    }
    assert!(waits(&session, &second).await, "the later call still waits");
    assert_eq!(
        respond(&session, params(&session, &second, choose("No")))
            .await
            .unwrap(),
        json!({})
    );
    let events = turn(&session, "main").await;
    let expected = "User answered:\n1. Delete production data?\n   -> No";
    assert_eq!(text(&result(&events, "c1")), expected);
    let read: Vec<_> = fixture
        .model
        .last_request()
        .messages
        .iter()
        .flat_map(|message| match &message.content {
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } if tool_use_id == "c1" => Some(content.clone()),
                    _ => None,
                })
                .collect(),
            MessageContent::Text(_) => Vec::new(),
        })
        .collect();
    assert_eq!(
        read,
        [
            ToolContent::Text("User answered:\n1. Deploy staging?\n   -> Yes".into()),
            ToolContent::Text(expected.into()),
        ]
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_from_the_published_call_alone_reaches_the_next_request() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    let channel = Channel::attach(fixture.agent.root(), session.id());
    fixture
        .model
        .push(&[("ask_user", "c1", json!({"questions":[today()]}))]);
    session
        .submit("ask".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let asked = channel.call("c1").await;
    let target = waiting(&session, "main", "c1").await;
    assert_eq!(
        target,
        (
            asked.branch_id.clone(),
            asked.request_id.clone(),
            asked.call_id.clone(),
        )
    );
    let reply = respond(
        &session,
        params(
            &session,
            &target,
            json!([{"questionId":"ship","selected":["Yes"]}]),
        ),
    )
    .await;
    assert_eq!(
        reply.unwrap(),
        json!({}),
        "the admitted call accepts its answer"
    );
    let events = turn(&session, "main").await;
    let answered = result(&events, "c1");
    assert_eq!(text(&answered), "User answered:\n1. Ship today?\n   -> Yes");
    assert_eq!(answered.is_error, None);
    let read: Vec<_> = fixture
        .model
        .last_request()
        .messages
        .iter()
        .flat_map(|message| match &message.content {
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } if tool_use_id == "c1" => Some(content.clone()),
                    _ => None,
                })
                .collect(),
            MessageContent::Text(_) => Vec::new(),
        })
        .collect();
    assert_eq!(
        read,
        [ToolContent::Text(
            "User answered:\n1. Ship today?\n   -> Yes".into()
        )]
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_user_does_not_claim_before_admission() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    let (registry, ctx, adoption) = fixture.probe.adopt();
    let call = ToolCall {
        id: "c1".into(),
        name: "ask_user".into(),
        input: json!({"questions":[today()]}).as_object().unwrap().clone(),
    };
    let context = ToolExecutionContext {
        turn_id: "t".into(),
        request_id: "r".into(),
        branch_id: "main".into(),
        env_cwd: None,
    };
    let asked: Asked = ("main".into(), "r".into(), "c1".into());
    let claimed = registry
        .claim(
            &ctx,
            ClaimCalls {
                adoption,
                calls: vec![call],
                context,
            },
        )
        .expect("claim succeeds without claiming ask_user");
    assert!(claimed.claimed.is_empty());
    assert!(!waits(&session, &asked).await);
    assert_eq!(
        session
            .session_service::<dim_agent_questions::Questions>()
            .unwrap()
            .pending_summary(),
        PendingRequestSummary::default()
    );
    assert_eq!(
        code(
            &respond(
                &session,
                params(
                    &session,
                    &asked,
                    json!([{"questionId":"ship","selected":["Yes"]}])
                )
            )
            .await
            .unwrap_err()
        ),
        "question_not_pending"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execute_without_a_claim_waits_for_its_answer() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;
    let (registry, _, adoption) = fixture.probe.adopt();
    let call = ToolCall {
        id: "c1".into(),
        name: "ask_user".into(),
        input: json!({"questions":[today()]}).as_object().unwrap().clone(),
    };
    let context = ToolExecutionContext {
        turn_id: "t".into(),
        request_id: "r".into(),
        branch_id: "main".into(),
        env_cwd: None,
    };
    let asked: Asked = ("main".into(), "r".into(), "c1".into());
    let (executed_call, executed_context) = (call.clone(), context.clone());
    let executed = tokio::spawn(async move {
        registry
            .run(
                RunCall {
                    adoption,
                    call: executed_call,
                    caller: executed_context,
                },
                cancelled_on(&CancellationToken::new()),
            )
            .await
    });
    let mut registered = false;
    for _ in 0..2000 {
        registered = waits(&session, &asked).await;
        if registered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(registered, "execute registered the call without a claim");
    assert_eq!(
        session
            .session_service::<dim_agent_questions::Questions>()
            .unwrap()
            .pending_summary(),
        PendingRequestSummary::default(),
        "a bare handler invocation has no published prompt"
    );
    respond(
        &session,
        params(
            &session,
            &asked,
            json!([{"questionId":"ship","selected":["Yes"]}]),
        ),
    )
    .await
    .unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(10), executed)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(text(&answered), "User answered:\n1. Ship today?\n   -> Yes");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupt_before_dispatch_never_registers_a_waiter() {
    let (fixture, gate) = Fixture::holding_before_tool_dispatch().await;
    let session = fixture.session(true).await;
    fixture
        .model
        .push(&[("ask_user", "c1", json!({"questions":[today()]}))]);
    session
        .submit("ask".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), gate.entered.notified())
        .await
        .expect("model output ended before tool dispatch");
    let events = branch_events(&session, "main", ..).await.unwrap();
    let asked = named(&events, "main", "c1").expect("tool call event is committed");
    let seq = session.sequence("main").unwrap();
    assert!(!waits(&session, &asked).await);
    assert_eq!(
        session
            .session_service::<dim_agent_questions::Questions>()
            .unwrap()
            .pending_summary(),
        PendingRequestSummary::default()
    );
    let pending_at_cut = pending(&session, "main", Some(seq)).await;
    assert_eq!(
        pending_at_cut["batches"].as_array().unwrap().len(),
        1,
        "fixed-cut body discovery sees the committed tool-call batch"
    );
    let timeline = gate.timeline.lock().unwrap().clone().unwrap();
    timeline
        .append(
            EventKind::StopInterrupt(StopInterruptData {
                reason: "user stopped".into(),
                scope: InterruptScope::Turn,
            })
            .into(),
        )
        .unwrap();
    gate.release.notify_one();
    let events = turn(&session, "main").await;
    let settled = result(&events, "c1");
    assert_eq!(settled.is_error, Some(true), "the call did not run");
    assert_eq!(pending(&session, "main", Some(seq)).await, pending_at_cut);
    assert_eq!(pending(&session, "main", None).await["batches"], json!([]));
    let late = respond(
        &session,
        params(
            &session,
            &asked,
            json!([{"questionId":"ship","selected":["Yes"]}]),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(code(&late), "question_not_pending");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn declined_with_reason_and_is_error_delivers_custom_result_and_validates_params() {
    let fixture = Fixture::new().await;
    let session = fixture.session(true).await;

    fixture
        .model
        .push(&[("ask_user", "c1", json!({"questions":[today()]}))]);
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c1 = waiting(&session, "main", "c1").await;
    let valid_answers = json!([{"questionId":"ship","selected":["Yes"]}]);
    for invalid in [
        json!({
            "sessionId": session.id(),
            "branchId": c1.0,
            "requestId": c1.1,
            "callId": c1.2,
            "answers": valid_answers,
            "reason": "cannot combine with answers"
        }),
        json!({
            "sessionId": session.id(),
            "branchId": c1.0,
            "requestId": c1.1,
            "callId": c1.2,
            "answers": valid_answers,
            "isError": true
        }),
        json!({
            "sessionId": session.id(),
            "branchId": c1.0,
            "requestId": c1.1,
            "callId": c1.2,
            "answers": valid_answers,
            "isError": false
        }),
        json!({
            "sessionId": session.id(),
            "branchId": c1.0,
            "requestId": c1.1,
            "callId": c1.2,
            "declined": true,
            "reason": ""
        }),
        json!({
            "sessionId": session.id(),
            "branchId": c1.0,
            "requestId": c1.1,
            "callId": c1.2,
            "declined": true,
            "reason": "   \n\t "
        }),
        json!({
            "sessionId": session.id(),
            "branchId": c1.0,
            "requestId": c1.1,
            "callId": c1.2,
            "declined": true,
            "reason": "x".repeat(4097)
        }),
    ] {
        let err = respond(&session, invalid).await.unwrap_err();
        assert_eq!(code(&err), "invalid_params");
    }
    assert!(waits(&session, &c1).await);

    let custom_reason = "Host channel timed out waiting for user reply. Proceed with defaults.";
    assert_eq!(
        respond(
            &session,
            json!({
                "sessionId": session.id(),
                "branchId": c1.0,
                "requestId": c1.1,
                "callId": c1.2,
                "declined": true,
                "reason": custom_reason
            }),
        )
        .await
        .unwrap(),
        json!({})
    );
    let events = turn(&session, "main").await;
    let first = result(&events, "c1");
    assert_eq!(text(&first), custom_reason);
    assert_eq!(first.is_error, None);
    assert_eq!(
        Value::Object(first.structured_content.clone().unwrap()),
        json!({"answers": [], "declined": true, "reason": custom_reason})
    );
    let model_result = fixture
        .model
        .last_request()
        .messages
        .iter()
        .find_map(|message| match &message.content {
            MessageContent::Parts(parts) => parts.iter().find_map(|part| match part {
                MessagePart::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                    ..
                } if tool_use_id == "c1" => Some((content.clone(), *is_error)),
                _ => None,
            }),
            MessageContent::Text(_) => None,
        });
    assert_eq!(
        model_result,
        Some((ToolContent::Text(custom_reason.into()), None))
    );

    fixture
        .model
        .push(&[("ask_user", "c2", json!({"questions":[today()]}))]);
    session
        .submit("second".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c2 = waiting(&session, "main", "c2").await;
    let error_reason = "Host could not deliver prompt to user.";
    assert_eq!(
        respond(
            &session,
            json!({
                "sessionId": session.id(),
                "branchId": c2.0,
                "requestId": c2.1,
                "callId": c2.2,
                "declined": true,
                "reason": error_reason,
                "isError": true
            }),
        )
        .await
        .unwrap(),
        json!({})
    );
    let events = turn(&session, "main").await;
    let second = result(&events, "c2");
    assert_eq!(text(&second), error_reason);
    assert_eq!(second.is_error, Some(true));
    assert_eq!(
        Value::Object(second.structured_content.clone().unwrap()),
        json!({"answers": [], "declined": true, "reason": error_reason})
    );

    fixture
        .model
        .push(&[("ask_user", "c3", json!({"questions":[today()]}))]);
    session
        .submit("third".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c3 = waiting(&session, "main", "c3").await;
    let max_reason = "r".repeat(4096);
    assert_eq!(
        respond(
            &session,
            json!({
                "sessionId": session.id(),
                "branchId": c3.0,
                "requestId": c3.1,
                "callId": c3.2,
                "declined": true,
                "reason": max_reason,
                "isError": false
            }),
        )
        .await
        .unwrap(),
        json!({})
    );
    let events = turn(&session, "main").await;
    let third = result(&events, "c3");
    assert_eq!(text(&third), max_reason);
    assert_eq!(third.is_error, None);

    fixture
        .model
        .push(&[("ask_user", "c4", json!({"questions":[today()]}))]);
    session
        .submit("fourth".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let c4 = waiting(&session, "main", "c4").await;
    assert_eq!(
        respond(
            &session,
            json!({
                "sessionId": session.id(),
                "branchId": c4.0,
                "requestId": c4.1,
                "callId": c4.2,
                "declined": true,
                "isError": true
            }),
        )
        .await
        .unwrap(),
        json!({})
    );
    let events = turn(&session, "main").await;
    let fourth = result(&events, "c4");
    assert_eq!(
        text(&fourth),
        "User declined to answer. Proceed without these answers."
    );
    assert_eq!(fourth.is_error, Some(true));
    assert_eq!(
        Value::Object(fourth.structured_content.clone().unwrap()),
        json!({"answers": [], "declined": true})
    );

    fixture.shutdown().await;
}

#[derive(Default)]
struct HookCallbackSources {
    callbacks: Mutex<Vec<HookCallbackRegistration>>,
}

impl ReadHookSources for HookCallbackSources {
    fn sources(
        &self,
        _: &std::path::Path,
        _: CancellationToken,
    ) -> HostFuture<'_, HookSourcesSnapshot> {
        Box::pin(async move {
            Ok(HookSourcesSnapshot {
                sources: vec![HookSourceSnapshot {
                    id: HookSourceId::User,
                    path: None,
                    enabled: true,
                    state: HookSourceState::Missing,
                    document: None,
                }],
            })
        })
    }

    fn home(&self) -> Option<std::path::PathBuf> {
        None
    }

    fn callbacks(&self) -> Vec<HookCallbackRegistration> {
        self.callbacks.lock().unwrap().clone()
    }
}

struct AdvisorGate {
    deny: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

struct AdvisorPlugin {
    permission: Key<Permission>,
    gate: Arc<AdvisorGate>,
}

impl DynPlugin for AdvisorPlugin {
    fn name(&self) -> &str {
        "test.questions-advisor"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.permission.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let permission = ctx.require_at(&self.permission)?;
            let gate = self.gate.clone();
            permission.advise(ctx, "test-advisor".into(), move |request| {
                let gate = gate.clone();
                Box::pin(async move {
                    if request.call.name == "ask_user"
                        && gate.deny.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        gate.entered.notify_one();
                        gate.release.notified().await;
                        return Ok(AdviceReply::Deny {
                            reason: "denied by permission.advise".into(),
                        });
                    }
                    Ok(AdviceReply::None)
                })
            })?;
            Ok(Effect::Done)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn denied_ask_user_by_pre_tool_use_and_permission_advise_never_exposes_pending_waiter() {
    let model = Arc::new(Script::default());
    let hook_sources = Arc::new(HookCallbackSources::default());
    let hook_deny = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let hook_entered = Arc::new(tokio::sync::Notify::new());
    let hook_release = Arc::new(tokio::sync::Notify::new());
    {
        let hook_deny = hook_deny.clone();
        let hook_entered = hook_entered.clone();
        let hook_release = hook_release.clone();
        hook_sources
            .callbacks
            .lock()
            .unwrap()
            .push(HookCallbackRegistration {
                id: 1,
                plugin: "test-guard".into(),
                event: CallbackHookEvent::PreToolUse,
                matcher: Some("ask_user".into()),
                timeout_ms: Some(10_000),
                on_failure: OnFailure::Block,
                lifetime: CancellationToken::new(),
                callback: Arc::new(move |_event, _cancelled| {
                    let hook_deny = hook_deny.clone();
                    let hook_entered = hook_entered.clone();
                    let hook_release = hook_release.clone();
                    Box::pin(async move {
                        if hook_deny.load(std::sync::atomic::Ordering::SeqCst) {
                            hook_entered.notify_one();
                            hook_release.notified().await;
                            Ok(HookCallbackReply {
                                decision: Some(HookCallbackDecision::Deny),
                                reason: Some("blocked by PreToolUse".into()),
                                ..HookCallbackReply::default()
                            })
                        } else {
                            Ok(HookCallbackReply::default())
                        }
                    })
                }),
            });
    }
    let advisor_gate = Arc::new(AdvisorGate {
        deny: std::sync::atomic::AtomicBool::new(false),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let temp_home = std::env::temp_dir().join(format!(
        "dim-questions-test-home-{}-{}",
        std::process::id(),
        dim_agent_runtime::core::unix_millis()
    ));
    std::fs::create_dir_all(&temp_home).unwrap();
    let platform = HostPlatform::from_facts(
        HostFacts::from_process(ShellStatus::Unavailable {
            code: "test",
            reason: "test".into(),
        })
        .unwrap()
        .with_home(&temp_home),
    )
    .unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
            MemoryTimelineStore::default(),
        )))
        .session_value(Arc::new(HistoryRenderer::default()))
        .process_value(Arc::new(ModelHost(model.clone())))
        .process_value(Arc::new(platform))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .session_value(Arc::new(HookSources::new(hook_sources.clone())))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    defaults::tool_host(&mut builder, Arc::new(MockTools));
    dim_agent_capabilities::hooks::install(&mut builder);
    dim_agent_questions::install(&mut builder);
    let gate_for_plugin = advisor_gate.clone();
    builder.require_feature(Feature::new("test.questions-advisor").branch(
        "test.questions-advisor",
        move |names| {
            Ok(Box::new(AdvisorPlugin {
                permission: names.key()?,
                gate: gate_for_plugin.clone(),
            }))
        },
    ));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["ask_user".into(), "wait".into()]),
                interactive: true,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let notices = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let attention_events = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recorded_notices = notices.clone();
    let _broadcast = agent
        .root()
        .listen::<SessionBroadcast>()
        .name(session_channel(session.id()))
        .on(move |record, _| {
            if let SessionBroadcastEvent::Notice(notice) = &record.record {
                recorded_notices.lock().unwrap().push((
                    format!("{}/{}", notice.source, notice.kind),
                    notice.data.clone(),
                ));
            }
            Box::pin(async { Ok(None) })
        })
        .unwrap();
    let recorded_attention = attention_events.clone();
    let _attention = agent
        .root()
        .listen::<AttentionChanged>()
        .on(move |_, _| {
            recorded_attention.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        })
        .unwrap();
    let questions = session
        .session_service::<dim_agent_questions::Questions>()
        .unwrap();
    let latest_live_waiting = || -> Vec<ToolLiveWaiting> {
        notices
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(kind, _)| kind == "ToolRegistry/live")
            .map(|(_, data)| {
                serde_json::from_value::<ToolLiveSnapshot>(data.clone())
                    .unwrap()
                    .waiting
            })
            .unwrap_or_default()
    };

    model.push(&[
        ("ask_user", "pre-deny", json!({"questions":[today()]})),
        ("wait", "sibling-1", json!({"millis": 50})),
    ]);
    session
        .submit("pre-tool-use deny".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), hook_entered.notified())
        .await
        .expect("PreToolUse hook started");
    let seq = session.sequence("main").unwrap();
    let events_while_gated = branch_events(&session, "main", ..).await.unwrap();
    let pre_deny_asked =
        named(&events_while_gated, "main", "pre-deny").expect("tool call committed");
    assert!(!waits(&session, &pre_deny_asked).await);
    assert_eq!(
        questions.pending_summary(),
        PendingRequestSummary::default()
    );
    assert!(latest_live_waiting().is_empty());
    let before_pre_deny = pending(&session, "main", Some(seq)).await;
    assert_eq!(before_pre_deny["batches"].as_array().unwrap().len(), 1);
    hook_release.notify_one();
    let events = turn(&session, "main").await;
    let denied = result(&events, "pre-deny");
    assert_eq!(denied.is_error, Some(true));
    assert!(text(&denied).contains("blocked by PreToolUse"));
    assert_eq!(
        questions.pending_summary(),
        PendingRequestSummary::default()
    );
    assert!(latest_live_waiting().is_empty());
    assert_eq!(
        pending(&session, "main", Some(seq)).await,
        before_pre_deny,
        "fixed cut must remain identical before and after PreToolUse denial"
    );
    assert_eq!(pending(&session, "main", None).await["batches"], json!([]));
    assert_eq!(
        attention_events.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "denied ask_user must not emit attention updates"
    );
    assert!(
        notices.lock().unwrap().iter().all(|(kind, data)| {
            kind != "ToolRegistry/live"
                || serde_json::from_value::<ToolLiveSnapshot>(data.clone())
                    .unwrap()
                    .waiting
                    .is_empty()
        }),
        "denied ask_user must never appear in live waiting: {:?}",
        notices.lock().unwrap()
    );
    notices.lock().unwrap().clear();

    hook_deny.store(false, std::sync::atomic::Ordering::SeqCst);
    advisor_gate
        .deny
        .store(true, std::sync::atomic::Ordering::SeqCst);
    model.push(&[("ask_user", "advise-deny", json!({"questions":[today()]}))]);
    session
        .submit("permission advise deny".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), advisor_gate.entered.notified())
        .await
        .expect("permission.advise started");
    let seq = session.sequence("main").unwrap();
    let events_while_gated = branch_events(&session, "main", ..).await.unwrap();
    let advise_deny_asked =
        named(&events_while_gated, "main", "advise-deny").expect("tool call committed");
    assert!(!waits(&session, &advise_deny_asked).await);
    assert_eq!(
        questions.pending_summary(),
        PendingRequestSummary::default()
    );
    assert!(latest_live_waiting().is_empty());
    let before_advise_deny = pending(&session, "main", Some(seq)).await;
    assert_eq!(before_advise_deny["batches"].as_array().unwrap().len(), 1);
    advisor_gate.release.notify_one();
    let events = turn(&session, "main").await;
    let denied = result(&events, "advise-deny");
    assert_eq!(denied.is_error, Some(true));
    assert!(text(&denied).contains("denied by permission.advise"));
    assert_eq!(
        questions.pending_summary(),
        PendingRequestSummary::default()
    );
    assert!(latest_live_waiting().is_empty());
    assert_eq!(
        pending(&session, "main", Some(seq)).await,
        before_advise_deny,
        "fixed cut must remain identical before and after permission.advise denial"
    );
    assert_eq!(pending(&session, "main", None).await["batches"], json!([]));
    assert_eq!(
        attention_events.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "denied ask_user must not emit attention updates"
    );
    assert!(
        notices.lock().unwrap().is_empty(),
        "single denied ask_user must not emit any live notices: {:?}",
        notices.lock().unwrap()
    );

    advisor_gate
        .deny
        .store(false, std::sync::atomic::Ordering::SeqCst);
    model.push(&[
        ("ask_user", "admitted-1", json!({"questions":[today()]})),
        ("ask_user", "admitted-2", json!({"questions":[today()]})),
    ]);
    session
        .submit("admitted pair".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let asked_1 = waiting(&session, "main", "admitted-1").await;
    let asked_2 = waiting(&session, "main", "admitted-2").await;
    assert_eq!(questions.pending_summary().count, 2);
    for _ in 0..200 {
        if latest_live_waiting().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(latest_live_waiting().len(), 2);
    let pair_page = pending(&session, "main", None).await;
    let pair_cut = pair_page["through"].as_u64().unwrap();
    assert_eq!(
        pair_page["batches"][0]["calls"].as_array().unwrap().len(),
        2
    );

    respond(
        &session,
        params(
            &session,
            &asked_1,
            json!([{"questionId":"ship","selected":["Yes"]}]),
        ),
    )
    .await
    .unwrap();
    assert_eq!(questions.pending_summary().count, 1);
    for _ in 0..200 {
        if latest_live_waiting().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let waiting_after_first = latest_live_waiting();
    assert_eq!(waiting_after_first.len(), 1);
    assert_eq!(waiting_after_first[0].call_id, "admitted-2");
    assert_eq!(
        pending(&session, "main", Some(pair_cut)).await,
        pair_page,
        "answering one of two admitted questions must not mutate the fixed-cut page"
    );

    respond(
        &session,
        params(
            &session,
            &asked_2,
            json!([{"questionId":"ship","selected":["No"]}]),
        ),
    )
    .await
    .unwrap();
    let events = turn(&session, "main").await;
    assert_eq!(questions.pending_summary().count, 0);
    for _ in 0..200 {
        if latest_live_waiting().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(latest_live_waiting().is_empty());
    assert_eq!(
        pending(&session, "main", Some(pair_cut)).await,
        pair_page,
        "batch settlement must not mutate the fixed-cut page"
    );
    assert_eq!(pending(&session, "main", None).await["batches"], json!([]));
    let first_admitted = result(&events, "admitted-1");
    assert_eq!(first_admitted.is_error, None);
    assert_eq!(
        text(&first_admitted),
        "User answered:\n1. Ship today?\n   -> Yes"
    );
    let second_admitted = result(&events, "admitted-2");
    assert_eq!(second_admitted.is_error, None);
    assert_eq!(
        text(&second_admitted),
        "User answered:\n1. Ship today?\n   -> No"
    );
    agent.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&temp_home);
}
