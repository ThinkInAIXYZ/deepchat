use super::*;
use crate::host_flows::{StoredImages, sent_parts, stored_png};
use dim_agent_capabilities::{
    context::model::ProductContextModel,
    context::preparation::{ContextPreparation, ContextUsageError},
    context::summary_strategy::{
        ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin, TargetRule,
    },
};

const WINDOW: u64 = 1_000_000;
const OUTPUT: u64 = 131_072;
const THRESHOLD: f64 = 782_035.2;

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

fn local_tokens(request: &ModelRequest) -> f64 {
    dim_agent_capabilities::context::model::window_facts(1, 1., request).count_tokens(request)
}

fn is_summarizer(request: &ModelRequest) -> bool {
    matches!(request.system.as_deref(),
        Some(SystemPrompt::Text(text)) if text.starts_with("You summarize a coding session"))
}

struct Doubling {
    reported: std::sync::Mutex<Vec<f64>>,
}
impl Doubling {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            reported: Default::default(),
        })
    }
    fn reported(&self) -> Vec<f64> {
        self.reported.lock().unwrap().clone()
    }
}
impl ModelDriver for Doubling {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let real = 2. * serde_json::to_vec(&request).unwrap().len() as f64 / 4.;
        if !is_summarizer(&request) {
            self.reported.lock().unwrap().push(real);
        }
        Box::pin(async move { Ok(stream("好", usage(real))) })
    }
}

struct Frugal;
impl ModelDriver for Frugal {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async { Ok(stream("好", usage(200.))) })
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

#[derive(Clone, Copy)]
struct Algorithm {
    name: &'static str,
    supported: bool,
    window: f64,
    output: f64,
    threshold: f64,
}
impl Algorithm {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            supported: true,
            window: 100_000.,
            output: 8_000.,
            threshold: 76_000.,
        }
    }
}
impl ContextModel for Algorithm {
    fn context_window(&self) -> f64 {
        self.window
    }
    fn output_tokens(&self) -> f64 {
        self.output
    }
    fn threshold_tokens(&self) -> f64 {
        self.threshold
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        let fixed = self.fixed(
            request.system.as_deref(),
            request.tools.as_deref().map(Vec::as_slice),
        );
        let messages =
            request
                .messages
                .iter()
                .fold(ContextContribution::default(), |total, message| {
                    let message = self.message(message);
                    ContextContribution {
                        serialized_bytes: total.serialized_bytes + message.serialized_bytes,
                        images: total.images + message.images,
                    }
                });
        self.estimate(ContextContribution {
            serialized_bytes: fixed.serialized_bytes + messages.serialized_bytes,
            images: fixed.images + messages.images,
        })
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        self.supported.then_some(self)
    }
}
impl ContextCounter for Algorithm {
    fn algorithm(&self) -> &str {
        self.name
    }
    fn fixed(&self, _: Option<&SystemPrompt>, _: Option<&[ToolDefinition]>) -> ContextContribution {
        ContextContribution {
            serialized_bytes: 1,
            images: 0,
        }
    }
    fn message(&self, message: &Message) -> ContextContribution {
        ContextContribution {
            serialized_bytes: serde_json::to_vec(message).unwrap().len() as u64 + 1,
            images: 0,
        }
    }
    fn estimate(&self, contribution: ContextContribution) -> f64 {
        contribution.serialized_bytes.max(2) as f64
    }
}

struct Routing;
impl ResolveContextModel for Routing {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        let name = algorithm_name(&request);
        Box::pin(async move { Ok(Arc::new(Algorithm::new(name)) as Arc<dyn ContextModel>) })
    }
}

fn algorithm_name(request: &ModelRequest) -> &'static str {
    match request
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.extensions.get("route"))
        .and_then(|route| route.as_str())
    {
        Some("b") => "test/counter-b",
        _ => "test/counter-a",
    }
}

fn algorithm_tokens(request: &ModelRequest) -> f64 {
    Algorithm::new(algorithm_name(request)).count_tokens(request)
}

#[derive(Clone, Copy)]
enum Edit {
    None,
    Same,
    Alternate,
    MatchingTools,
    Once,
    Varied,
    RequestId,
    RecordWithFirstAppend,
    LargeOnce,
    LargeEveryTime,
    ExtensionOnce,
    MissingTurnInput,
    Third,
    PlainRoute {
        fixed: bool,
    },
    Reordered,
    SampledRecording,
    SameWithExtension,
    ImagesOnce,
    HostField {
        declared: bool,
        changing: bool,
        append: bool,
    },
    Sizes {
        system: [usize; 2],
        suffix: [usize; 2],
    },
    System {
        first: &'static str,
        append: bool,
    },
    Route(&'static [&'static str]),
}

struct Editing {
    edit: Edit,
    calls: AtomicUsize,
}
impl Editing {
    fn new(edit: Edit) -> Arc<Self> {
        Arc::new(Self {
            edit,
            calls: AtomicUsize::new(0),
        })
    }
}
const IMAGE_DATA: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

fn appended_image() -> Message {
    Message {
        role: Role::User,
        content: MessageContent::Parts(vec![MessagePart::Image {
            source: ImageSource {
                file_id: None,
                source_type: ImageSourceType::Base64,
                media_type: "image/png".into(),
                data: Some(IMAGE_DATA.into()),
                url: None,
            },
        }]),
        response_output: None,
    }
}
impl PrepareContext for Editing {
    fn bookkeeping_extensions(&self) -> Vec<String> {
        match self.edit {
            Edit::HostField { declared: true, .. } => vec!["hostSequence".into()],
            _ => Vec::new(),
        }
    }
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let mut request = (*request).clone();
        match self.edit {
            Edit::None => {}
            Edit::HostField {
                changing, append, ..
            } => {
                if append {
                    request
                        .messages
                        .push(Arc::new(Message::text(Role::User, "host context")));
                }
                let value = if changing {
                    format!("call-{call}")
                } else {
                    "call-0".into()
                };
                request
                    .metadata
                    .get_or_insert_default()
                    .extensions
                    .insert("hostSequence".into(), value.into());
            }
            Edit::Sizes { system, suffix } => {
                let i = call.min(1);
                request.system = Some(Arc::new(SystemPrompt::Text("s".repeat(system[i]))));
                if suffix[i] > 0 {
                    request
                        .messages
                        .push(Arc::new(Message::text(Role::User, "z".repeat(suffix[i]))));
                }
            }
            Edit::System { first, append } => {
                let system = if call == 0 { first } else { "B" };
                request.system = Some(Arc::new(SystemPrompt::Text(format!(
                    "You are assistant {system} today."
                ))));
                if append {
                    request
                        .messages
                        .push(Arc::new(Message::text(Role::User, "host context")));
                }
            }
            Edit::Alternate if call == 1 => {}
            Edit::Same | Edit::Alternate => request
                .messages
                .push(Arc::new(Message::text(Role::User, "host context"))),
            Edit::MatchingTools => {
                request.tools = None;
                request.messages.push(Arc::new(Message::text(
                    Role::User,
                    "x".repeat(200 + call * 37),
                )));
            }
            Edit::MissingTurnInput => {
                request.metadata.as_mut().unwrap().turn_input = None;
                if call == 1 {
                    request
                        .messages
                        .push(Arc::new(Message::text(Role::User, "host context")));
                }
            }
            Edit::LargeEveryTime => request
                .messages
                .push(Arc::new(Message::text(Role::User, "z".repeat(24_000)))),
            Edit::LargeOnce | Edit::ExtensionOnce if call == 1 => {
                if matches!(self.edit, Edit::ExtensionOnce) {
                    request
                        .metadata
                        .get_or_insert_default()
                        .extensions
                        .insert("variant".into(), "other".into());
                }
                request
                    .messages
                    .push(Arc::new(Message::text(Role::User, "z".repeat(24_000))));
            }
            Edit::LargeOnce | Edit::ExtensionOnce => {}
            Edit::Third if call == 2 => request
                .messages
                .push(Arc::new(Message::text(Role::User, "host context"))),
            Edit::Third => {}
            Edit::Once if call == 1 => request
                .messages
                .push(Arc::new(Message::text(Role::User, "host context"))),
            Edit::Once => {}
            Edit::Varied => {
                request.messages.push(Arc::new(Message::text(
                    Role::User,
                    "x".repeat(200 + call * 37),
                )));
                if call == 2 {
                    request.messages.push(Arc::new(appended_image()));
                }
            }
            Edit::RecordWithFirstAppend | Edit::RequestId => {
                if matches!(self.edit, Edit::RecordWithFirstAppend) && call == 0 {
                    request
                        .messages
                        .push(Arc::new(Message::text(Role::User, "host context")));
                }
                request
                    .metadata
                    .get_or_insert_default()
                    .extensions
                    .insert("requestId".into(), format!("call-{call}").into());
            }
            Edit::Reordered => {
                request.system = Some(Arc::new(SystemPrompt::Text("s".repeat(15_200))));
                request.metadata.get_or_insert_default().extensions =
                    serde_json::from_str(r#"{"b":2,"a":1}"#).unwrap();
            }
            Edit::SampledRecording => {
                let fields = &mut request.metadata.get_or_insert_default().extensions;
                fields.clear();
                for key in match call % 4 {
                    0 => &["project", "mode"][..],
                    1 => &["requestId", "project", "mode"],
                    2 => &["mode", "project", "requestId"],
                    _ => &["project", "requestId", "mode"],
                } {
                    let value = match *key {
                        "requestId" => format!("sample-{call}").into(),
                        "project" if call % 4 == 3 => serde_json::json!({"id": 7, "name": "p"}),
                        "project" => serde_json::json!({"name": "p", "id": 7}),
                        _ => "mode".into(),
                    };
                    fields.insert((*key).into(), value);
                }
            }
            Edit::PlainRoute { fixed } => {
                if fixed {
                    request.system = Some(Arc::new(SystemPrompt::Text("s".repeat(15_200))));
                }
                if fixed || call == 1 {
                    request
                        .metadata
                        .get_or_insert_default()
                        .extensions
                        .insert("route".into(), "b".into());
                }
            }
            Edit::SameWithExtension => {
                request
                    .messages
                    .push(Arc::new(Message::text(Role::User, "host context")));
                request
                    .metadata
                    .get_or_insert_default()
                    .extensions
                    .insert("variant".into(), "stable".into());
            }
            Edit::ImagesOnce if call == 1 => {
                for _ in 0..3 {
                    request.messages.push(Arc::new(appended_image()));
                }
            }
            Edit::ImagesOnce => {}
            Edit::Route(routes) => {
                let route = routes
                    .get(call)
                    .copied()
                    .unwrap_or_else(|| routes[routes.len() - 1]);
                request
                    .metadata
                    .get_or_insert_default()
                    .extensions
                    .insert("route".into(), route.into());
                request
                    .messages
                    .push(Arc::new(Message::text(Role::User, "host context")));
            }
        }
        Box::pin(async move { Ok(Arc::new(request)) })
    }
}

fn session_builder(
    edit: Edit,
    resolver: Arc<dyn ResolveContextModel>,
    window: u64,
    output: u64,
    store: Option<Arc<super::context_reads::CountContextReads>>,
    metadata: Option<RequestMetadata>,
) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    if let Some(store) = store {
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
    }
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(ImageTools {
            large: matches!(edit, Edit::MissingTurnInput),
        }))))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Editing::new(edit))))
        .session_value(Arc::new(ContextModelHost(Some(resolver))));
    builder.require_feature(Feature::new("ProductSummaryStrategy").session(
        "ProductSummaryStrategy",
        move |names| {
            Ok(Box::new(ProductSummaryStrategyPlugin::new(
                names,
                ProductSummaryStrategyConfig {
                    target: matches!(edit, Edit::LargeEveryTime).then_some(TargetRule {
                        output_share: 1.,
                        input_share: 0.1,
                    }),
                    ..Default::default()
                },
            )?))
        },
    ));
    builder.require_feature(
        Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
            Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
        }),
    );
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(selection(window, output, metadata)),
        }),
    );
    builder
}

fn selection(window: u64, output: u64, metadata: Option<RequestMetadata>) -> ModelSelection {
    let snapshot = serde_json::json!({
        "target": {"providerId": "local", "modelId": "small"},
        "capabilities": {"modalities": ["text"], "toolCalling": false, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": window, "maxOutputTokens": output}
    });
    let snapshot: ModelCapabilitySnapshot = serde_json::from_value(snapshot).unwrap();
    ModelSelection {
        provider_id: "local".into(),
        model_id: "small".into(),
        capability_snapshot: Some(snapshot),
        config: None,
        metadata,
    }
}

async fn start_agent(builder: AgentBuilder, driver: Arc<dyn ModelDriver>) -> MinimalHost {
    MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap()
}

async fn start(
    builder: AgentBuilder,
    driver: Arc<dyn ModelDriver>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let agent = start_agent(builder, driver).await;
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
    (agent, session)
}

async fn session_with(
    edit: Edit,
    driver: Arc<dyn ModelDriver>,
    window: u64,
    output: u64,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let builder = session_builder(
        edit,
        Arc::new(ProductContextModel),
        window,
        output,
        None,
        None,
    );
    start(builder, driver).await
}

#[derive(Clone, Debug, Default)]
struct Turn {
    budget: Option<ContextBudgetData>,
    usage: Option<f64>,
    local: Option<f64>,
    tail: Option<String>,
    appended: usize,
    start: Option<CompactionTrigger>,
    result: Option<&'static str>,
    ended: Option<&'static str>,
    error: Option<String>,
}
impl Turn {
    fn from_with(tail: &[Arc<AgentEvent>], local: fn(&ModelRequest) -> f64) -> Self {
        let mut turn = Self::default();
        for event in tail {
            match &event.kind {
                EventKind::ContextBudget(data) => turn.budget = Some(data.clone()),
                EventKind::ModelUsage(data) => turn.usage = Some(data.usage.prompt_tokens),
                EventKind::ModelCall(data) => {
                    turn.local = Some(local(&data.request));
                    turn.tail =
                        data.request
                            .messages
                            .last()
                            .and_then(|message| match &message.content {
                                MessageContent::Text(text) => Some(text.clone()),
                                _ => None,
                            });
                    turn.appended = data
                        .request
                        .messages
                        .iter()
                        .rev()
                        .take_while(|message| {
                            matches!(&message.content, MessageContent::Text(text) if text == "host context")
                        })
                        .count();
                }
                EventKind::ContextCompactionStart(data) => turn.start = Some(data.trigger),
                EventKind::ContextCompaction(data) => {
                    turn.result = Some(match &data.outcome {
                        ContextCompactionResult::Completed { .. } => "completed",
                        ContextCompactionResult::Failed { .. } => "failed",
                        ContextCompactionResult::Skipped { .. } => "skipped",
                        ContextCompactionResult::Cancelled { .. } => "cancelled",
                    });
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
    fn assert_local(&self) {
        assert_eq!(self.ended, Some("completed"), "{self:?}");
        assert_eq!(self.source(), BaselineSource::FullEstimate);
        assert_eq!(self.budget.as_ref().unwrap().baseline_prompt_tokens, None);
        assert_eq!(self.estimate(), self.local.unwrap());
    }
    fn source(&self) -> BaselineSource {
        self.budget
            .as_ref()
            .expect("the turn reports a context budget")
            .baseline_source
    }
    fn estimate(&self) -> f64 {
        self.budget
            .as_ref()
            .expect("the turn reports a context budget")
            .estimated_input_tokens
    }
}

struct Fed {
    session: dim_agent_runtime::Session,
    turns: Vec<Turn>,
    seen: usize,
    local: fn(&ModelRequest) -> f64,
}
impl Fed {
    fn new(session: dim_agent_runtime::Session) -> Self {
        Self::new_with(session, local_tokens)
    }
    fn new_with(session: dim_agent_runtime::Session, local: fn(&ModelRequest) -> f64) -> Self {
        Self {
            session,
            turns: Vec::new(),
            seen: 0,
            local,
        }
    }
    async fn feed(&mut self, text: String) -> &Turn {
        self.feed_input(InputMessageData::text(text, Some(InputMode::Queue)))
            .await
    }
    async fn feed_input(&mut self, input: InputMessageData) -> &Turn {
        self.session.input(input, "main").await.unwrap();
        self.session.idle("main").await.unwrap();
        let events = chain_events(&self.session, "main", ..).await.unwrap();
        self.turns
            .push(Turn::from_with(&events[self.seen..], self.local));
        self.seen = events.len();
        self.turns.last().unwrap()
    }
    fn preparation(&self) -> Arc<ContextPreparation> {
        self.session.line("main").unwrap().service().unwrap()
    }
    async fn usage(&self) -> dim_agent_capabilities::context::preparation::ContextUsage {
        self.preparation().usage().await.unwrap()
    }
    async fn assert_usage_not_ready(&self) {
        assert!(matches!(
            self.preparation().usage().await,
            Err(ContextUsageError::NotReady { .. })
        ));
    }
}

fn text(index: usize) -> String {
    format!("turn-{index} {}", "x".repeat(2_000))
}

fn printed(turns: &[Turn]) {
    for (index, turn) in turns.iter().enumerate() {
        println!(
            "turn {index}: estimate={:?} source={:?} delta={:?} baseline={:?} start={:?} result={:?} ended={:?} local={:?} usage={:?}",
            turn.budget
                .as_ref()
                .map(|budget| budget.estimated_input_tokens.round()),
            turn.budget.as_ref().map(|budget| budget.baseline_source),
            turn.budget.as_ref().and_then(|budget| budget.delta_tokens),
            turn.budget
                .as_ref()
                .and_then(|budget| budget.baseline_prompt_tokens),
            turn.start,
            turn.result,
            turn.ended,
            turn.local,
            turn.usage
        );
    }
}

fn assert_provider_delta(turns: &[Turn], index: usize) {
    assert_provider_delta_from(&turns[index - 1], &turns[index], index);
}

fn assert_provider_delta_from(previous: &Turn, turn: &Turn, index: usize) {
    let budget = turn
        .budget
        .as_ref()
        .expect("the turn reports a context budget");
    assert_eq!(
        budget.baseline_source,
        BaselineSource::ProviderBaseline,
        "turn {index} uses the reported usage: {budget:?}"
    );
    let reported = previous.usage.expect("the previous request reports usage");
    assert_eq!(
        budget.baseline_prompt_tokens,
        Some(reported),
        "turn {index} starts from the retained usage"
    );
    let local = turn.local.expect("the request is recorded");
    let previous_local = previous.local.expect("the previous request is recorded");
    assert_eq!(
        budget.delta_tokens,
        Some(local - previous_local),
        "turn {index} adds the local difference including appended messages: {budget:?}"
    );
    assert_eq!(
        budget.estimated_input_tokens,
        reported + local - previous_local,
        "turn {index} is the reported usage plus the local difference: {budget:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_adds_nothing_keeps_the_provider_baseline() {
    let driver = Doubling::new();
    let (agent, session) = session_with(Edit::None, driver.clone(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_always_appends_the_same_message_keeps_the_provider_baseline() {
    let driver = Doubling::new();
    let (agent, session) = session_with(Edit::Same, driver.clone(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    assert_eq!(
        fed.turns[0].estimate(),
        fed.turns[0].local.expect("the first request is recorded"),
        "the first request estimates its whole local value including the appended message"
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    fed.assert_usage_not_ready().await;
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_messages_of_a_request_that_matches_the_configuration_are_counted() {
    let driver = Doubling::new();
    let (agent, session) = session_with(Edit::MatchingTools, driver.clone(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    fed.assert_usage_not_ready().await;
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_appends_different_lengths_counts_each_one() {
    let driver = Doubling::new();
    let (agent, session) = image_session(Edit::Varied, driver.clone(), Images::Count(3)).await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    printed(&fed.turns);
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    let correction = |t: &Turn| t.usage.unwrap() - t.local.unwrap();
    assert!(correction(&fed.turns[2]) > 0.);
    assert!(correction(&fed.turns[2]) < correction(&fed.turns[1]));
    fed.assert_usage_not_ready().await;
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_append_leaves_the_ordinary_baseline_intact() {
    let driver = Doubling::new();
    let (agent, session) = session_with(Edit::Once, driver.clone(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ],
    );
    assert_provider_delta_from(&fed.turns[0], &fed.turns[2], 2);
    assert_eq!(fed.turns[1].estimate(), fed.turns[1].local.unwrap());
    for index in [3, 4] {
        assert_provider_delta(&fed.turns, index);
    }
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recording_id_that_changes_every_request_keeps_the_provider_baseline() {
    let driver = Doubling::new();
    let (agent, session) = session_with(Edit::RequestId, driver.clone(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..4 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_messages_and_a_fixed_extension_are_counted_together() {
    let driver = Doubling::new();
    let (agent, session) =
        session_with(Edit::SameWithExtension, driver.clone(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..4 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_bookkeeping_field_that_changes_keeps_the_ordinary_baseline() {
    let driver = Doubling::new();
    let (agent, session) = session_with(
        Edit::HostField {
            declared: true,
            changing: true,
            append: false,
        },
        driver.clone(),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    let recorded: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelCall(data) => data
                .request
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.extensions.get("hostSequence"))
                .and_then(|value| value.as_str())
                .map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(
        recorded,
        ["call-0", "call-1", "call-2", "call-3", "call-4"],
        "the declared field stays in every recorded request"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_bookkeeping_field_that_changes_keeps_the_appended_baseline() {
    let driver = Doubling::new();
    let (agent, session) = session_with(
        Edit::HostField {
            declared: true,
            changing: true,
            append: true,
        },
        driver.clone(),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    let sources: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        sources,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ]
    );
    for index in 1..fed.turns.len() {
        assert_provider_delta(&fed.turns, index);
    }
    assert_eq!(fed.turns[4].tail.as_deref(), Some("host context"));
    assert_eq!(fed.turns[4].appended, 1);
    fed.assert_usage_not_ready().await;
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undeclared_bookkeeping_field_still_forces_the_local_estimate() {
    let driver = Doubling::new();
    let (agent, session) = session_with(
        Edit::HostField {
            declared: false,
            changing: true,
            append: false,
        },
        driver.clone(),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        fed.feed(text(index)).await;
    }
    for (index, turn) in fed.turns.iter().enumerate() {
        assert_eq!(
            turn.source(),
            BaselineSource::FullEstimate,
            "turn {index} counts locally: {turn:?}"
        );
        assert_eq!(turn.estimate(), turn.local.unwrap());
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bookkeeping_field_present_before_preparation_is_compared_as_before() {
    for (changing, expected) in [
        (true, BaselineSource::FullEstimate),
        (false, BaselineSource::ProviderBaseline),
    ] {
        let builder = session_builder(
            Edit::HostField {
                declared: true,
                changing,
                append: false,
            },
            Arc::new(ProductContextModel),
            100_000,
            8_000,
            None,
            Some(serde_json::from_str(r#"{"hostSequence":"call-0"}"#).unwrap()),
        );
        let (agent, session) = start(builder, Doubling::new()).await;
        let mut fed = Fed::new(session);
        for index in 0..4 {
            fed.feed(text(index)).await;
        }
        assert_eq!(fed.turns[0].source(), BaselineSource::FullEstimate);
        for (index, turn) in fed.turns.iter().enumerate().skip(1) {
            assert_eq!(
                turn.source(),
                expected,
                "turn {index}, changing={changing}: {turn:?}"
            );
        }
        if expected == BaselineSource::ProviderBaseline {
            for index in 1..fed.turns.len() {
                assert_provider_delta(&fed.turns, index);
            }
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_bookkeeping_field_keeps_the_saved_usage_after_restore() {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = || {
        session_builder(
            Edit::HostField {
                declared: true,
                changing: true,
                append: false,
            },
            Arc::new(ProductContextModel),
            100_000,
            8_000,
            Some(store.clone()),
            None,
        )
    };
    let (agent, session) = start(builder(), Doubling::new()).await;
    let id = session.id().to_owned();
    let mut fed = Fed::new(session);
    for index in 0..3 {
        fed.feed(text(index)).await;
    }
    assert_provider_delta(&fed.turns, 2);
    let before = fed.turns[2].usage.expect("the third request reports usage");
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();

    let agent = start_agent(builder(), Doubling::new()).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let mut fed = Fed::new(session);
    let restored = fed.feed(text(3)).await.clone();
    printed(std::slice::from_ref(&restored));
    assert_eq!(restored.ended, Some("completed"), "{restored:?}");
    assert_eq!(
        restored.source(),
        BaselineSource::ProviderBaseline,
        "the saved usage still applies with a changing declared field: {restored:?}"
    );
    assert_eq!(
        restored.budget.as_ref().unwrap().baseline_prompt_tokens,
        Some(before)
    );
    agent.close().await.unwrap();
}

enum Images {
    TextOnly,
    Count(u32),
    Bytes,
}

async fn image_session(
    edit: Edit,
    driver: Arc<dyn ModelDriver>,
    images: Images,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let mut builder = session_builder(
        edit,
        Arc::new(ProductContextModel),
        100_000,
        8_000,
        None,
        None,
    );
    let files = Arc::new(StoredImages::default());
    builder.process_value(Arc::new(SessionFiles::new(files.clone())));
    let (agent, session) = start(builder, driver).await;
    let (max_images, max_request_bytes) = match images {
        Images::TextOnly => (0, 0),
        Images::Count(limit) => (limit, 0),
        Images::Bytes => (0, 4_000_000),
    };
    let stored = if matches!(images, Images::Bytes) {
        &[("history.png", 825_000), ("large.png", 2_250_000)][..]
    } else {
        &[("history.png", 3)][..]
    };
    for &(name, size) in stored {
        files
            .put(
                session.id().into(),
                name.into(),
                vec![1; size],
                CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    let mut model = selection(
        100_000,
        8_000,
        Some(RequestMetadata {
            session_id: Some(session.id().into()),
            ..Default::default()
        }),
    );
    if !matches!(images, Images::TextOnly) {
        let capabilities = &mut model.capability_snapshot.as_mut().unwrap().capabilities;
        capabilities.vision = true;
        capabilities.modalities.push("image".into());
        capabilities.input_limits = Some(ModelInputLimits {
            max_images: std::num::NonZeroU32::new(max_images),
            max_request_bytes: std::num::NonZeroU32::new(max_request_bytes),
        });
    }
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(model),
            ..Default::default()
        })
        .await
        .unwrap();
    (agent, session)
}

#[derive(Default)]
struct RoutedCount {
    sent: std::sync::Mutex<Vec<Vec<String>>>,
    extra_per_image: f64,
}
impl ModelDriver for RoutedCount {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let mut count = local_tokens(&request);
        if !is_summarizer(&request) {
            let parts: Vec<_> = sent_parts(&request)
                .into_iter()
                .filter(|part| part.starts_with("image:") || part.starts_with("img:"))
                .collect();
            count += self.extra_per_image
                * parts
                    .iter()
                    .filter(|part| part.starts_with("image:"))
                    .count() as f64;
            self.sent.lock().unwrap().push(parts);
        }
        Box::pin(async move { Ok(stream("好", usage(count))) })
    }
}

fn history_images(bytes: usize) -> InputMessageData {
    let mut input = InputMessageData::text("x".repeat(bytes), Some(InputMode::Queue));
    let image = ContentBlock::Image {
        source: stored_png("history.png"),
    };
    input
        .user
        .as_mut()
        .unwrap()
        .content
        .extend(std::iter::repeat_n(image, 3));
    input
}

async fn check_replaced_images(images: Images, expected: f64) {
    let text_only = matches!(images, Images::TextOnly);
    let driver = Arc::new(RoutedCount::default());
    let (agent, session) = image_session(Edit::ImagesOnce, driver.clone(), images).await;
    let mut fed = Fed::new(session);
    if text_only {
        fed.feed("x".repeat(128_000)).await;
    } else {
        fed.feed_input(history_images(108_800)).await;
    }
    fed.feed("x".repeat(120_000)).await;
    fed.feed("x".repeat(64_000)).await;
    printed(&fed.turns);
    let sent = driver.sent.lock().unwrap().clone();
    println!("routed: {sent:?}");
    assert!(sent[1][..3].iter().all(|part| part.starts_with("img:")));
    if text_only {
        assert_eq!(sent[1].len(), 3);
    } else {
        assert_eq!(sent[0], ["image:image/png"; 3]);
        assert_eq!(sent[1][3..], ["image:image/png"; 3]);
    }
    let previous = &fed.turns[1];
    let third = &fed.turns[2];
    assert!(previous.local.unwrap() - previous.usage.unwrap() > 4_700.);
    assert_eq!(third.start, Some(CompactionTrigger::Threshold));
    assert_eq!(
        third.budget.as_ref().unwrap().baseline_prompt_tokens,
        fed.turns[0].usage
    );
    assert_eq!(third.result, Some("completed"));
    assert_eq!(third.estimate(), expected);
    let mismatched = previous.usage.unwrap() + third.estimate() - previous.local.unwrap();
    println!("mismatched={mismatched}, corrected={}", third.estimate());
    assert!(mismatched > 0. && mismatched < 76_000.);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_images_sent_as_text_do_not_delay_compaction() {
    check_replaced_images(Images::TextOnly, 79_273.25).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_images_displacing_history_do_not_delay_compaction() {
    check_replaced_images(Images::Count(3), 79_272.5).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_images_with_resolved_history_keep_the_usage() {
    let driver = Arc::new(RoutedCount {
        extra_per_image: 50.,
        ..Default::default()
    });
    let (agent, session) = image_session(Edit::ImagesOnce, driver.clone(), Images::Count(7)).await;
    let mut fed = Fed::new(session);
    fed.feed_input(history_images(2_000)).await;
    fed.feed(text(1)).await;
    fed.feed(text(2)).await;
    assert_eq!(driver.sent.lock().unwrap()[1], ["image:image/png"; 6]);
    assert_provider_delta_from(&fed.turns[0], &fed.turns[2], 2);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_an_append_ignores_a_discount_on_history_images() {
    for edit in [Edit::None, Edit::Same] {
        let (agent, session) =
            image_session(edit, Arc::new(RoutedCount::default()), Images::TextOnly).await;
        let mut fed = Fed::new(session);
        fed.feed_input(history_images(2_000)).await;
        fed.feed(text(1)).await;
        fed.feed(text(2)).await;
        for index in 1..=2 {
            let previous = &fed.turns[index - 1];
            assert!(previous.local.unwrap() - previous.usage.unwrap() > 4_700.);
            if matches!(edit, Edit::None) {
                assert_provider_delta(&fed.turns, index);
            } else {
                assert_eq!(fed.turns[index].source(), BaselineSource::FullEstimate);
                assert_eq!(fed.turns[index].estimate(), fed.turns[index].local.unwrap());
            }
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shrinking_append_keeps_the_earlier_baseline() {
    let (agent, session) =
        image_session(Edit::ImagesOnce, Arc::new(Frugal), Images::Count(3)).await;
    let mut fed = Fed::new(session);
    for index in 0..4 {
        fed.feed(text(index)).await;
    }
    printed(&fed.turns);
    let [first, appended, next, _] = fed.turns.as_slice() else {
        unreachable!()
    };
    assert!(appended.local.unwrap() - first.local.unwrap() >= 4_800.);
    assert_eq!(appended.source(), BaselineSource::FullEstimate);
    assert_eq!(appended.estimate(), appended.local.unwrap());
    let budget = appended.budget.as_ref().unwrap();
    assert_eq!(budget.baseline_prompt_tokens, None);
    assert_eq!(budget.delta_tokens, None);
    assert_eq!(next.ended, Some("completed"));
    assert!(appended.usage.unwrap() + next.local.unwrap() - appended.local.unwrap() <= 0.);
    assert_provider_delta_from(first, next, 2);
    assert_provider_delta(&fed.turns, 3);
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_messages_compact_before_the_provider_window() {
    let driver = Doubling::new();
    let (agent, session) = session_with(Edit::Same, driver.clone(), WINDOW, OUTPUT).await;
    let mut fed = Fed::new(session);
    let mut start = None;
    for index in 0..30 {
        let turn = fed
            .feed(format!(
                "turn-{index} {}",
                "压缩上下文".repeat(100_000 / 15)
            ))
            .await;
        if turn.start.is_some() {
            start = Some(fed.turns.len() - 1);
            break;
        }
        assert_ne!(turn.ended, Some("failed"), "{turn:?}");
    }
    let start = start.expect("the calibrated session compacts");
    assert_eq!(fed.turns[start].source(), BaselineSource::ProviderBaseline);
    assert_eq!(fed.turns[start].start, Some(CompactionTrigger::Threshold));
    assert_eq!(fed.turns[start].result, Some("completed"));
    assert_eq!(
        fed.turns[start].tail.as_deref(),
        Some("host context"),
        "the compacting request ends with the host message"
    );
    assert_eq!(
        fed.turns[start].appended, 1,
        "the compacting request carries exactly one appended message"
    );
    assert!(
        fed.turns[start].estimate() >= THRESHOLD,
        "the trigger is at the shaped threshold: {start}"
    );
    assert!(
        start + 1 < 20,
        "compaction starts before the request that used to be rejected: turn {}",
        start + 1
    );
    let largest = driver.reported().into_iter().fold(0., f64::max);
    assert!(
        largest < WINDOW as f64,
        "every request stayed inside the declared window: {largest}"
    );
    assert!(
        !fed.turns.iter().any(|turn| turn.ended == Some("failed")),
        "no request was rejected"
    );

    fed.feed("after compaction".into()).await;
    fed.feed("after compaction again".into()).await;
    assert_eq!(
        fed.turns[start + 2].source(),
        BaselineSource::ProviderBaseline,
        "the calibration resumes after the compaction"
    );
    println!(
        "compaction at turn {}, estimate {:.0}, largest provider prompt {largest:.0}",
        start + 1,
        fed.turns[start].estimate()
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

async fn declared_bookkeeping_field_compacts_before_rejection(append: bool) {
    let driver = super::overflow::Honest::new(WINDOW as f64);
    let (agent, session) = session_with(
        Edit::HostField {
            declared: true,
            changing: true,
            append,
        },
        driver.clone(),
        WINDOW,
        OUTPUT,
    )
    .await;
    let mut fed = Fed::new(session);
    let mut start = None;
    for index in 0..30 {
        let turn = fed
            .feed(format!(
                "turn-{index} {}",
                "压缩上下文".repeat(100_000 / 15)
            ))
            .await;
        if turn.start.is_some() {
            start = Some(fed.turns.len() - 1);
            break;
        }
        assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    }
    let start = start.expect("the calibrated session compacts");
    assert_eq!(fed.turns[start].source(), BaselineSource::ProviderBaseline);
    assert_eq!(fed.turns[start].start, Some(CompactionTrigger::Threshold));
    assert_eq!(fed.turns[start].result, Some("completed"));
    assert_eq!(
        fed.turns[start].appended,
        usize::from(append),
        "the compacting request carries the host append"
    );
    assert!(
        fed.turns[start].estimate() >= THRESHOLD,
        "the trigger is at the shaped threshold: {start}"
    );
    assert!(
        start + 1 < 20,
        "compaction starts before the request that used to be rejected: turn {}",
        start + 1
    );
    let counts = driver.counts();
    assert!(
        counts.iter().all(|count| *count <= WINDOW as f64),
        "every request stayed inside the provider window: {counts:?}"
    );
    assert!(
        !fed.turns.iter().any(|turn| turn.ended != Some("completed")),
        "no request was rejected"
    );
    fed.feed("after compaction".into()).await;
    fed.feed("after compaction again".into()).await;
    assert_eq!(
        fed.turns[start + 2].source(),
        BaselineSource::ProviderBaseline,
        "the calibration resumes after the compaction"
    );
    printed(&fed.turns);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_bookkeeping_field_compacts_before_rejection_without_appends() {
    declared_bookkeeping_field_compacts_before_rejection(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_bookkeeping_field_compacts_before_rejection_with_appends() {
    declared_bookkeeping_field_compacts_before_rejection(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overflow_recovery_keeps_a_declared_bookkeeping_field_working() {
    const CAP: f64 = 30_000.;
    let driver = super::overflow::Rejecting::new(CAP);
    let (agent, session) = session_with(
        Edit::HostField {
            declared: true,
            changing: true,
            append: false,
        },
        driver.clone(),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for _ in 0..3 {
        assert_eq!(fed.feed("x".repeat(32_000)).await.ended, Some("completed"));
    }
    let accepted: Vec<_> = fed.turns.iter().map(Turn::source).collect();
    assert_eq!(
        accepted,
        [
            BaselineSource::FullEstimate,
            BaselineSource::ProviderBaseline,
            BaselineSource::ProviderBaseline
        ],
        "the accepted turns use the reported usage"
    );
    let before = fed.seen;
    let recovered = fed.feed("x".repeat(32_000)).await;
    assert_eq!(recovered.ended, Some("completed"), "{recovered:?}");
    assert_eq!(
        recovered.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted)
    );
    assert_eq!(recovered.result, Some("completed"));
    let next = fed.feed("next".into()).await;
    assert_eq!(next.start, None, "{next:?}");
    assert_eq!(next.ended, Some("completed"), "{next:?}");
    fed.feed("another".into()).await;
    assert_eq!(fed.turns[3].source(), BaselineSource::ProviderBaseline);
    assert_eq!(fed.turns[4].source(), BaselineSource::FullEstimate);
    assert_provider_delta(&fed.turns, 5);
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    let calls: Vec<_> = events[before..]
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls.len(),
        4,
        "rejected attempt, its retry and two more turns"
    );
    let counts = driver.counts();
    assert_eq!(
        counts.len(),
        7,
        "three accepted turns, the rejection, its retry and two more turns"
    );
    assert!(
        counts[3] > CAP,
        "the fourth request outgrows the provider window: {counts:?}"
    );
    assert!(
        counts[4] <= CAP,
        "the retry fits the provider window: {counts:?}"
    );
    let sequence: Vec<_> = calls
        .iter()
        .map(|request| {
            request
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.extensions.get("hostSequence"))
                .and_then(|value| value.as_str())
                .unwrap_or_else(|| panic!("a recorded request keeps its declared field"))
                .trim_start_matches("call-")
                .parse::<usize>()
                .unwrap()
        })
        .collect();
    assert!(
        sequence.windows(2).all(|pair| pair[0] < pair[1]),
        "every re-prepared request carries its own value: {sequence:?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declared_bookkeeping_field_survives_a_manual_compaction() {
    let driver = Doubling::new();
    let (agent, session) = session_with(
        Edit::HostField {
            declared: true,
            changing: true,
            append: false,
        },
        driver.clone(),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for index in 0..3 {
        fed.feed_input(transcript_input(text(index))).await;
    }
    assert_provider_delta(&fed.turns, 2);
    let command = fed
        .session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(&fed.session, "main", ..).await.unwrap();
            if let Some(data) = events.iter().find_map(|event| match &event.kind {
                EventKind::ContextCompaction(data) if data.command == Some(command) => Some(data),
                _ => None,
            }) {
                break data.outcome.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(outcome, ContextCompactionResult::Completed { .. }),
        "the manual compaction completes: {outcome:?}"
    );
    fed.feed(text(3)).await;
    fed.feed(text(4)).await;
    assert_provider_delta(&fed.turns, 4);
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    let recorded: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelCall(data) => data
                .request
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.extensions.get("hostSequence"))
                .and_then(|value| value.as_str())
                .map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(
        recorded,
        ["call-0", "call-1", "call-2", "call-3", "call-4"],
        "the requests after the manual compaction keep their declared field"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_with_another_counter_algorithm_still_sends_and_recovers() {
    let driver = Doubling::new();
    let metadata: RequestMetadata =
        serde_json::from_value(serde_json::json!({"route": "a"})).unwrap();
    let builder = session_builder(
        Edit::Route(&["b", "b", "a", "a"]),
        Arc::new(Routing),
        100_000,
        8_000,
        None,
        Some(metadata),
    );
    let (agent, session) = start(builder, driver).await;
    let mut fed = Fed::new_with(session, algorithm_tokens);
    for index in 0..4 {
        fed.feed(format!("turn-{index}")).await;
    }
    printed(&fed.turns);
    for turn in &fed.turns {
        assert_eq!(
            turn.ended,
            Some("completed"),
            "a request with another counter still reaches the provider: {turn:?}"
        );
    }
    for index in [0, 2] {
        assert_eq!(fed.turns[index].source(), BaselineSource::FullEstimate);
        assert_eq!(fed.turns[index].estimate(), fed.turns[index].local.unwrap());
    }
    assert_provider_delta(&fed.turns, 1);
    assert_provider_delta(&fed.turns, 3);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_counter_replaces_the_single_appended_sample() {
    let driver = Arc::new(Corrections {
        next: AtomicUsize::new(0),
        amounts: [10_000.; 3],
    });
    let metadata: RequestMetadata =
        serde_json::from_value(serde_json::json!({"route": "a"})).unwrap();
    let builder = session_builder(
        Edit::Route(&["a", "b", "a"]),
        Arc::new(Routing),
        100_000,
        8_000,
        None,
        Some(metadata),
    );
    let (agent, session) = start(builder, driver).await;
    let mut fed = Fed::new_with(session, algorithm_tokens);
    for index in 0..3 {
        fed.feed(text(index)).await;
    }
    printed(&fed.turns);
    assert_eq!(fed.turns[0].source(), BaselineSource::FullEstimate);
    assert_eq!(fed.turns[1].ended, Some("completed"));
    assert_eq!(
        fed.turns[1].source(),
        BaselineSource::FullEstimate,
        "the request counted by another algorithm uses its own local estimate"
    );
    let budget = fed.turns[2]
        .budget
        .as_ref()
        .expect("the third request reports a budget");
    assert!(fed.turns[0].usage.unwrap() > fed.turns[0].local.unwrap());
    assert!(fed.turns[1].usage.unwrap() > fed.turns[1].local.unwrap());
    assert_eq!(budget.baseline_source, BaselineSource::FullEstimate);
    assert_eq!(budget.baseline_prompt_tokens, None);
    assert_eq!(budget.delta_tokens, None);
    assert_eq!(budget.estimated_input_tokens, fed.turns[2].local.unwrap());
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restored_fixed_recording_id_uses_the_saved_provider_usage() {
    let driver = Doubling::new();
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let metadata: RequestMetadata =
        serde_json::from_value(serde_json::json!({"requestId": "fixed-call"})).unwrap();
    let builder = session_builder(
        Edit::None,
        Arc::new(ProductContextModel),
        100_000,
        8_000,
        Some(store.clone()),
        Some(metadata.clone()),
    );
    let (agent, session) = start(builder, driver.clone()).await;
    let id = session.id().to_owned();
    let mut fed = Fed::new(session);
    for index in 0..3 {
        fed.feed(text(index)).await;
    }
    printed(&fed.turns);
    assert_eq!(fed.turns[0].source(), BaselineSource::FullEstimate);
    assert_provider_delta(&fed.turns, 1);
    assert_provider_delta(&fed.turns, 2);
    let before = fed.turns[2].usage.expect("the third request reports usage");
    assert_eq!(
        fed.usage().await.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();

    let builder = session_builder(
        Edit::None,
        Arc::new(ProductContextModel),
        100_000,
        8_000,
        Some(store),
        Some(metadata),
    );
    let agent = start_agent(builder, driver).await;
    let session = agent
        .restore_session(id, RestoreSessionOptions::default())
        .await
        .unwrap();
    let mut fed = Fed::new(session);
    let restored = fed.feed("restored".into()).await.clone();
    printed(std::slice::from_ref(&restored));
    assert_eq!(restored.ended, Some("completed"), "{restored:?}");
    assert_eq!(
        restored.source(),
        BaselineSource::ProviderBaseline,
        "a fixed recording id in the configuration keeps the saved baseline after restore: {restored:?}"
    );
    let budget = restored
        .budget
        .as_ref()
        .expect("the restored request reports a budget");
    assert_eq!(
        budget.baseline_prompt_tokens,
        Some(before),
        "the reported usage from before the restore is still the baseline"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_after_a_mismatched_counter_initializes_on_the_first_matching_request() {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = |route| {
        session_builder(
            Edit::Route(route),
            Arc::new(Routing),
            100_000,
            8_000,
            Some(store.clone()),
            Some(serde_json::from_value(serde_json::json!({"route": "a"})).unwrap()),
        )
    };
    let (agent, session) = start(builder(&["b"]), Doubling::new()).await;
    let id = session.id().to_owned();
    let mut fed = Fed::new_with(session, algorithm_tokens);
    assert_eq!(fed.feed(text(0)).await.ended, Some("completed"));
    agent.close().await.unwrap();

    let agent = start_agent(builder(&["a"]), Doubling::new()).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let mut fed = Fed::new_with(session, algorithm_tokens);
    assert_eq!(
        fed.feed(text(1)).await.source(),
        BaselineSource::FullEstimate
    );
    fed.feed(text(2)).await;
    assert_provider_delta(&fed.turns, 1);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reordering_ordinary_extensions_cannot_force_recovery() {
    let builder = session_builder(
        Edit::Reordered,
        Arc::new(ProductContextModel),
        10_000,
        2_000,
        None,
        Some(serde_json::from_str(r#"{"a":1,"b":2}"#).unwrap()),
    );
    let driver = Arc::new(Corrections {
        next: AtomicUsize::new(0),
        amounts: [4_130., 0., 0.],
    });
    let (agent, session) = start(builder, driver).await;
    let mut fed = Fed::new(session);
    for _ in 0..3 {
        fed.feed("aa".into()).await;
    }
    printed(&fed.turns);
    assert_eq!(fed.turns[0].usage, Some(7_994.));
    for (turn, estimate) in fed.turns.iter().zip([3_864., 3_878.5, 3_893.]) {
        assert_eq!(turn.estimate(), estimate);
        assert_eq!(turn.source(), BaselineSource::FullEstimate);
        assert_eq!(turn.start, None);
        assert_eq!(turn.ended, Some("completed"));
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_provider_search_discards_the_appended_baseline() {
    let driver = Arc::new(Corrections {
        next: AtomicUsize::new(0),
        amounts: [1_000., 100., 0.],
    });
    let (agent, session) = session_with(Edit::Same, driver, 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    let mut input = InputMessageData::text("a".repeat(160_000), Some(InputMode::Queue));
    input.web_search = Some(true);
    let first = fed.feed_input(input).await;
    assert_eq!(first.usage, Some(first.local.unwrap() + 1_000.));
    let second = fed.feed("b".repeat(136_000)).await;
    assert_eq!(second.estimate(), 75_269.25);
    assert_eq!(second.source(), BaselineSource::FullEstimate);
    assert_eq!(second.start, None);
    assert_eq!(second.ended, Some("completed"));
    fed.feed("again".into()).await;
    assert_provider_delta(&fed.turns, 2);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sampled_recording_preserves_the_baseline_across_extension_reordering() {
    for metadata in [
        Some(serde_json::from_str(r#"{"project":{"name":"p","id":7},"mode":"mode"}"#).unwrap()),
        Some(
            serde_json::from_str(
                r#"{"requestId":"fixed","project":{"name":"p","id":7},"mode":"mode"}"#,
            )
            .unwrap(),
        ),
    ] {
        let builder = session_builder(
            Edit::SampledRecording,
            Arc::new(ProductContextModel),
            100_000,
            8_000,
            None,
            metadata,
        );
        let (agent, session) = start(builder, Doubling::new()).await;
        let mut fed = Fed::new(session);
        for index in 0..5 {
            fed.feed(text(index)).await;
        }
        assert_provider_delta(&fed.turns, 1);
        for turn in &fed.turns[2..4] {
            assert_eq!(turn.source(), BaselineSource::FullEstimate);
            assert_eq!(turn.estimate(), turn.local.unwrap());
        }
        assert_provider_delta_from(&fed.turns[1], &fed.turns[4], 4);
        agent.close().await.unwrap();
    }
}

async fn fork(session: &Session, parent: &str, cut: u64) -> String {
    use dim_agent_capabilities::timeline_tree::SessionTreeExt;
    let child = session
        .branch(
            parent.into(),
            cut,
            BranchOptions {
                prompt: "child".into(),
                source: BranchSource::Host {
                    operation_id: format!("fork-{parent}"),
                },
                title: None,
            },
        )
        .await
        .unwrap();
    session.idle(&child).await.unwrap();
    child
}

async fn configure_branch(session: &Session, branch: &str) {
    use dim_agent_capabilities::prompt::{Prompt, PromptConfigure};
    session
        .line(branch)
        .unwrap()
        .service::<Prompt>()
        .unwrap()
        .configure(PromptConfigure {
            model: Some(selection(100_000, 8_000, None)),
            ..Default::default()
        })
        .await
        .unwrap();
}

async fn branch_usage(session: &Session, branch: &str, expected: BaselineSource) -> f64 {
    let usage = session
        .line(branch)
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(usage.baseline_source, expected);
    usage.estimated_input_tokens
}

async fn branch_turn(session: &Session, branch: &str, index: usize) -> Turn {
    let through = session.sequence(branch).unwrap();
    session
        .submit(text(index), InputMode::Queue, branch)
        .await
        .unwrap();
    session.idle(branch).await.unwrap();
    let events = dim_agent_runtime::testing::branch_events(session, branch, through + 1..)
        .await
        .unwrap();
    let turn = Turn::from_with(&events, local_tokens);
    assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    turn
}

async fn restored_child(edit: Edit, cut_at_zero: bool) {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = || {
        session_builder(
            edit,
            Arc::new(ProductContextModel),
            100_000,
            8_000,
            Some(store.clone()),
            None,
        )
    };
    let (agent, session) = start(builder(), Doubling::new()).await;
    let id = session.id().to_owned();
    let cut = if cut_at_zero {
        0
    } else {
        session.sequence("main").unwrap()
    };
    branch_turn(&session, "main", 0).await;
    let child = fork(&session, "main", cut).await;
    let opening = dim_agent_runtime::testing::branch_events(&session, &child, ..)
        .await
        .unwrap();
    configure_branch(&session, &child).await;
    let first = branch_turn(&session, &child, 1).await;
    let second = branch_turn(&session, &child, 2).await;
    assert_provider_delta_from(&first, &second, 1);
    if matches!(edit, Edit::Same) {
        let opening = Turn::from_with(&opening, local_tokens);
        assert_eq!(opening.source(), BaselineSource::FullEstimate);
        assert_eq!(opening.estimate(), opening.local.unwrap());
        assert_provider_delta_from(&opening, &first, 1);
        agent.close().await.unwrap();
        let agent = start_agent(builder(), Doubling::new()).await;
        let session = agent.restore_session(id, Default::default()).await.unwrap();
        let third = branch_turn(&session, &child, 3).await;
        assert_eq!(third.source(), BaselineSource::FullEstimate);
        assert_eq!(third.estimate(), third.local.unwrap());
        let fourth = branch_turn(&session, &child, 4).await;
        assert_provider_delta_from(&third, &fourth, 3);
        agent.close().await.unwrap();
        return;
    }
    let idle_source = BaselineSource::ProviderBaseline;
    let before = branch_usage(&session, &child, idle_source).await;
    let events = dim_agent_runtime::testing::branch_events(&session, &child, ..)
        .await
        .unwrap();
    let initial = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::Extension(data) if data.key() == "context-usage/recovered" => {
                Some(data.data())
            }
            _ => None,
        })
        .expect("the child saves its initial history");
    assert_eq!(
        initial["current"]["totals"]["last_entry"]["at"]["branch"],
        initial["initialized"]["branch"]
    );
    agent.close().await.unwrap();

    let agent = start_agent(builder(), Doubling::new()).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    assert_eq!(branch_usage(&session, &child, idle_source).await, before);
    let third = branch_turn(&session, &child, 3).await;
    assert_provider_delta_from(&second, &third, 2);
    if cut_at_zero {
        let descendant = fork(&session, &child, session.sequence(&child).unwrap()).await;
        branch_turn(&session, &descendant, 4).await;
        branch_usage(&session, &descendant, idle_source).await;
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zero_cut_child_restores_usage_and_continues() {
    restored_child(Edit::None, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zero_cut_child_with_appends_restores_usage_and_continues() {
    restored_child(Edit::Same, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_positive_cut_child_with_appends_restores_usage_and_continues() {
    restored_child(Edit::Same, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_child_branch_with_a_declared_bookkeeping_field_restores_usage_and_continues() {
    restored_child(
        Edit::HostField {
            declared: true,
            changing: true,
            append: false,
        },
        false,
    )
    .await;
}

struct Metered;
impl ModelDriver for Metered {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let mut count = local_tokens(&request) + 100.;
        for message in &request.messages {
            if let MessageContent::Text(text) = &message.content {
                if text.starts_with('z') {
                    count -= serde_json::to_vec(message).unwrap().len() as f64 / 4. * 0.75;
                }
                if text.starts_with('x') {
                    count -= text.len() as f64 / 20.;
                }
                if text.starts_with('y') {
                    count += text.len() as f64 / 12.;
                }
            }
        }
        Box::pin(async move { Ok(stream("好", usage(count.round()))) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_id_keeps_both_directions_of_ordinary_usage_correction() {
    for edit in [Edit::None, Edit::RequestId, Edit::RecordWithFirstAppend] {
        let (agent, session) = session_with(edit, Arc::new(Metered), 100_000, 8_000).await;
        let mut fed = Fed::new(session);
        fed.feed("a".repeat(128_000)).await;
        fed.feed("x".repeat(120_000)).await;
        fed.feed("y".repeat(64_000)).await;
        printed(&fed.turns);
        assert!(fed.turns[0].usage.unwrap() > fed.turns[0].local.unwrap());
        assert!(fed.turns[1].usage.unwrap() < fed.turns[1].local.unwrap());
        if matches!(edit, Edit::RecordWithFirstAppend) {
            assert!(fed.turns[2].estimate() >= 73_373.);
        } else {
            assert_eq!(
                fed.turns.iter().map(Turn::estimate).collect::<Vec<_>>(),
                [33_245.25, 63_359., 73_373.]
            );
            assert_provider_delta(&fed.turns, 1);
            assert_provider_delta(&fed.turns, 2);
        }
        assert_eq!(fed.turns[2].start, None);
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discounted_text_does_not_delay_compaction_after_the_append_disappears() {
    let (agent, session) = session_with(Edit::LargeOnce, Arc::new(Metered), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for bytes in [128_000, 120_000, 64_000] {
        fed.feed("a".repeat(bytes)).await;
    }
    printed(&fed.turns);
    assert!(fed.turns[1].usage.unwrap() < fed.turns[1].local.unwrap());
    assert_eq!(fed.turns[2].estimate(), 79_373.);
    assert_eq!(fed.turns[2].result, Some("completed"));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_append_with_different_extensions_preserves_a_positive_correction() {
    let (agent, session) = session_with(Edit::ExtensionOnce, Doubling::new(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for bytes in [100_000, 40_000, 80_000] {
        fed.feed("a".repeat(bytes)).await;
    }
    printed(&fed.turns);
    let [first, second, third] = fed.turns.as_slice() else {
        unreachable!()
    };
    assert_eq!(second.source(), BaselineSource::FullEstimate);
    assert!(
        second.usage.unwrap() - second.local.unwrap() > first.usage.unwrap() - first.local.unwrap()
    );
    assert_eq!(
        third.budget.as_ref().unwrap().baseline_prompt_tokens,
        first.usage
    );
    assert_eq!(third.estimate(), 82_749.);
    assert_eq!(third.result, Some("completed"));
    agent.close().await.unwrap();
}

struct ImageTools {
    large: bool,
}
impl ToolDriver for ImageTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        MockTools.definitions()
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        let result = if call.id == "call-0" {
            let mut result = ToolResult::text("");
            let (name, n) = if self.large {
                ("large.png", 1)
            } else {
                ("history.png", 3)
            };
            result.content = ToolContent::Blocks(vec![
                ToolContentBlock::Image {
                    source: stored_png(name)
                };
                n
            ]);
            result
        } else {
            ToolResult::text("x".repeat(152_000))
        };
        Box::pin(async move { Ok(result) })
    }
}

struct ImageCalls {
    calls: AtomicUsize,
    tools: usize,
}
impl ModelDriver for ImageCalls {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let count = local_tokens(&request);
        if is_summarizer(&request) {
            return Box::pin(async { Ok(stream("summary", usage(200.))) });
        }
        let index = self.calls.fetch_add(1, Ordering::SeqCst);
        if index >= self.tools {
            return Box::pin(async move { Ok(stream("好", usage(count))) });
        }
        let call = ToolCall {
            id: format!("call-{index}"),
            name: "echo".into(),
            input: JsonObject::from_iter([("text".into(), "ok".into())]),
        };
        let chunks = vec![
            Ok(ModelChunk::MessageStart {
                message_id: "reply".into(),
            }),
            Ok(ModelChunk::ToolStart {
                id: call.id.clone(),
                name: call.name.clone(),
            }),
            Ok(ModelChunk::ToolUse(call)),
            Ok(ModelChunk::Usage(usage(count))),
            Ok(ModelChunk::MessageStop {
                message_id: "reply".into(),
                reason: ModelStopReason::ToolUse,
            }),
        ];
        Box::pin(async move { Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream) })
    }
}

async fn byte_limit(edit: Edit, expected: f64) {
    let missing = matches!(edit, Edit::MissingTurnInput);
    let driver = Arc::new(ImageCalls {
        calls: AtomicUsize::new(0),
        tools: if missing { 2 } else { 1 },
    });
    let (agent, session) = image_session(edit, driver, Images::Bytes).await;
    let mut fed = Fed::new(session);
    if missing {
        fed.feed_input(history_images(128_000)).await;
    } else {
        let mut input = InputMessageData::text("x".repeat(128_000), Some(InputMode::Queue));
        input
            .user
            .as_mut()
            .unwrap()
            .content
            .push(ContentBlock::Image {
                source: stored_png("large.png"),
            });
        fed.feed_input(input).await;
        fed.feed("x".repeat(154_000)).await;
    }
    printed(&fed.turns);
    let last = fed.turns.last().unwrap();
    println!("expected={expected} estimate={}", last.estimate());
    assert_eq!(last.estimate(), expected);
    assert_eq!(
        last.start,
        (expected >= 76_000.).then_some(CompactionTrigger::Threshold)
    );
    assert_eq!(last.result, (expected >= 76_000.).then_some("completed"));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_appended_every_time_keeps_the_local_floor_when_image_priority_changes() {
    byte_limit(Edit::Same, 78_185.75).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_appended_after_a_tool_does_not_lower_the_next_estimate() {
    byte_limit(Edit::Once, 78_175.75).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_first_append_cannot_reuse_a_negative_correction() {
    byte_limit(Edit::Third, 78_185.75).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_turn_input_does_not_delay_compaction_after_an_append() {
    byte_limit(Edit::MissingTurnInput, 77_693.5).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_appends_image_priority_keeps_the_ordinary_correction() {
    byte_limit(Edit::None, 73_409.5).await;
}

struct RevisedUsage;
impl ModelDriver for RevisedUsage {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let count = local_tokens(&request);
        Box::pin(async move {
            Ok(Box::pin(
                stream("好", usage(count + 500.)).chain(futures_util::stream::iter([
                    Ok(ModelChunk::Usage(usage(count + 2_000.))),
                    Ok(ModelChunk::Usage(usage(count + 100.))),
                ])),
            ) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_latest_report_for_the_same_call_wins() {
    for edit in [Edit::None, Edit::Same] {
        let (agent, session) = session_with(edit, Arc::new(RevisedUsage), 100_000, 8_000).await;
        let mut fed = Fed::new(session);
        fed.feed(text(0)).await;
        fed.feed(text(1)).await;
        printed(&fed.turns);
        assert_eq!(fed.turns[0].usage, Some(fed.turns[0].local.unwrap() + 100.));
        assert_eq!(fed.turns[1].estimate(), fed.turns[1].local.unwrap() + 100.);
        agent.close().await.unwrap();
    }
}

struct LimitedProvider;
impl ModelDriver for LimitedProvider {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let count = local_tokens(&request);
        Box::pin(async move {
            if is_summarizer(&request) {
                return Ok(stream("summary", usage(count)));
            }
            if count > 36_000. {
                return Err(HostError::Failed {
                    message: "Context too long".into(),
                    kind: HostErrorKind::Http {
                        status: Some(400),
                        code: None,
                    },
                    model: Some(Box::new(ModelFailureFacts {
                        kind: ModelFailureKind::ContextTooLong,
                        http_rejection: true,
                        ..ModelFailureFacts::unknown(None)
                    })),
                    budget: None,
                    presentation: None,
                });
            }
            Ok(stream("好", usage(count + 2_000.)))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overflow_recovery_counts_the_append_and_resends_it_once() {
    let (agent, session) = session_with(
        Edit::LargeEveryTime,
        Arc::new(LimitedProvider),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for _ in 0..3 {
        assert_eq!(fed.feed("x".repeat(32_000)).await.ended, Some("completed"));
    }
    let before = fed.seen;
    let recovered = fed.feed("x".repeat(32_000)).await;
    assert_eq!(recovered.ended, Some("completed"), "{recovered:?}");
    assert_eq!(
        recovered.start,
        Some(CompactionTrigger::ProviderOutputBudgetExhausted)
    );
    assert_eq!(recovered.result, Some("completed"));
    let events = chain_events(&fed.session, "main", ..).await.unwrap();
    let mut calls = Vec::new();
    let mut budgets = Vec::new();
    let mut compactions = Vec::new();
    for event in &events[before..] {
        match &event.kind {
            EventKind::ModelCall(call) => calls.push(&call.request),
            EventKind::ContextBudget(budget) => budgets.push(budget),
            EventKind::ContextCompaction(data) => compactions.push(&data.outcome),
            _ => {}
        }
    }
    assert_eq!(calls.len(), 2);
    let suffix = Message::text(Role::User, "z".repeat(24_000));
    for request in &calls {
        assert!(
            request
                .messages
                .last()
                .is_some_and(|m| m.as_ref() == &suffix)
        );
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|m| m.as_ref() == &suffix)
                .count(),
            1
        );
    }
    let rejected = local_tokens(calls[0]);
    let resent = local_tokens(calls[1]);
    assert!(rejected > 36_000. && resent <= 36_000.);
    assert_eq!(budgets.len(), 2);
    for budget in budgets {
        assert_eq!(budget.baseline_source, BaselineSource::ProviderBaseline);
        assert_eq!(budget.baseline_prompt_tokens, fed.turns[2].usage);
        assert_eq!(budget.estimated_input_tokens, rejected + 2_000.);
    }
    let [ContextCompactionResult::Completed { diagnostics, .. }] = compactions.as_slice() else {
        panic!("expected exactly one completed compaction");
    };
    let target = diagnostics.strategy.details["targetTokens"]
        .as_f64()
        .unwrap();
    assert_eq!(target, (rejected / 1_000.).floor() * 100.);
    assert_eq!(diagnostics.estimated_output_tokens, Some(resent));
    println!("rejected={rejected}, target={target}, resent={resent}");
    let next = fed.feed("next".into()).await;
    assert_eq!(next.start, None);
    assert_eq!(next.source(), BaselineSource::FullEstimate);
    assert_eq!(next.estimate(), next.local.unwrap());
    printed(&fed.turns);
    agent.close().await.unwrap();
}

struct InterleavedUsage {
    calls: AtomicUsize,
    prompt: std::sync::Mutex<Option<Arc<dim_agent_capabilities::prompt::Prompt>>>,
    reports: [f64; 2],
}

impl ModelDriver for InterleavedUsage {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if is_summarizer(&request) || self.calls.fetch_add(1, Ordering::SeqCst) != 1 {
            return Box::pin(
                async move { Ok(stream("好", usage(local_tokens(&request) + 1_000.))) },
            );
        }
        let prompt = self.prompt.lock().unwrap().take();
        let [first, last] = self.reports;
        Box::pin(async move {
            let revision = futures_util::stream::once(async move {
                if let Some(prompt) = prompt {
                    let metadata = RequestMetadata {
                        trace_id: Some("updated".into()),
                        ..Default::default()
                    };
                    let outcome = prompt
                        .configure(dim_agent_capabilities::prompt::PromptConfigure {
                            model: Some(selection(100_000, 8_000, Some(metadata))),
                            ..Default::default()
                        })
                        .await
                        .unwrap();
                    assert_eq!(outcome, ConfigureOutcome::Adopted);
                }
                Ok(ModelChunk::Usage(usage(last)))
            });
            Ok(Box::pin(stream("好", usage(first)).chain(revision)) as ModelStream)
        })
    }
}

enum TraceChange {
    None,
    Update,
    UpdateThenRestore,
}

async fn revised_estimate(edit: Edit, change: TraceChange, reports: [f64; 2], bytes: usize) -> f64 {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = || {
        session_builder(
            edit,
            Arc::new(ProductContextModel),
            100_000,
            8_000,
            Some(store.clone()),
            None,
        )
    };
    let driver = Arc::new(InterleavedUsage {
        calls: AtomicUsize::new(0),
        prompt: Default::default(),
        reports,
    });
    let (mut agent, session) = start(builder(), driver.clone()).await;
    if !matches!(change, TraceChange::None) {
        *driver.prompt.lock().unwrap() = Some(session.line("main").unwrap().service().unwrap());
    }
    let mut fed = Fed::new(session);
    fed.feed("a".repeat(128_000)).await;
    let second = fed.feed("a".repeat(120_000)).await;
    assert_eq!(second.usage, Some(reports[1]));
    if matches!(change, TraceChange::UpdateThenRestore) {
        let id = fed.session.id().to_owned();
        assert_eq!(
            fed.usage().await.baseline_source,
            BaselineSource::ProviderBaseline
        );
        agent.close().await.unwrap();
        agent = start_agent(builder(), driver).await;
        fed.session = agent
            .restore_session(id, RestoreSessionOptions::default())
            .await
            .unwrap();
    }
    fed.feed("a".repeat(bytes)).await;
    printed(&fed.turns);
    agent.close().await.unwrap();
    let third = &fed.turns[2];
    println!("third estimate={}", third.estimate());
    assert_eq!(third.result, Some("completed"));
    assert_eq!(
        third.budget.as_ref().unwrap().baseline_prompt_tokens,
        if matches!(edit, Edit::None) {
            Some(reports[1])
        } else {
            fed.turns[0].usage
        }
    );
    third.estimate()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interleaved_trace_update_keeps_the_ordinary_baseline() {
    let reports = [71_266.25, 64_766.25];
    let control = revised_estimate(Edit::LargeOnce, TraceChange::None, reports, 64_000).await;
    let updated = revised_estimate(Edit::LargeOnce, TraceChange::Update, reports, 64_000).await;
    assert_eq!(updated, control);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interleaved_trace_update_preserves_the_ordinary_correction() {
    let reports = [71_266., 69_366.];
    let control = revised_estimate(Edit::LargeOnce, TraceChange::None, reports, 48_000).await;
    let updated = revised_estimate(Edit::LargeOnce, TraceChange::Update, reports, 48_000).await;
    assert_eq!(updated, control);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interleaved_trace_update_preserves_the_ordinary_sample_after_restore() {
    let restored = revised_estimate(
        Edit::LargeOnce,
        TraceChange::UpdateThenRestore,
        [71_266.25, 64_766.25],
        64_000,
    )
    .await;
    assert_eq!(restored, 80_273.25);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interleaved_trace_update_uses_the_last_report_without_an_append() {
    revised_estimate(
        Edit::None,
        TraceChange::Update,
        [71_266.25, 64_766.25],
        64_000,
    )
    .await;
}

const PROMPT_SWITCH: Edit = Edit::System {
    first: "A",
    append: true,
};
const FIXED_PROMPT: Edit = Edit::System {
    first: "B",
    append: true,
};

async fn changed_settings_turns(edit: Edit, restore: Option<Edit>) -> Vec<Turn> {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = |edit| {
        session_builder(
            edit,
            Arc::new(ProductContextModel),
            100_000,
            8_000,
            Some(store.clone()),
            None,
        )
    };
    let driver = Doubling::new();
    let (mut agent, session) = start(builder(edit), driver.clone()).await;
    let mut fed = Fed::new(session);
    fed.feed("a".repeat(40_000)).await;
    fed.feed("a".repeat(80_000)).await;
    if let Some(restored_edit) = restore {
        let id = fed.session.id().to_owned();
        agent.close().await.unwrap();
        agent = start_agent(builder(restored_edit), driver.clone()).await;
        fed.session = agent
            .restore_session(id, RestoreSessionOptions::default())
            .await
            .unwrap();
    }
    fed.feed("a".repeat(80_000)).await;
    if restore.is_some() {
        fed.feed("go".into()).await;
    }
    agent.close().await.unwrap();
    printed(&fed.turns);
    let requests = driver.reported();
    println!(
        "estimates={:?} sent={requests:?}",
        fed.turns.iter().map(Turn::estimate).collect::<Vec<_>>()
    );
    if restore.is_some() {
        assert_eq!(requests.len(), 4);
        return fed.turns;
    }
    assert_eq!(requests.len(), 3);
    assert!(
        requests.iter().all(|count| *count < 100_000.),
        "{requests:?}"
    );
    assert_eq!(fed.turns[2].result, Some("completed"));
    assert_eq!(fed.turns[2].ended, Some("completed"));
    fed.turns
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_keep_usage_after_a_system_prompt_switch() {
    let control = changed_settings_turns(FIXED_PROMPT, None).await;
    let changed = changed_settings_turns(PROMPT_SWITCH, None).await;
    assert_eq!(changed[2].estimate(), control[2].estimate());
    assert_eq!(changed[2].estimate(), 80_450.5);
    assert_eq!(changed[1].source(), BaselineSource::FullEstimate);
    assert_eq!(
        changed[2].budget.as_ref().unwrap().baseline_prompt_tokens,
        changed[1].usage
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_with_a_smaller_correction_preserve_the_original_baseline() {
    for (edit, correction, baseline) in [(Edit::None, 26_000., 1), (Edit::ExtensionOnce, 1_000., 0)]
    {
        let turns = budget_turns(
            edit,
            100_000,
            [26_000., correction, 26_000.],
            [100_000, 40_000, 80_000].map(|bytes| "a".repeat(bytes)),
        )
        .await;
        if matches!(edit, Edit::ExtensionOnce) {
            assert_eq!(turns[1].source(), BaselineSource::FullEstimate);
        }
        assert_eq!(
            turns[1].usage.unwrap() - turns[1].local.unwrap(),
            correction
        );
        assert_eq!(
            turns[2].budget.as_ref().unwrap().baseline_prompt_tokens,
            turns[baseline].usage
        );
        assert_eq!(turns[2].estimate(), 82_273.25);
        assert_eq!(turns[2].result, Some("completed"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_without_appends_keep_ordinary_estimates() {
    let turns = changed_settings_turns(
        Edit::System {
            first: "A",
            append: false,
        },
        None,
    )
    .await;
    assert_eq!(
        turns
            .iter()
            .map(|t| (t.estimate(), t.source()))
            .collect::<Vec<_>>(),
        [
            (10_070., BaselineSource::FullEstimate),
            (30_084., BaselineSource::FullEstimate),
            (80_430., BaselineSource::ProviderBaseline),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_keep_usage_across_extension_values() {
    let turns = changed_settings_turns(Edit::Route(&["a", "b", "b"]), None).await;
    assert_eq!(turns[2].estimate(), 82_807.);
    assert_eq!(turns[1].source(), BaselineSource::FullEstimate);
    assert_eq!(
        turns[2].budget.as_ref().unwrap().baseline_prompt_tokens,
        turns[1].usage
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_restart_with_a_local_count_after_restore() {
    let turns = changed_settings_turns(PROMPT_SWITCH, Some(FIXED_PROMPT)).await;
    assert_eq!(turns[2].estimate(), 50_108.);
    assert_eq!(turns[2].source(), BaselineSource::FullEstimate);
    assert_eq!(turns[2].start, None);
    assert_eq!(turns[2].usage, Some(100_482.));
    assert_eq!(turns[3].source(), BaselineSource::ProviderBaseline);
    assert_eq!(
        turns[3].budget.as_ref().unwrap().baseline_prompt_tokens,
        turns[2].usage
    );
    assert_eq!(turns[3].estimate(), 100_496.5);
    assert_eq!(turns[3].result, Some("completed"));
    assert_eq!(turns[3].usage, Some(46_727.5));
}

struct Corrections {
    next: AtomicUsize,
    amounts: [f64; 3],
}
impl ModelDriver for Corrections {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let count = local_tokens(&request);
        if is_summarizer(&request) {
            return Box::pin(async move { Ok(stream("summary", usage(count))) });
        }
        let amount = self.amounts[self.next.fetch_add(1, Ordering::SeqCst)];
        Box::pin(async move { Ok(stream("好", usage(count + amount))) })
    }
}

async fn budget_turns(edit: Edit, window: u64, amounts: [f64; 3], input: [String; 3]) -> Vec<Turn> {
    budget_inputs(
        edit,
        window,
        amounts,
        input.map(|text| InputMessageData::text(text, Some(InputMode::Queue))),
    )
    .await
}

async fn budget_inputs(
    edit: Edit,
    window: u64,
    amounts: [f64; 3],
    input: [InputMessageData; 3],
) -> Vec<Turn> {
    let driver = Arc::new(Corrections {
        next: AtomicUsize::new(0),
        amounts,
    });
    let (agent, session) = session_with(
        edit,
        driver.clone(),
        window,
        if window == 10_000 { 2_000 } else { 8_000 },
    )
    .await;
    let mut fed = Fed::new(session);
    for message in input {
        fed.feed_input(message).await;
    }
    printed(&fed.turns);
    agent.close().await.unwrap();
    assert_eq!(driver.next.load(Ordering::SeqCst), 3);
    assert!(
        fed.turns
            .iter()
            .all(|turn| turn.ended == Some("completed") && turn.usage.unwrap() < window as f64)
    );
    fed.turns
}

async fn short_history(edit: Edit, window: u64, extra: f64) -> Vec<Turn> {
    let turns = budget_turns(
        edit,
        window,
        [extra, 0., 0.],
        std::array::from_fn(|_| "go".into()),
    )
    .await;
    assert_provider_delta(&turns, 2);
    if turns[1].source() == BaselineSource::ProviderBaseline {
        assert_eq!(turns[1].start, Some(CompactionTrigger::Threshold));
        assert_eq!(turns[1].result, Some("skipped"));
    }
    for turn in &turns[1..] {
        assert_ne!(
            turn.start,
            Some(CompactionTrigger::ProviderOutputBudgetExhausted)
        );
        assert_ne!(turn.result, Some("completed"));
        assert_eq!(turn.usage, turn.local);
    }
    turns
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_do_not_block_a_new_prompt() {
    let turns = short_history(
        Edit::Sizes {
            system: [15_200, 20_000],
            suffix: [12; 2],
        },
        10_000,
        3_800.,
    )
    .await;
    assert_eq!(turns[1].source(), BaselineSource::FullEstimate);
    assert_eq!(turns[1].estimate(), 5_088.5);
    assert_eq!(turns[1].usage, Some(5_088.5));
    assert_eq!(turns[2].usage, Some(5_103.));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_do_not_block_a_smaller_append() {
    let turns = short_history(
        Edit::Sizes {
            system: [15_200; 2],
            suffix: [4_200, 12],
        },
        10_000,
        4_200.,
    )
    .await;
    assert_provider_delta(&turns, 1);
    assert_eq!(turns[1].estimate(), 8_088.5);
    assert_eq!(turns[1].usage, Some(3_888.5));
    assert_eq!(turns[2].usage, Some(3_903.));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_do_not_block_a_smaller_append_in_a_large_window() {
    let turns = short_history(
        Edit::Sizes {
            system: [240_000; 2],
            suffix: [20_000, 12],
        },
        100_000,
        33_000.,
    )
    .await;
    assert_provider_delta(&turns, 1);
    assert_eq!(turns[1].estimate(), 93_088.5);
    assert_eq!(turns[1].usage, Some(60_088.5));
    assert_eq!(turns[2].usage, Some(60_103.));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_do_not_block_a_first_append_with_stored_usage() {
    let turns = short_history(
        Edit::Sizes {
            system: [15_200; 2],
            suffix: [0, 4_812],
        },
        10_000,
        3_800.,
    )
    .await;
    assert_eq!(turns[1].source(), BaselineSource::FullEstimate);
    assert_eq!(turns[1].estimate(), 5_088.5);
    assert_eq!(turns[1].usage, Some(5_088.5));
    assert_eq!(turns[2].usage, Some(5_103.));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_settings_leave_the_next_compaction_available() {
    let turns = budget_inputs(
        Edit::Sizes {
            system: [44_000, 240_000],
            suffix: [12; 2],
        },
        100_000,
        [11_000., 10_000., 23_000.],
        [
            InputMessageData::text("go", Some(InputMode::Queue)),
            transcript_input("a".repeat(24_000)),
            InputMessageData::text("a".repeat(52_000), Some(InputMode::Queue)),
        ],
    )
    .await;
    assert_eq!(turns[1].source(), BaselineSource::FullEstimate);
    assert_eq!(turns[2].source(), BaselineSource::ProviderBaseline);
    assert_eq!(turns[1].estimate(), 66_088.);
    assert_eq!(turns[1].start, None);
    assert_eq!(turns[2].estimate(), 89_102.);
    assert_eq!(turns[2].result, Some("completed"));
    assert_eq!(turns[2].usage, Some(96_242.5));
}

struct ObservedRoutes {
    counter: super::context_reads::ObservedCounter,
    window: AtomicUsize,
}
impl ResolveContextModel for ObservedRoutes {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        let mut model = self.counter.clone();
        model.algorithm = Some(algorithm_name(&request));
        model.window = Some(self.window.load(Ordering::SeqCst) as f64);
        Box::pin(async move { Ok(Arc::new(model) as Arc<dyn ContextModel>) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appends_never_initialize_the_ordinary_usage_counter() {
    for edit in [Edit::Route(&["a", "b", "b"]), PROMPT_SWITCH] {
        let resolver = Arc::new(ObservedRoutes {
            counter: Default::default(),
            window: AtomicUsize::new(100_000),
        });
        let builder = session_builder(edit, resolver.clone(), 100_000, 8_000, None, None);
        let (agent, session) = start(builder, Doubling::new()).await;
        configure_branch(&session, "main").await;
        let mut fed = Fed::new(session);
        fed.assert_usage_not_ready().await;
        let counter = &resolver.counter;
        let fixed = counter.fixed.load(Ordering::SeqCst);
        let start = fed.session.sequence("main").unwrap();
        for window in [100_000, 100_000, 96_000, 96_000] {
            resolver.window.store(window, Ordering::SeqCst);
            let turn = fed.feed("go".into()).await;
            assert_eq!(turn.ended, Some("completed"));
            assert_eq!(turn.appended, 1);
            assert_eq!(turn.budget.as_ref().unwrap().context_window, window as f64);
            fed.assert_usage_not_ready().await;
        }
        let events = dim_agent_runtime::testing::branch_events(&fed.session, "main", start + 1..)
            .await
            .unwrap();
        assert!(!events.iter().any(|event| matches!(
            &event.kind, EventKind::Extension(data) if data.key() == "context-usage/recovered"
        )));
        assert!(counter.full.load(Ordering::SeqCst) >= 4);
        assert_eq!(counter.fixed.load(Ordering::SeqCst), fixed);
        assert_eq!(counter.messages.load(Ordering::SeqCst), 0);
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_one_time_route_override_preserves_the_ordinary_sample() {
    let (agent, session) = session_with(
        Edit::PlainRoute { fixed: false },
        Doubling::new(),
        100_000,
        8_000,
    )
    .await;
    let mut fed = Fed::new(session);
    for bytes in [100_000, 20_000, 80_000] {
        assert_eq!(fed.feed("a".repeat(bytes)).await.ended, Some("completed"));
    }
    assert_eq!(fed.turns[1].source(), BaselineSource::FullEstimate);
    let last = &fed.turns[2];
    assert_eq!(
        last.budget.as_ref().unwrap().baseline_prompt_tokens,
        fed.turns[0].usage
    );
    assert_eq!(last.estimate(), 77_749.);
    assert_eq!(last.start, Some(CompactionTrigger::Threshold));
    assert_eq!(last.result, Some("completed"));
    assert!(last.usage.unwrap() < 100_000.);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fixed_route_override_without_appends_cannot_force_recovery() {
    let turns = budget_turns(
        Edit::PlainRoute { fixed: true },
        10_000,
        [4_130., 0., 0.],
        std::array::from_fn(|_| "aa".into()),
    )
    .await;
    assert_eq!(turns[0].usage, Some(7_994.));
    assert_eq!(
        turns.iter().map(Turn::estimate).collect::<Vec<_>>(),
        [3_864., 3_878.5, 3_893.]
    );
    for turn in turns {
        assert_eq!(turn.source(), BaselineSource::FullEstimate);
        assert_eq!(turn.start, None);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recording_ids_do_not_hide_other_extension_overrides() {
    let (agent, session) =
        session_with(Edit::SampledRecording, Doubling::new(), 100_000, 8_000).await;
    let mut fed = Fed::new(session);
    for index in 0..5 {
        let turn = fed.feed(text(index)).await;
        assert_eq!(turn.source(), BaselineSource::FullEstimate);
        assert_eq!(turn.estimate(), turn.local.unwrap());
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_usage_follows_a_configured_counter_change() {
    use dim_agent_capabilities::prompt::{Prompt, PromptConfigure};
    let builder = session_builder(Edit::Same, Arc::new(Routing), 100_000, 8_000, None, None);
    let (agent, session) = start(builder, Doubling::new()).await;
    let mut fed = Fed::new_with(session, algorithm_tokens);
    assert_eq!(fed.feed("go".into()).await.ended, Some("completed"));
    let prompt = fed
        .session
        .line("main")
        .unwrap()
        .service::<Prompt>()
        .unwrap();
    let mut metadata = RequestMetadata::default();
    metadata.extensions.insert("route".into(), "b".into());
    let outcome = prompt
        .configure(PromptConfigure {
            model: Some(selection(100_000, 8_000, Some(metadata))),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(outcome, ConfigureOutcome::Adopted);
    assert_eq!(
        fed.feed("next".into()).await.source(),
        BaselineSource::FullEstimate
    );
    assert_eq!(fed.feed("again".into()).await.ended, Some("completed"));
    assert_provider_delta(&fed.turns, 2);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_usage_follows_a_counter_change_on_restore() {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = |resolver: Arc<dyn ResolveContextModel>| {
        session_builder(
            Edit::Same,
            resolver,
            100_000,
            8_000,
            Some(store.clone()),
            None,
        )
    };
    let (agent, session) = start(builder(Arc::new(Routing)), Doubling::new()).await;
    let id = session.id().to_owned();
    let mut fed = Fed::new_with(session, algorithm_tokens);
    assert_eq!(fed.feed("go".into()).await.ended, Some("completed"));
    agent.close().await.unwrap();

    let agent = start_agent(builder(Arc::new(ProductContextModel)), Doubling::new()).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let mut fed = Fed::new(session);
    let first = fed.feed("restored".into()).await;
    assert_eq!(first.source(), BaselineSource::FullEstimate);
    assert_eq!(first.estimate(), first.local.unwrap());
    assert_eq!(fed.feed("again".into()).await.ended, Some("completed"));
    assert_provider_delta(&fed.turns, 1);
    agent.close().await.unwrap();
}

struct LiveModel(std::sync::Mutex<(Algorithm, f64)>);

impl ResolveContextModel for LiveModel {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        let model = self.0.lock().unwrap().0;
        Box::pin(async move { Ok(Arc::new(model) as Arc<dyn ContextModel>) })
    }
}

impl ModelDriver for LiveModel {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let prompt = self.0.lock().unwrap().1;
        Box::pin(async move { Ok(stream("好", usage(prompt))) })
    }
}

fn counter_builder(
    store: &Arc<super::context_reads::CountContextReads>,
    resolver: Arc<dyn ResolveContextModel>,
) -> AgentBuilder {
    session_builder(
        Edit::None,
        resolver,
        100_000,
        8_000,
        Some(store.clone()),
        None,
    )
}

async fn restore_counter(original: Algorithm, changed: Algorithm) {
    use dim_agent_capabilities::prompt::{Prompt, PromptConfigure};
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let model = Arc::new(LiveModel(std::sync::Mutex::new((original, 800.))));
    let builder = || counter_builder(&store, model.clone());
    let (agent, session) = start(builder(), model.clone()).await;
    let id = session.id().to_owned();
    let mut fed = Fed::new_with(session, algorithm_tokens);
    assert_eq!(fed.feed("seed".into()).await.usage, Some(800.));
    let _ = fed.preparation().usage().await;
    agent.close().await.unwrap();

    for (counter, report, reuse) in [
        (changed, 900., false),
        (changed, 1_000., changed.supported),
        (original, 1_100., false),
    ] {
        *model.0.lock().unwrap() = (counter, report);
        let agent = start_agent(builder(), model.clone()).await;
        fed.session = agent
            .restore_session(id.clone(), Default::default())
            .await
            .unwrap();
        let first = fed.turns.len();
        let turn = fed.feed("restored".into()).await;
        assert_eq!(turn.usage, Some(report));
        if reuse {
            assert_provider_delta(&fed.turns, first);
        } else {
            turn.assert_local();
        }
        model.0.lock().unwrap().1 = report + 50.;
        let next = fed.feed("again".into()).await;
        assert_eq!(next.usage, Some(report + 50.));
        if counter.supported {
            assert_eq!(next.ended, Some("completed"));
            assert_provider_delta(&fed.turns, first + 1);
        } else {
            next.assert_local();
        }
        let _ = fed.preparation().usage().await;
        agent.close().await.unwrap();
    }

    model.0.lock().unwrap().0 = changed;
    let agent = start_agent(builder(), model).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let prompt = session.line("main").unwrap().service::<Prompt>().unwrap();
    let mut next = selection(100_000, 8_000, None);
    next.model_id = "small-b".into();
    next.capability_snapshot.as_mut().unwrap().target.model_id = next.model_id.clone();
    let outcome = prompt
        .configure(PromptConfigure {
            model: Some(next),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(outcome, ConfigureOutcome::Adopted);
    branch_turn(&session, "main", 0).await;
    agent.close().await.unwrap();
}

#[tokio::test]
async fn restore_counter_changed_algorithm() {
    restore_counter(
        Algorithm::new("test/counter-a"),
        Algorithm::new("test/counter-b"),
    )
    .await;
}

#[tokio::test]
async fn restore_counter_removed() {
    let counter = Algorithm::new("test/counter-a");
    restore_counter(
        counter,
        Algorithm {
            supported: false,
            ..counter
        },
    )
    .await;
}

#[tokio::test]
async fn restore_counter_added() {
    let counter = Algorithm::new("test/counter-a");
    restore_counter(
        Algorithm {
            supported: false,
            ..counter
        },
        counter,
    )
    .await;
}

#[tokio::test]
async fn restore_counter_recounts_child_and_inherited_history() {
    use dim_agent_capabilities::timeline_tree::{
        ReplaceLine, ReplaceOutcome, TimelineTree, replace,
    };
    use dim_agent_runtime::testing::branch_events;

    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = |resolver: Arc<dyn ResolveContextModel>| counter_builder(&store, resolver);
    let (agent, session) = start(builder(Arc::new(Routing)), Doubling::new()).await;
    let id = session.id().to_owned();
    branch_turn(&session, "main", 0).await;
    let cut = session.sequence("main").unwrap();
    branch_turn(&session, "main", 1).await;
    let child = fork(&session, "main", cut).await;
    configure_branch(&session, &child).await;
    branch_turn(&session, &child, 0).await;
    let saved = branch_turn(&session, &child, 1).await;
    assert_eq!(saved.source(), BaselineSource::ProviderBaseline);
    agent.close().await.unwrap();

    let agent = start_agent(builder(Arc::new(ProductContextModel)), Doubling::new()).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let first = branch_turn(&session, &child, 2).await;
    first.assert_local();
    let second = branch_turn(&session, &child, 3).await;
    assert_provider_delta_from(&first, &second, 3);

    let inherited = fork(&session, "main", cut).await;
    let tree = session.session_service::<TimelineTree>().unwrap();
    let replacement = replace(
        &tree,
        ReplaceLine {
            parent: "main".into(),
            at: cut,
            checked_at: session.sequence("main").unwrap(),
            from: "main".into(),
            options: BranchOptions {
                prompt: "edited".into(),
                source: BranchSource::User {
                    operation_id: "edit".into(),
                },
                title: None,
            },
            creation_key: "edit".into(),
            input: InputMessageData {
                submission_id: Some("edit".into()),
                ..InputMessageData::text("edited", Some(InputMode::Queue))
            },
        },
    )
    .await
    .unwrap();
    let ReplaceOutcome::Created { branch, .. } = replacement else {
        panic!("expected a new replacement branch");
    };
    session.idle(&branch).await.unwrap();
    for branch in [inherited, branch] {
        let events = branch_events(&session, &branch, ..).await.unwrap();
        let opening = Turn::from_with(&events, local_tokens);
        opening.assert_local();
        let next = branch_turn(&session, &branch, 4).await;
        assert_provider_delta_from(&opening, &next, 4);
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn restore_counter_rejects_invalid_saved_growth() {
    let store = Arc::new(super::context_reads::CountContextReads::default());
    let builder = || counter_builder(&store, Arc::new(Routing));
    let (agent, session) = start(builder(), Doubling::new()).await;
    let id = session.id().to_owned();
    branch_turn(&session, "main", 0).await;
    let events = chain_events(&session, "main", ..).await.unwrap();
    let mut saved = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::Extension(data) if data.key() == "context-usage/recovered" => {
                Some(data.data().clone())
            }
            _ => None,
        })
        .unwrap();
    saved["current"]["totals"]["growth"] = (-1).into();
    session
        .line("main")
        .unwrap()
        .timeline()
        .append(
            EventKind::Extension(ExtensionEvent::new("context-usage", "recovered", saved).unwrap())
                .into(),
        )
        .unwrap();
    agent.close().await.unwrap();

    let agent = start_agent(builder(), Doubling::new()).await;
    let session = agent.restore_session(id, Default::default()).await.unwrap();
    let error = session
        .submit("again".into(), InputMode::Queue, "main")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("invalid numeric result"),
        "{error}"
    );
    agent.close().await.unwrap_err();
}

async fn ordinary_override(edit: Edit, changed: Algorithm, report: f64) {
    let configured = Algorithm::new("test/counter-a");
    let model = Arc::new(LiveModel(std::sync::Mutex::new((configured, 80.))));
    let builder = session_builder(edit, model.clone(), 100_000, 8_000, None, None);
    let (agent, session) = start(builder, model.clone()).await;
    let mut fed = Fed::new_with(session, algorithm_tokens);
    fed.feed("one".into()).await;
    *model.0.lock().unwrap() = (changed, report);
    fed.feed("two".into()).await;
    *model.0.lock().unwrap() = (configured, 240.);
    fed.feed("three".into()).await;
    fed.feed("four".into()).await;
    agent.close().await.unwrap();
    printed(&fed.turns);
    let second = &fed.turns[1];
    assert_eq!(second.source(), BaselineSource::FullEstimate);
    assert_eq!(second.estimate(), second.local.unwrap());
    assert_eq!(second.usage, Some(report));
    for turn in &fed.turns {
        assert_eq!(turn.ended, Some("completed"), "{turn:?}");
    }
    assert_provider_delta_from(&fed.turns[0], &fed.turns[2], 2);
    assert_provider_delta(&fed.turns, 3);
}

#[tokio::test]
async fn ordinary_override_window_preserves_the_baseline() {
    let mut model = Algorithm::new("test/counter-a");
    model.window = 140_000.;
    ordinary_override(Edit::RequestId, model, 180.).await;
}

#[tokio::test]
async fn ordinary_override_algorithm_preserves_the_baseline() {
    ordinary_override(Edit::RequestId, Algorithm::new("test/counter-b"), 180.).await;
}

#[tokio::test]
async fn ordinary_override_high_usage_does_not_block_later_requests() {
    let mut model = Algorithm::new("test/counter-a");
    model.window = 140_000.;
    ordinary_override(Edit::RequestId, model, 120_000.).await;
}

#[tokio::test]
async fn ordinary_override_without_a_recording_id_preserves_the_baseline() {
    let mut model = Algorithm::new("test/counter-a");
    model.window = 140_000.;
    ordinary_override(Edit::None, model, 180.).await;
}

#[tokio::test]
async fn ordinary_override_output_limit_preserves_the_baseline() {
    let mut model = Algorithm::new("test/counter-a");
    model.output = 12_000.;
    ordinary_override(Edit::RequestId, model, 180.).await;
}

#[tokio::test]
async fn ordinary_override_threshold_preserves_the_baseline() {
    let mut model = Algorithm::new("test/counter-a");
    model.threshold = 70_000.;
    ordinary_override(Edit::RequestId, model, 180.).await;
}

struct LiveWindow(AtomicUsize);
impl ResolveContextModel for LiveWindow {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        use dim_agent_capabilities::context::compaction_settings::inject_window;
        let request = match self.0.load(Ordering::SeqCst) {
            0 => request,
            window => Arc::new(inject_window(&request, window as u64)),
        };
        ProductContextModel.resolve(request, cancel)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appends_use_the_live_compaction_window_without_reconfiguration() {
    let window = Arc::new(LiveWindow(AtomicUsize::new(0)));
    let builder = session_builder(Edit::Same, window.clone(), 100_000, 8_000, None, None);
    let (agent, session) = start(builder, Doubling::new()).await;
    let mut fed = Fed::new(session);
    fed.feed("a".repeat(40_000)).await;
    window.0.store(96_000, Ordering::SeqCst);
    let second = fed.feed("a".repeat(80_000)).await;
    assert_eq!(second.source(), BaselineSource::FullEstimate);
    assert_eq!(second.estimate(), 31_269.25);
    assert_eq!(second.usage, Some(62_787.));
    fed.feed("a".repeat(80_000)).await;
    let third = &fed.turns[2];
    assert_eq!(third.source(), BaselineSource::ProviderBaseline);
    assert_eq!(
        third.budget.as_ref().unwrap().baseline_prompt_tokens,
        fed.turns[1].usage
    );
    assert_eq!(third.estimate(), 82_801.);
    assert_eq!(third.start, Some(CompactionTrigger::Threshold));
    assert_eq!(third.result, Some("completed"));
    assert_eq!(third.ended, Some("completed"));
    assert!(third.usage.unwrap() < 100_000.);
    agent.close().await.unwrap();
}

struct FailedSecondCall(AtomicUsize);
impl ModelDriver for FailedSecondCall {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let call = self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            match call {
                1 => Err(HostError::failed("no usage")),
                _ => Ok(stream("好", usage(2_790.))),
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_appended_reports_cannot_overwrite_a_new_call() {
    let mut builder = session_builder(
        Edit::Same,
        Arc::new(ProductContextModel),
        100_000,
        8_000,
        None,
        None,
    );
    let cell = Arc::new(std::sync::OnceLock::new());
    let capture = cell.clone();
    builder.require_feature(Feature::new("test.raw-timeline").branch(
        "test.raw-timeline",
        move |names| {
            Ok(Box::new(super::manual_compaction::RawTimeline::new(
                names,
                capture.clone(),
            )?))
        },
    ));
    let (agent, session) = start(builder, Arc::new(FailedSecondCall(AtomicUsize::new(0)))).await;
    let mut fed = Fed::new(session);
    let first = fed.feed("go".into()).await.budget.clone().unwrap();
    let report = |tokens| {
        cell.get()
            .unwrap()
            .append(
                EventKind::ModelUsage(ModelUsageData {
                    turn_id: first.turn_id.clone(),
                    request_id: first.request_id.clone(),
                    usage: usage(tokens),
                })
                .into(),
            )
            .unwrap();
    };
    report(7_000.);
    report(4_000.);
    fed.session.idle("main").await.unwrap();
    fed.seen = chain_events(&fed.session, "main", ..).await.unwrap().len();
    let failed = fed.feed("next".into()).await;
    assert_eq!(failed.ended, Some("failed"));
    assert!(failed.local.is_some());
    assert_eq!(failed.usage, None);
    assert_eq!(
        failed.budget.as_ref().unwrap().baseline_prompt_tokens,
        Some(4_000.)
    );
    let third = fed.feed("again".into()).await;
    assert_eq!(
        third.budget.as_ref().unwrap().baseline_prompt_tokens,
        Some(4_000.)
    );
    assert_eq!(third.usage, Some(2_790.));
    report(9_000.);
    fed.session.idle("main").await.unwrap();
    assert_eq!(fed.feed("last".into()).await.ended, Some("completed"));
    assert_provider_delta(&fed.turns, 3);
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_usage_leaves_the_last_appended_sample_intact() {
    let turns = budget_turns(
        Edit::Alternate,
        100_000,
        [1_000., 500., 0.],
        std::array::from_fn(|_| "go".into()),
    )
    .await;
    assert_eq!(turns[1].source(), BaselineSource::FullEstimate);
    assert_eq!(turns[1].usage.unwrap() - turns[1].local.unwrap(), 500.);
    assert_provider_delta_from(&turns[0], &turns[2], 2);
    assert_eq!(turns[2].estimate(), turns[2].local.unwrap() + 1_000.);
}

enum RequestOverride {
    First(Algorithm),
    ImageReference,
    TextValidation(AtomicUsize),
}

impl ResolveContextModel for RequestOverride {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        let id = request
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.extensions.get("requestId"))
            .and_then(|value| value.as_str());
        let mut model = Algorithm::new("test/counter-a");
        match self {
            Self::First(changed) if id == Some("call-0") => model = *changed,
            Self::ImageReference
                if id == Some("call-1")
                    && sent_parts(&request)
                        .iter()
                        .any(|part| part.starts_with("img:")) =>
            {
                model.window = 140_000.;
            }
            Self::TextValidation(calls)
                if id == Some("call-1") && calls.fetch_add(1, Ordering::SeqCst) > 0 =>
            {
                model.window = 140_000.;
            }
            _ => {}
        }
        Box::pin(async move { Ok(Arc::new(model) as Arc<dyn ContextModel>) })
    }
}

async fn first_override(changed: Algorithm) {
    let resolver = Arc::new(RequestOverride::First(changed));
    let builder = session_builder(Edit::RequestId, resolver, 100_000, 8_000, None, None);
    let (agent, session) = start(builder, Doubling::new()).await;
    let mut fed = Fed::new_with(session, algorithm_tokens);
    let first = fed.feed("one".into()).await;
    assert_eq!(first.ended, Some("completed"));
    assert_eq!(first.source(), BaselineSource::FullEstimate);
    assert_eq!(first.estimate(), first.local.unwrap());
    fed.assert_usage_not_ready().await;
    let second = fed.feed("two".into()).await;
    assert_eq!(second.source(), BaselineSource::FullEstimate);
    fed.feed("three".into()).await;
    assert_provider_delta(&fed.turns, 2);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn ordinary_override_first_algorithm_waits_for_matching_history() {
    first_override(Algorithm::new("test/counter-b")).await;
}

#[tokio::test]
async fn ordinary_override_first_window_waits_for_matching_history() {
    let mut model = Algorithm::new("test/counter-a");
    model.window = 140_000.;
    first_override(model).await;
}

async fn validation_override(resolver: RequestOverride, input: InputMessageData) {
    let mut builder = session_builder(
        Edit::RequestId,
        Arc::new(resolver),
        100_000,
        8_000,
        None,
        None,
    );
    let files = Arc::new(StoredImages::default());
    builder.process_value(Arc::new(SessionFiles::new(files.clone())));
    let configured = Algorithm::new("test/counter-a");
    let driver = Arc::new(LiveModel(std::sync::Mutex::new((configured, 80.))));
    let (agent, session) = start(builder, driver.clone()).await;
    files
        .put(
            session.id().into(),
            "history.png".into(),
            vec![1; 3],
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut fed = Fed::new_with(session, algorithm_tokens);
    fed.feed("one".into()).await;
    driver.0.lock().unwrap().1 = 120_000.;
    fed.feed_input(input).await;
    driver.0.lock().unwrap().1 = 240.;
    fed.feed("three".into()).await;
    fed.feed("four".into()).await;
    agent.close().await.unwrap();
    printed(&fed.turns);
    assert_provider_delta(&fed.turns, 1);
    assert_eq!(fed.turns[1].usage, Some(120_000.));
    assert_provider_delta_from(&fed.turns[0], &fed.turns[2], 2);
    assert_provider_delta(&fed.turns, 3);
}

#[tokio::test]
async fn ordinary_override_on_image_validation_preserves_the_baseline() {
    validation_override(RequestOverride::ImageReference, history_images(30)).await;
}

#[tokio::test]
async fn ordinary_override_on_text_validation_preserves_the_baseline() {
    validation_override(
        RequestOverride::TextValidation(AtomicUsize::new(0)),
        InputMessageData::text("two", Some(InputMode::Queue)),
    )
    .await;
}
