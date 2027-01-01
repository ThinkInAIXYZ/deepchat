use super::*;
use dim_agent_capabilities::{
    context::model::ProductContextModel,
    context::summary_strategy::{ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin},
};

const WINDOW: u64 = 1_000_000;
const OUTPUT: u64 = 131_072;

fn step(tokens: usize) -> String {
    format!("next {}", "压缩上下文".repeat(tokens * 4 / 15))
}

fn usage(prompt_tokens: f64) -> Usage {
    Usage {
        prompt_tokens,
        completion_tokens: 1.,
        total_tokens: prompt_tokens + 1.,
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        cost: None,
        currency: None,
    }
}

fn stream(text: &str, usage: Usage) -> ModelStream {
    Box::pin(futures_util::stream::iter(vec![
        Ok(ModelChunk::MessageStart {
            message_id: "reply".into(),
        }),
        Ok(ModelChunk::Text(text.into())),
        Ok(ModelChunk::Usage(usage)),
        Ok(ModelChunk::MessageStop {
            message_id: "reply".into(),
            reason: ModelStopReason::EndTurn,
        }),
    ]))
}

fn serialized(request: &ModelRequest) -> f64 {
    serde_json::to_vec(request).unwrap().len() as f64 / 4.
}

fn summarizer(request: &ModelRequest) -> bool {
    matches!(request.system.as_deref(),
        Some(SystemPrompt::Text(text)) if text.starts_with("You summarize a coding session"))
}

fn context_too_long() -> HostError {
    HostError::Failed {
        message: "The conversation is longer than the model accepts: This model's maximum context length is 1000000 tokens.. Compact the conversation or start a new session.".into(),
        budget: None,
        kind: HostErrorKind::Http {
            status: Some(400),
            code: Some("context_length_exceeded".into()),
        },
        model: Some(Box::new(ModelFailureFacts {
            http_rejection: true,
            kind: ModelFailureKind::ContextTooLong,
            reason: Some("This model's maximum context length is 1000000 tokens".into()),
            status: Some(400),
            provider_code: Some("context_length_exceeded".into()),
            request_id: None,
            cause: Vec::new(),
            retry_after: None,
            attempts: 1,
            waited: Duration::ZERO,
            retry_after_stop: None,
            retry_forbidden: false,
        })),
        presentation: None,
    }
}

#[derive(Clone, Debug, Default)]
struct Call {
    summarizer: bool,
    tokens: f64,
}

pub(super) struct Rejecting {
    cap: f64,
    calls: std::sync::Mutex<Vec<Call>>,
}
impl Rejecting {
    pub(super) fn new(cap: f64) -> Arc<Self> {
        Arc::new(Self {
            cap,
            calls: Default::default(),
        })
    }
    pub(super) fn counts(&self) -> Vec<f64> {
        self.conversation().iter().map(|call| call.tokens).collect()
    }
    fn conversation(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| !call.summarizer)
            .cloned()
            .collect()
    }
    fn summaries(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.summarizer)
            .cloned()
            .collect()
    }
}
impl ModelDriver for Rejecting {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = summarizer(&request);
        let tokens = serialized(&request);
        self.calls.lock().unwrap().push(Call { summarizer, tokens });
        let cap = self.cap;
        Box::pin(async move {
            if !summarizer && tokens > cap {
                return Err(context_too_long());
            }
            Ok(stream(
                if summarizer {
                    super::product_summary::COMPLETE
                } else {
                    "好"
                },
                usage(tokens),
            ))
        })
    }
}

struct ToolThenReject(AtomicUsize);
impl ModelDriver for ToolThenReject {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if summarizer(&request) {
            return Box::pin(
                async move { Ok(stream(super::product_summary::COMPLETE, usage(1.))) },
            );
        }
        let tool_result = request.messages.iter().any(|message| {
            matches!(&message.content, MessageContent::Parts(parts)
                if parts.iter().any(|part| matches!(part, MessagePart::ToolResult { .. })))
        });
        let use_tool = request
            .messages
            .iter()
            .rev()
            .find_map(|message| {
                (message.role == Role::User).then(|| match &message.content {
                    MessageContent::Text(text) => Some(text.contains("use the tool")),
                    MessageContent::Parts(_) => None,
                })
            })
            .flatten()
            .unwrap_or(false);
        if tool_result {
            let call = self.0.fetch_add(1, Ordering::SeqCst);
            return Box::pin(async move {
                if call == 0 {
                    Err(context_too_long())
                } else {
                    Ok(stream("done", usage(1.)))
                }
            });
        }
        if !use_tool {
            return Box::pin(async move { Ok(stream("ok", usage(1.))) });
        }
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "tool-turn".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "echo-call".into(),
                    name: "echo".into(),
                }),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "echo-call".into(),
                    name: "echo".into(),
                    input: serde_json::from_value(serde_json::json!({"text":"tool result"}))
                        .unwrap(),
                })),
                Ok(ModelChunk::MessageStop {
                    message_id: "tool-turn".into(),
                    reason: ModelStopReason::ToolUse,
                }),
            ])) as ModelStream)
        })
    }
}

struct TextThenReject;
impl ModelDriver for TextThenReject {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if summarizer(&request) {
            return Box::pin(
                async move { Ok(stream(super::product_summary::COMPLETE, usage(1.))) },
            );
        }
        Box::pin(async {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "reply".into(),
                }),
                Ok(ModelChunk::Text("partial".into())),
                Err(context_too_long()),
            ])) as ModelStream)
        })
    }
}

pub(super) struct Honest {
    window: f64,
    calls: std::sync::Mutex<Vec<Call>>,
}
impl Honest {
    pub(super) fn new(window: f64) -> Arc<Self> {
        Arc::new(Self {
            window,
            calls: Default::default(),
        })
    }
    pub(super) fn counts(&self) -> Vec<f64> {
        self.conversation()
            .iter()
            .map(|call| 2. * call.tokens)
            .collect()
    }
    fn conversation(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| !call.summarizer)
            .cloned()
            .collect()
    }
}
impl ModelDriver for Honest {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = summarizer(&request);
        let tokens = serialized(&request);
        self.calls.lock().unwrap().push(Call { summarizer, tokens });
        let real = 2. * tokens;
        let window = self.window;
        Box::pin(async move {
            if real > window {
                return Err(context_too_long());
            }
            Ok(stream(
                if summarizer {
                    super::product_summary::COMPLETE
                } else {
                    "好"
                },
                usage(real),
            ))
        })
    }
}

struct Local;
impl ResolveModelConnection for Local {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Local,
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

struct BigSystem(usize);
impl PrepareContext for BigSystem {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        let body = "x".repeat(self.0);
        let mut request = (*request).clone();
        request.system = Some(Arc::new(SystemPrompt::Text(body)));
        Box::pin(async move { Ok(Arc::new(request)) })
    }
}

struct IdentityContext;
impl PrepareContext for IdentityContext {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move { Ok(request) })
    }
}

struct Skipping;
impl CompactionStrategy for Skipping {
    fn name(&self) -> &str {
        "skipping"
    }
    fn replacement_size(&self, model: &dyn ContextModel, _: f64) -> f64 {
        model.count_tokens(&ModelRequest::new("", "", Vec::new()))
    }
    fn compact(&self, _: CompactionInput, _: CancellationToken) -> HostFuture<'_, StrategyOutcome> {
        Box::pin(async {
            Ok(StrategyOutcome::Skipped {
                reason: "nothing_to_compact".into(),
                diagnostics: StrategyDiagnostics {
                    model_call_count: 0,
                    model_usage: None,
                    record: CompactionStrategyRecord {
                        kind: "skipping".into(),
                        details: Default::default(),
                    },
                },
            })
        })
    }
}

enum Strategy {
    Product,
    Skipped,
    Counting(Arc<CountResolutions>),
}

async fn session_with(
    driver: Arc<dyn ModelDriver>,
    strategy: Strategy,
    prepare: Arc<dyn PrepareContext>,
    window: u64,
    output: u64,
    tools: SessionTools,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let resolver: Arc<dyn ResolveContextModel> = match &strategy {
        Strategy::Counting(counter) => counter.clone(),
        _ => Arc::new(ProductContextModel),
    };
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(prepare)))
        .session_value(Arc::new(ContextModelHost(Some(resolver))));
    match strategy {
        Strategy::Product | Strategy::Counting(_) => {
            builder.require_feature(Feature::new("ProductSummaryStrategy").session(
                "ProductSummaryStrategy",
                move |names| {
                    Ok(Box::new(ProductSummaryStrategyPlugin::new(
                        names,
                        ProductSummaryStrategyConfig::default(),
                    )?))
                },
            ));
        }
        Strategy::Skipped => {
            builder.session_value(Arc::new(CompactionStrategyHost(Some(Arc::new(Skipping)))));
        }
    }
    builder.require_feature(
        Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
            Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
        }),
    );
    let snapshot = serde_json::json!({
        "target": {"providerId": "local", "modelId": "small"},
        "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": window, "maxOutputTokens": output}
    });
    let snapshot: ModelCapabilitySnapshot = serde_json::from_value(snapshot).unwrap();
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(ModelSelection {
                provider_id: "local".into(),
                model_id: "small".into(),
                capability_snapshot: Some(snapshot),
                config: None,
                metadata: None,
            }),
        }),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap();
    let tools = match tools {
        SessionTools::None => Some(Vec::new()),
        SessionTools::All => Some(vec!["echo".into()]),
    };
    let session = agent
        .create_session(
            SessionConfig {
                tools,
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    (agent, session)
}

enum SessionTools {
    None,
    All,
}

async fn session_without_a_policy(
    driver: Arc<dyn ModelDriver>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)));
    builder.require_feature(
        Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
            Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
        }),
    );
    let snapshot = serde_json::json!({
        "target": {"providerId": "local", "modelId": "small"},
        "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": WINDOW, "maxOutputTokens": OUTPUT}
    });
    let snapshot: ModelCapabilitySnapshot = serde_json::from_value(snapshot).unwrap();
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(ModelSelection {
                provider_id: "local".into(),
                model_id: "small".into(),
                capability_snapshot: Some(snapshot),
                config: None,
                metadata: None,
            }),
        }),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(Vec::new()),
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    (agent, session)
}

#[derive(Clone, Debug, Default)]
struct Turn {
    estimate: Option<f64>,
    start: Option<CompactionTrigger>,
    result: Option<&'static str>,
    ended: Option<&'static str>,
    error: Option<String>,
    budgets: Vec<Option<bool>>,
    failures: Vec<ModelFailure>,
    compactions: usize,
    completed_compactions: usize,
}
impl Turn {
    fn from(tail: &[Arc<AgentEvent>]) -> Self {
        let mut turn = Self::default();
        for event in tail {
            match &event.kind {
                EventKind::ContextBudget(data) => {
                    turn.estimate = Some(data.estimated_input_tokens);
                }
                EventKind::ContextCompactionStart(data) => turn.start = Some(data.trigger),
                EventKind::ContextCompaction(data) => {
                    turn.compactions += 1;
                    turn.result = Some(match &data.outcome {
                        ContextCompactionResult::Completed { .. } => {
                            turn.completed_compactions += 1;
                            "completed"
                        }
                        ContextCompactionResult::Failed { .. } => "failed",
                        ContextCompactionResult::Skipped { .. } => "skipped",
                        ContextCompactionResult::Cancelled { .. } => "cancelled",
                    });
                }
                EventKind::ModelOutputEnd(data) => {
                    if let ModelOutputOutcome::Failed {
                        budget, failure, ..
                    } = &data.outcome
                    {
                        turn.failures.extend(failure.as_deref().cloned());
                        turn.budgets.push(Some(budget.is_some()));
                    }
                }
                EventKind::TurnEnd(data) => {
                    turn.ended = Some(match &data.outcome {
                        TurnOutcome::Completed { .. } => "completed",
                        TurnOutcome::Failed { error } => {
                            turn.error = Some(error.clone());
                            "failed"
                        }
                        TurnOutcome::Cancelled { .. } => "cancelled",
                    });
                }
                _ => {}
            }
        }
        turn
    }
}

struct Fed {
    session: dim_agent_runtime::Session,
    turns: Vec<Turn>,
    seen: usize,
}
impl Fed {
    fn new(session: dim_agent_runtime::Session) -> Self {
        Self {
            session,
            turns: Vec::new(),
            seen: 0,
        }
    }
    async fn feed(&mut self, text: String) -> &Turn {
        self.session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        self.session.idle("main").await.unwrap();
        let events = chain_events(&self.session, "main", ..).await.unwrap();
        let turn = Turn::from(&events[self.seen..]);
        self.seen = events.len();
        self.turns.push(turn);
        self.turns.last().unwrap()
    }
}

fn printed(turns: &[Turn]) {
    for (index, turn) in turns.iter().enumerate() {
        println!(
            "turn {index}: estimate={:?} start={:?} result={:?} ended={:?} budgets={:?}",
            turn.estimate.map(|value| value.round()),
            turn.start,
            turn.result,
            turn.ended,
            turn.budgets
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_rejection_compacts_once_and_the_turn_continues() {
    let driver = Rejecting::new(26_000.);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(IdentityContext),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    for _ in 0..3 {
        let turn = fed.feed(step(8_000)).await.clone();
        assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    }
    let overflow = fed.feed(step(2_300)).await.clone();
    assert_eq!(
        overflow.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{overflow:?}"
    );
    assert_eq!(overflow.result, Some("completed"), "{overflow:?}");
    assert_eq!(overflow.ended, Some("completed"), "{overflow:?}");
    assert_eq!(
        overflow.budgets,
        [Some(true)],
        "the rejected request asked for one recovery: {overflow:?}"
    );
    let calls = driver.conversation();
    assert_eq!(calls.len(), 5, "four turns and one retry: {calls:?}");
    assert!(calls[3].tokens > 26_000., "{calls:?}");
    assert!(calls[4].tokens <= 26_000., "{calls:?}");
    let summaries = driver.summaries();
    assert_eq!(summaries.len(), 1, "{summaries:?}");
    assert!(summaries[0].tokens <= 26_000., "{summaries:?}");

    let short = fed.feed("still here".into()).await.clone();
    assert_eq!(short.ended, Some("completed"), "{short:?}");
    let next = fed.feed(step(8_000)).await.clone();
    assert_eq!(
        next.ended,
        Some("completed"),
        "the next large message still fits the recovered context: {next:?}"
    );
    assert_eq!(
        fed.turns.iter().filter(|turn| turn.start.is_some()).count(),
        1,
        "one rejection compacts one context"
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_rejection_after_recovery_fails_with_its_contributors() {
    let driver = Rejecting::new(25_500.);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(BigSystem(90_000)),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let warm = fed.feed(step(2_000)).await.clone();
    assert_eq!(warm.ended, Some("completed"), "{warm:?}");
    let turn = fed.feed(step(12_000)).await.clone();
    assert_eq!(
        turn.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{turn:?}"
    );
    assert_eq!(turn.compactions, 1, "{turn:?}");
    assert_eq!(turn.result, Some("completed"), "{turn:?}");
    assert_eq!(turn.ended, Some("failed"), "{turn:?}");
    assert_eq!(
        turn.budgets,
        [Some(true), Some(false)],
        "only the first rejection requests a recovery: {turn:?}"
    );
    let error = turn.error.as_deref().unwrap();
    assert!(error.contains("Largest estimated parts"), "{error}");
    assert!(error.contains("systemPrompt"), "{error}");
    assert_eq!(
        driver.conversation().len(),
        3,
        "the warm turn, the rejected request, and its retry: {:?}",
        driver.conversation()
    );
    assert_eq!(driver.summaries().len(), 1);
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_recovery_that_the_provider_still_rejects_does_not_compact_again() {
    let driver = Rejecting::new(40_000.);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(BigSystem(160_000)),
        60_000,
        8_000,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed(step(15_000)).await.clone();
    assert_eq!(
        turn.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{turn:?}"
    );
    assert_eq!(turn.compactions, 1, "{turn:?}");
    assert_eq!(turn.ended, Some("failed"), "{turn:?}");
    assert_eq!(
        turn.budgets,
        [Some(false)],
        "a locally compacted request cannot ask for another recovery: {turn:?}"
    );
    let error = turn.error.as_deref().unwrap();
    assert!(error.contains("Largest estimated parts"), "{error}");
    assert!(error.contains("systemPrompt"), "{error}");
    assert_eq!(
        driver.conversation().len(),
        1,
        "only the compacted request was sent: {:?}",
        driver.conversation()
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_before_the_rejection_runs_once_and_the_recovery_continues() {
    let driver = Arc::new(ToolThenReject(AtomicUsize::new(0)));
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(IdentityContext),
        WINDOW,
        OUTPUT,
        SessionTools::All,
    )
    .await;
    let mut fed = Fed::new(session);
    let warm = fed.feed(step(80_000)).await.clone();
    assert_eq!(warm.ended, Some("completed"), "{warm:?}");
    let turn = fed.feed("use the tool".into()).await.clone();
    assert_eq!(
        turn.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{turn:?}"
    );
    assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    assert_eq!(turn.budgets, [Some(true)], "{turn:?}");
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    let results: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1, "the echo call settles once");
    assert_eq!(results[0].results.len(), 1);
    assert_eq!(results[0].results[0].result.content, "tool result".into());
    assert_ne!(results[0].results[0].result.is_error, Some(true));
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(&event.kind, EventKind::Text(data) if data.delta.contains("done"))
            )
            .count(),
        1
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejection_after_committed_text_fails_without_a_recovery() {
    let driver = Arc::new(TextThenReject);
    let (agent, session) = session_with(
        driver,
        Strategy::Product,
        Arc::new(IdentityContext),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed("say something".into()).await.clone();
    assert_eq!(
        turn.start, None,
        "no compaction may replace the text: {turn:?}"
    );
    assert_eq!(turn.ended, Some("failed"), "{turn:?}");
    assert_eq!(
        turn.budgets,
        [Some(false)],
        "the failure carries no recovery budget: {turn:?}"
    );
    let error = turn.error.as_deref().unwrap();
    assert!(!error.contains("Largest estimated parts"), "{error}");
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    assert!(
        events.iter().any(
            |event| matches!(&event.kind, EventKind::Text(data) if data.delta.contains("partial"))
        ),
        "the committed text stays"
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovery_that_cannot_compact_names_what_occupies_the_context() {
    let driver = Rejecting::new(10_000.);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Skipped,
        Arc::new(IdentityContext),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed(step(40_000)).await.clone();
    assert_eq!(
        turn.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{turn:?}"
    );
    assert_eq!(turn.result, Some("skipped"), "{turn:?}");
    assert_eq!(turn.ended, Some("failed"), "{turn:?}");
    let error = turn.error.as_deref().unwrap();
    assert!(
        error.contains("Context recovery could not compact: nothing_to_compact"),
        "{error}"
    );
    assert!(error.contains("Largest estimated parts"), "{error}");
    assert!(error.contains("messages"), "{error}");
    let display = turn
        .failures
        .get(1)
        .expect("safe skipped compaction failure");
    assert_eq!(display.kind, ModelFailureKind::ContextTooLong);
    assert!(display.reason.as_deref().unwrap().contains("messages"));
    assert_eq!(display.attempts, 1);
    assert_eq!(driver.conversation().len(), 1);
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_without_a_compaction_policy_keeps_the_plain_failure() {
    let driver = Rejecting::new(0.);
    let (agent, session) = session_without_a_policy(driver.clone()).await;
    let mut fed = Fed::new(session);
    let turn = fed.feed("hello".into()).await.clone();
    assert_eq!(turn.start, None, "{turn:?}");
    assert_eq!(turn.ended, Some("failed"), "{turn:?}");
    assert_eq!(
        turn.budgets,
        [Some(false)],
        "nothing can recover without a compaction policy: {turn:?}"
    );
    assert_eq!(driver.conversation().len(), 1);
    printed(&fed.turns);
    agent.close().await.unwrap();
}

fn honest_step() -> String {
    format!("next {}", "压缩上下文".repeat(50_000 / 15))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn summary_overflow_on_an_oversized_message_recovers_once() {
    let driver = Honest::new(WINDOW as f64);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(IdentityContext),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let mut baseline = 0.;
    for _ in 0..40 {
        let turn = fed.feed(honest_step()).await;
        baseline = 2. * driver.conversation().last().unwrap().tokens;
        if baseline >= 400_000. {
            assert!(turn.estimate() < 782_035.2, "{turn:?}");
            break;
        }
    }
    let before = driver.calls.lock().unwrap().len();
    let bytes = (2. * (WINDOW as f64 + 32_000. - baseline) + 120_000.) as usize;
    let turn = fed
        .feed(format!("next {}", "压缩上下文".repeat(bytes / 15)))
        .await
        .clone();
    assert_eq!(
        turn.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{turn:?}"
    );
    assert_eq!(turn.result, Some("completed"), "{turn:?}");
    assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    assert_eq!(turn.compactions, 1);
    assert_eq!(turn.budgets, [Some(true)]);
    {
        let calls = driver.calls.lock().unwrap();
        let [original, first, pieces @ .., retry] = &calls[before..] else {
            panic!("missing recovery calls: {:?}", &calls[before..])
        };
        assert!(!original.summarizer && 2. * original.tokens > driver.window);
        assert!(first.summarizer && 2. * first.tokens > driver.window);
        assert!(
            pieces.len() >= 2
                && pieces
                    .iter()
                    .all(|call| call.summarizer && 2. * call.tokens <= driver.window)
        );
        assert!(!retry.summarizer && 2. * retry.tokens <= driver.window);
    }
    let next = fed.feed("still here".into()).await;
    assert_eq!(next.ended, Some("completed"), "{next:?}");
    assert_eq!(next.compactions, 0);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_summary_overflow_fails_one_recovery_and_preserves_the_history() {
    let driver = Honest::new(10_000.);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(IdentityContext),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let seed = fed.feed("hello".into()).await;
    assert_eq!(
        seed.ended,
        Some("completed"),
        "{seed:?} {:?}",
        driver.conversation()
    );
    let mut expected = manual_compaction::projected(&fed.session, "main").await;
    let input = step(720_000);
    expected.push(Message::text(Role::User, input.clone()));
    let turn = fed.feed(input).await.clone();
    assert_eq!(
        turn.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted),
        "{turn:?}"
    );
    assert_eq!(turn.result, Some("failed"), "{turn:?}");
    assert_eq!(turn.ended, Some("failed"), "{turn:?}");
    assert_eq!(turn.completed_compactions, 0, "{turn:?}");
    assert_eq!(turn.compactions, 1);
    assert_eq!(turn.budgets, [Some(true), Some(false)]);
    {
        let calls = driver.calls.lock().unwrap();
        let rejected = &calls[1..];
        assert_eq!(rejected.len(), 9, "{rejected:?}");
        assert!(!rejected[0].summarizer && rejected[1..].iter().all(|call| call.summarizer));
        assert!(rejected.iter().all(|call| 2. * call.tokens > driver.window));
        assert!(
            rejected[1..]
                .windows(2)
                .all(|pair| pair[1].tokens < pair[0].tokens)
        );
    }
    assert_eq!(
        manual_compaction::projected(&fed.session, "main").await,
        expected
    );
    let failure = turn.failures.get(1).expect("safe summary failure");
    assert_eq!(failure.kind, ModelFailureKind::ContextTooLong);
    assert_eq!(failure.attempts, 1);
    let reason = failure.reason.as_deref().unwrap();
    assert!(reason.contains("Largest estimated parts"));
    assert!(!reason.contains("maximum context length"));
    let error = turn.error.as_deref().unwrap();
    assert!(error.contains("longer than the model accepts"), "{error}");
    assert!(error.contains("Largest estimated parts"), "{error}");
    assert!(error.contains("request budget exhausted"), "{error}");
    assert!(error.contains("transcript entry"), "{error}");
    let next = fed.feed("still here".into()).await.clone();
    assert_eq!(next.ended, Some("failed"), "{next:?}");
    assert_eq!(
        fed.turns
            .iter()
            .filter(|turn| turn.completed_compactions > 0)
            .count(),
        0,
        "the history stays unchanged"
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

impl Turn {
    fn estimate(&self) -> f64 {
        self.estimate.expect("the turn reports a context budget")
    }
}

#[derive(Default)]
struct CountResolutions {
    calls: AtomicUsize,
    at_rejection: AtomicUsize,
}

impl ResolveContextModel for CountResolutions {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        ProductContextModel.resolve(request, cancel)
    }
}

impl ModelDriver for CountResolutions {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            if summarizer(&request) {
                return Ok(stream("short", usage(100.)));
            }
            self.at_rejection
                .store(self.calls.load(Ordering::SeqCst), Ordering::SeqCst);
            Err(context_too_long())
        })
    }
}

#[tokio::test]
async fn a_final_rejection_needs_no_new_context_resolution() {
    let driver = Arc::new(CountResolutions::default());
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Counting(driver.clone()),
        Arc::new(BigSystem(160_000)),
        60_000,
        8_000,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed(step(15_000)).await;
    assert_eq!(turn.ended, Some("failed"));
    assert!(turn.error.as_deref().unwrap().contains("systemPrompt"));
    assert_eq!(
        driver.calls.load(Ordering::SeqCst),
        driver.at_rejection.load(Ordering::SeqCst),
        "diagnostics must reuse the prepared counter"
    );
    agent.close().await.unwrap();
}

struct HeldOverflow {
    during_summary: bool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    calls: AtomicUsize,
    sent: std::sync::Mutex<Vec<String>>,
}

impl ModelDriver for HeldOverflow {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            let summary = summarizer(&request);
            let rejected = !summary && self.calls.fetch_add(1, Ordering::SeqCst) == 1;
            if !summary {
                self.sent
                    .lock()
                    .unwrap()
                    .push(serde_json::to_string(&request.messages).unwrap());
            }
            if (summary && self.during_summary) || (rejected && !self.during_summary) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            if rejected {
                return Err(context_too_long());
            }
            Ok(stream(
                if summary {
                    super::product_summary::COMPLETE
                } else {
                    "ok"
                },
                usage(serialized(&request)),
            ))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_before_rejection_or_during_recovery_reaches_the_first_resend() {
    for during_summary in [false, true] {
        let driver = Arc::new(HeldOverflow {
            during_summary,
            entered: Default::default(),
            release: Default::default(),
            calls: Default::default(),
            sent: Default::default(),
        });
        let (agent, session) = session_with(
            driver.clone(),
            Strategy::Product,
            Arc::new(IdentityContext),
            WINDOW,
            OUTPUT,
            SessionTools::None,
        )
        .await;
        let mut fed = Fed::new(session);
        assert_eq!(fed.feed(step(8_000)).await.ended, Some("completed"));
        let session = &fed.session;
        session
            .submit(step(8_000), InputMode::Queue, "main")
            .await
            .unwrap();
        tokio::time::timeout(FLOW_GUARD, driver.entered.notified())
            .await
            .unwrap();
        let steer = session
            .submit("STEER-MARKER".into(), InputMode::Steer, "main")
            .await
            .unwrap();
        let applied = manual_compaction::until(session, |events| {
            events.iter().any(|event| {
                matches!(&event.kind, EventKind::InputApplied(data) if data.input_id == steer.id)
            })
        })
        .await;
        manual_compaction::consumed(session, applied.last().unwrap().sequence).await;
        driver.release.notify_one();
        session.idle("main").await.unwrap();
        let events = chain_events(session, "main", ..).await.unwrap();
        let turn = Turn::from(&events[fed.seen..]);
        assert_eq!(turn.ended, Some("completed"), "{turn:?}");
        let consumed = events.iter().filter(|event| {
            matches!(&event.kind, EventKind::InputConsumed(data) if data.input_id == steer.id)
        });
        assert_eq!(consumed.count(), 1);
        {
            let sent = driver.sent.lock().unwrap();
            assert_eq!(
                sent[2].matches("STEER-MARKER").count(),
                1,
                "first resend, during_summary={during_summary}"
            );
            assert_eq!(sent.len(), 3);
        }
        assert_eq!(turn.compactions, usize::from(during_summary));
        agent.close().await.unwrap();
    }
}

struct RetryThenOverflow {
    reject_at: usize,
    delay: Duration,
    calls: AtomicUsize,
}
impl ModelDriver for RetryThenOverflow {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            if summarizer(&request) {
                return Ok(stream("short", usage(100.)));
            }
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                return Ok(stream("ok", usage(serialized(&request))));
            }
            if call == self.reject_at {
                return Err(context_too_long());
            }
            let mut error = context_too_long();
            if let HostError::Failed {
                model: Some(facts), ..
            } = &mut error
            {
                facts.kind = ModelFailureKind::ServerError;
                facts.retry_after = Some(self.delay);
                facts.status = Some(503);
                facts.provider_code = None;
            }
            Err(error)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn recovery_shares_the_attempt_and_wait_limits() {
    for (reject_at, seconds, attempts, compactions) in [(3, 1, 8, 1), (8, 1, 8, 0), (2, 300, 2, 0)]
    {
        let driver = Arc::new(RetryThenOverflow {
            reject_at,
            delay: Duration::from_secs(seconds),
            calls: Default::default(),
        });
        let (agent, session) = session_with(
            driver.clone(),
            Strategy::Product,
            Arc::new(IdentityContext),
            WINDOW,
            OUTPUT,
            SessionTools::None,
        )
        .await;
        let mut fed = Fed::new(session);
        assert_eq!(fed.feed(step(8_000)).await.ended, Some("completed"));
        let turn = fed.feed(step(8_000)).await;
        assert_eq!(turn.ended, Some("failed"), "{turn:?}");
        assert_eq!(
            driver.calls.load(Ordering::SeqCst) - 1,
            attempts,
            "shared conversation attempts at {reject_at}"
        );
        assert_eq!(turn.compactions, compactions);
        assert_eq!(turn.budgets.last(), Some(&Some(false)));
        let failure = turn.failures.last().unwrap();
        assert_eq!(usize::from(failure.attempts), attempts);
        if compactions == 0 {
            assert_eq!(failure.kind, ModelFailureKind::ContextTooLong);
            assert!(failure.waited_ms >= (reject_at as u64 - 1) * seconds * 1000);
        } else {
            assert_eq!(failure.kind, ModelFailureKind::ServerError);
            assert!(failure.waited_ms >= turn.failures[0].waited_ms + 4000);
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn an_explicit_driver_budget_needs_a_policy() {
    let (agent, session) =
        session_without_a_policy(Arc::new(BudgetFailure(Default::default()))).await;
    let mut fed = Fed::new(session);
    let turn = fed.feed("hello".into()).await;
    assert_eq!(turn.ended, Some("failed"));
    assert_eq!(turn.budgets, [Some(false)]);
    agent.close().await.unwrap();
}

struct RejectRecoveryPreparation(AtomicUsize);
impl PrepareContext for RejectRecoveryPreparation {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                return Ok(request);
            }
            Err(HostError::Failed {
                kind: HostErrorKind::Other,
                message: "recovery preparation failed".into(),
                model: Some(Box::new(ModelFailureFacts::unknown(Some(
                    "private reason".into(),
                )))),
                presentation: None,
                budget: Some(ProviderOutputBudgetFacts {
                    input_tokens: 800.,
                    context_window: 1000.,
                    requested_max_tokens: 400.,
                    allowed_max_tokens: 200.,
                    ratio: 1.,
                }),
            })
        })
    }
}

#[tokio::test]
async fn a_failed_recovery_preparation_cannot_request_another_recovery() {
    let (agent, session) = session_with(
        Rejecting::new(0.),
        Strategy::Product,
        Arc::new(RejectRecoveryPreparation(Default::default())),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed("hello".into()).await;
    assert_eq!(turn.ended, Some("failed"));
    assert_eq!(turn.budgets, [Some(true), Some(false)]);
    assert_eq!(turn.failures.len(), 1);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_leaves_room_for_a_retry_when_the_provider_window_is_smaller() {
    let driver = Rejecting::new(26_500.);
    let (agent, session) = session_with(
        driver.clone(),
        Strategy::Product,
        Arc::new(BigSystem(90_000)),
        WINDOW,
        OUTPUT,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed(format!("head{}tail", step(5_000))).await;
    assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    assert_eq!(turn.completed_compactions, 1);
    assert_eq!(driver.summaries().len(), 1);
    assert!(
        matches!(driver.counts().as_slice(), [first, retry] if *first > 26_500. && *retry <= 26_500.)
    );
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    let input = events
        .iter()
        .find(|e| matches!(e.kind, EventKind::InputMessage(_)))
        .unwrap();
    let retry = events
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            EventKind::ModelCall(data) => {
                Some(serde_json::to_string(&data.request.messages).unwrap())
            }
            _ => None,
        })
        .unwrap();
    assert!(
        retry.contains("head")
            && retry.contains("tail")
            && retry.contains(&format!("[input {}]", input.id))
    );
    agent.close().await.unwrap();
}

struct LongSummary;
impl ModelDriver for LongSummary {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            let reply = if summarizer(&request) {
                super::product_summary::COMPLETE.replace("摘要", &"s".repeat(3_300))
            } else {
                "ok".into()
            };
            Ok(stream(&reply, usage(serialized(&request))))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_cannot_commit_without_the_latest_request() {
    let (agent, session) = session_with(
        Arc::new(LongSummary),
        Strategy::Product,
        Arc::new(BigSystem(60_000)),
        32_000,
        16_000,
        SessionTools::None,
    )
    .await;
    let mut fed = Fed::new(session);
    let turn = fed.feed("u".repeat(7_200)).await;
    assert_eq!(turn.result, Some("failed"), "{turn:?}");
    assert_eq!(turn.completed_compactions, 0);
    assert_eq!(turn.ended, Some("failed"));
    assert!(
        turn.error
            .as_ref()
            .unwrap()
            .contains("too large: systemPrompt"),
        "{turn:?}"
    );
    agent.close().await.unwrap();
}
