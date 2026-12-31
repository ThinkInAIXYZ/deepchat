use super::context_reads::CountContextReads;
use super::*;
use dim_agent_capabilities::{
    agent_loop::AgentLoop,
    context::model::{ProductContextModel, window_facts_for_route},
    context::preparation::ContextPreparation,
    context::summary_strategy::{ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin},
    defaults,
    history::HistoryRenderer,
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

const OFFICIAL_MODEL: &str = "deepseek-flash";
const OFFICIAL_WINDOW: u64 = 32_000;
const SWITCHED_WINDOW: u64 = 4_000;
const OUTPUT: u64 = 100;
const RECORD_TEXT: usize = 16_000;

fn record() -> ProviderResponseOutput {
    ProviderResponseOutput {
        model_id: OFFICIAL_MODEL.into(),
        endpoint: "https://api.deepseek.com/responses".into(),
        items: vec![
            serde_json::json!({
                "type": "message",
                "id": "m",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "x".repeat(RECORD_TEXT)}]
            })
            .as_object()
            .unwrap()
            .clone(),
        ],
    }
}

fn text_part(value: &str) -> MessagePart {
    MessagePart::Text {
        provider_metadata: None,
        text: value.into(),
        start_time: None,
        end_time: None,
    }
}

struct Driver {
    requests: Mutex<Vec<Arc<ModelRequest>>>,
    record: bool,
}
impl Default for Driver {
    fn default() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            record: true,
        }
    }
}
impl ModelDriver for Driver {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let first = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request);
            requests.len() == 1
        };
        let record = self.record.then(record);
        Box::pin(async move {
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: "reply".into(),
            })];
            if let Some(record) = record.filter(|_| first) {
                chunks.push(Ok(ModelChunk::ProviderResponse(record)));
            }
            let text = if first { "first" } else { "next" };
            chunks.push(Ok(ModelChunk::Text(text.into())));
            chunks.push(Ok(ModelChunk::TextEnd));
            chunks.push(Ok(ModelChunk::Content(vec![text_part(text)])));
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: "reply".into(),
                reason: ModelStopReason::EndTurn,
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

fn selection(model_id: &str, provider_web_search: bool, window: u64) -> ModelSelection {
    let capabilities = ModelCapabilities {
        provider_web_search,
        ..ModelCapabilities::with_limits(window, OUTPUT)
    };
    ModelSelection {
        provider_id: "fixture".into(),
        model_id: model_id.into(),
        capability_snapshot: Some(ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: "fixture".into(),
                model_id: model_id.into(),
            },
            capabilities,
            reasoning: None,
            service_tier: None,
        }),
        config: None,
        metadata: None,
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

struct FlagRoute {
    window: u64,
    official: Arc<AtomicBool>,
}
impl ResolveContextModel for FlagRoute {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        let official = self.official.load(Ordering::SeqCst);
        let window = self.window;
        Box::pin(async move {
            Ok(window_facts_for_route(
                window,
                OUTPUT as f64,
                &request,
                official,
            ))
        })
    }
}

async fn session_with(
    driver: Arc<dyn ModelDriver>,
    model: ModelSelection,
    store: Option<Arc<CountContextReads>>,
    resolver: Arc<dyn ResolveContextModel>,
) -> (MinimalHost, Session) {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(resolver))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        )
        .require_feature(Feature::new("ProductSummaryStrategy").session(
            "ProductSummaryStrategy",
            |names| {
                Ok(Box::new(ProductSummaryStrategyPlugin::new(
                    names,
                    ProductSummaryStrategyConfig::default(),
                )?))
            },
        ));
    if let Some(store) = &store {
        builder.timeline_store(TimelineStoreBinding::new(store.clone()));
    }
    defaults::tool_host(&mut builder, Arc::new(MockTools));
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(model),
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
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    (agent, session)
}

async fn route_session(
    driver: Arc<dyn ModelDriver>,
    model: ModelSelection,
) -> (MinimalHost, Session) {
    session_with(driver, model, None, Arc::new(ProductContextModel)).await
}

async fn usage(session: &Session) -> dim_agent_capabilities::context::preparation::ContextUsage {
    session
        .line("main")
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await
        .unwrap()
}

async fn completions(session: &Session) -> usize {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(data)
                    if matches!(data.outcome, ContextCompactionResult::Completed { .. })
            )
        })
        .count()
}

async fn usage_epoch(session: &Session) -> String {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::Extension(data) if data.key() == "context-usage/recovered" => {
                data.data().get("epoch")?.as_str().map(str::to_owned)
            }
            _ => None,
        })
        .expect("the Session saved a usage result")
}

async fn recorded_message(session: &Session) -> Message {
    use dim_agent_capabilities::history::{context_messages, project_context_history};
    let through = session.sequence("main").unwrap();
    let context = HistoryRenderer::default()
        .context(session.line_of("main").unwrap().timeline(), through)
        .await
        .unwrap();
    let history = project_context_history(&context).unwrap();
    context_messages(&context, &history)
        .into_iter()
        .find(|message| message.response_output.is_some())
        .map(Arc::unwrap_or_clone)
        .expect("the first turn stores its record on the assistant message")
}

fn route_counter(window: u64, official: bool, model_id: &str) -> Arc<dyn ContextModel> {
    let request = ModelRequest::new("fixture", model_id, vec![]);
    window_facts_for_route(window, OUTPUT as f64, &request, official)
}

async fn record_tokens(session: &Session, model_id: &str) -> f64 {
    let recorded = recorded_message(session).await;
    let plain = Message {
        response_output: None,
        ..recorded.clone()
    };
    let counter_model = route_counter(OFFICIAL_WINDOW, true, model_id);
    let counter = counter_model.contribution_counter().unwrap();
    let with = counter.message(&recorded).serialized_bytes;
    let without = counter.message(&plain).serialized_bytes;
    assert!(
        with > without,
        "the record is larger than the reply's own content"
    );
    (with - without) as f64 / 4.
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_change_keeps_the_epoch_and_reads_no_history() {
    let store = Arc::new(CountContextReads::default());
    let driver = Arc::new(Driver::default());
    let (agent, session) = session_with(
        driver.clone(),
        selection(OFFICIAL_MODEL, true, OFFICIAL_WINDOW),
        Some(store.clone()),
        Arc::new(ProductContextModel),
    )
    .await;
    session
        .submit("question".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let official = usage(&session).await;
    assert!(
        official.estimated_input_tokens > 0.,
        "the official route reports its accumulated usage"
    );
    let record_tokens = record_tokens(&session, OFFICIAL_MODEL).await;
    let epoch = usage_epoch(&session).await;

    store.event_queries.lock().unwrap().clear();
    store.context_pages.lock().unwrap().clear();
    session
        .line("main")
        .unwrap()
        .service::<dim_agent_capabilities::prompt::Prompt>()
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(selection("large", false, SWITCHED_WINDOW)),
            ..Default::default()
        })
        .await
        .unwrap();
    let switched = usage(&session).await;
    assert!(
        store.event_queries.lock().unwrap().is_empty(),
        "a route change reads no history events"
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "a route change folds no history"
    );
    assert_eq!(
        usage_epoch(&session).await,
        epoch,
        "a route change keeps the accumulated epoch instead of recounting history"
    );
    assert_eq!(
        switched.estimated_input_tokens,
        official.estimated_input_tokens - record_tokens,
        "the new route's usage is the retained history counted without the record"
    );
    assert!(
        switched.estimated_input_tokens < switched.threshold_tokens,
        "the retained conversation fits the new route's trigger"
    );
    assert!(
        official.estimated_input_tokens > switched.threshold_tokens,
        "counting the record would cross the new route's trigger"
    );

    let completed = completions(&session).await;
    session
        .submit("again".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(
        completions(&session).await,
        completed,
        "a turn under the new route is not pushed into compaction by a record it does not send"
    );
    let budget = chain_events(&session, "main", ..)
        .await
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data.estimated_input_tokens),
            _ => None,
        })
        .expect("the prepared turn records its budget");
    assert!(
        budget < switched.threshold_tokens,
        "the request omits the record, so its budget stays below the trigger"
    );
    let switched_after = usage(&session).await;

    session
        .line("main")
        .unwrap()
        .service::<dim_agent_capabilities::prompt::Prompt>()
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(selection(OFFICIAL_MODEL, true, OFFICIAL_WINDOW)),
            ..Default::default()
        })
        .await
        .unwrap();
    let back = usage(&session).await;
    assert_eq!(
        back.estimated_input_tokens,
        switched_after.estimated_input_tokens + record_tokens,
        "selecting the official route again counts the record it hands back"
    );
    drop(agent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_non_replaying_model_switch_reads_no_history() {
    let store = Arc::new(CountContextReads::default());
    let driver = Arc::new(Driver {
        record: false,
        ..Driver::default()
    });
    let (agent, session) = session_with(
        driver,
        selection("plain-a", false, OFFICIAL_WINDOW),
        Some(store.clone()),
        Arc::new(ProductContextModel),
    )
    .await;
    session
        .submit("question".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let before = usage(&session).await;
    let epoch = usage_epoch(&session).await;

    store.event_queries.lock().unwrap().clear();
    store.context_pages.lock().unwrap().clear();
    session
        .line("main")
        .unwrap()
        .service::<dim_agent_capabilities::prompt::Prompt>()
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(selection("plain-b", false, OFFICIAL_WINDOW)),
            ..Default::default()
        })
        .await
        .unwrap();
    let after = usage(&session).await;
    assert!(
        store.event_queries.lock().unwrap().is_empty(),
        "a non-replaying model change reads no history events"
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "a non-replaying model change folds no history"
    );
    assert_eq!(
        after.estimated_input_tokens, before.estimated_input_tokens,
        "a model change with no replayable record keeps the same count"
    );
    assert_eq!(
        usage_epoch(&session).await,
        epoch,
        "a model change is not a reason to recount or replace the epoch"
    );
    session
        .submit("again".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(
        usage(&session).await.estimated_input_tokens > before.estimated_input_tokens,
        "the turn after the change settles normally"
    );
    drop(agent);
}

async fn compact_and_wait(session: &Session) -> ContextCompactionData {
    let command = session
        .line("main")
        .unwrap()
        .service::<AgentLoop>()
        .unwrap()
        .compact()
        .expect("the manual compaction command");
    let mut published = session
        .publication("main")
        .expect("main is a published line")
        .watch();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(session, "main", ..).await.unwrap();
            if let Some(result) = events.iter().find_map(|event| match &event.kind {
                EventKind::ContextCompaction(data) if data.command == Some(command) => {
                    Some(data.clone())
                }
                _ => None,
            }) {
                return result;
            }
            if published.changed().await.is_err() {
                panic!("the branch closed before the compaction result");
            }
        }
    })
    .await
    .expect("the compaction result is committed")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_cut_before_a_switch_keeps_usage_available() {
    let driver = Arc::new(Driver::default());
    let (agent, session) =
        route_session(driver, selection(OFFICIAL_MODEL, true, OFFICIAL_WINDOW)).await;
    for text in ["x".repeat(600), "y".repeat(600)] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    session
        .line("main")
        .unwrap()
        .service::<dim_agent_capabilities::prompt::Prompt>()
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(selection("large", false, SWITCHED_WINDOW)),
            ..Default::default()
        })
        .await
        .unwrap();
    let result = compact_and_wait(&session).await;
    assert!(
        matches!(result.outcome, ContextCompactionResult::Completed { .. }),
        "the manual cut is the latest turn's start, before the route change: {result:?}"
    );
    let usage = session
        .line("main")
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await;
    let usage = usage.expect("a cut before the route change leaves usage available");
    assert!(
        usage.estimated_input_tokens > 0.,
        "the compacted history keeps a positive count"
    );
    session
        .submit("after the cut".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    drop(agent);
}

fn restored_builder(
    store: Arc<CountContextReads>,
    resolver: Arc<dyn ResolveContextModel>,
    model: ModelSelection,
) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(resolver))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        )
        .require_feature(Feature::new("ProductSummaryStrategy").session(
            "ProductSummaryStrategy",
            |names| {
                Ok(Box::new(ProductSummaryStrategyPlugin::new(
                    names,
                    ProductSummaryStrategyConfig::default(),
                )?))
            },
        ));
    builder.timeline_store(TimelineStoreBinding::new(store));
    defaults::tool_host(&mut builder, Arc::new(MockTools));
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(model),
        }),
    );
    builder
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_folds_replay_bytes_by_the_current_route() {
    let store = Arc::new(CountContextReads::default());
    let official = Arc::new(AtomicBool::new(true));
    let resolver = Arc::new(FlagRoute {
        window: OFFICIAL_WINDOW,
        official: official.clone(),
    });
    let driver = Arc::new(Driver::default());
    let (agent, session) = session_with(
        driver.clone(),
        selection(OFFICIAL_MODEL, true, OFFICIAL_WINDOW),
        Some(store.clone()),
        resolver.clone(),
    )
    .await;
    let id = session.id().to_owned();
    session
        .submit("question".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let before = usage(&session).await;
    let record_tokens = record_tokens(&session, OFFICIAL_MODEL).await;
    agent.close().await.unwrap();

    official.store(false, Ordering::SeqCst);
    let builder = restored_builder(
        store.clone(),
        resolver.clone(),
        selection(OFFICIAL_MODEL, true, OFFICIAL_WINDOW),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver.clone()))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap();
    store.event_queries.lock().unwrap().clear();
    store.context_pages.lock().unwrap().clear();
    let restored = agent
        .restore_session(id.clone(), Default::default())
        .await
        .unwrap();
    let usage = restored
        .line("main")
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await
        .expect("the restored Session reports usage");
    assert_eq!(
        usage.estimated_input_tokens,
        before.estimated_input_tokens - record_tokens,
        "the restored count folds replay bytes by the route resolved now"
    );
    assert!(
        store.event_queries.lock().unwrap().is_empty(),
        "restoring saved usage reads no history events"
    );
    assert!(
        store.context_pages.lock().unwrap().is_empty(),
        "restoring saved usage folds no history"
    );
    agent.close().await.unwrap();

    official.store(true, Ordering::SeqCst);
    let builder = restored_builder(
        store.clone(),
        resolver,
        selection(OFFICIAL_MODEL, true, OFFICIAL_WINDOW),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap();
    let restored = agent.restore_session(id, Default::default()).await.unwrap();
    let usage = restored
        .line("main")
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await
        .expect("the restored Session reports usage on the replaying route");
    assert_eq!(
        usage.estimated_input_tokens, before.estimated_input_tokens,
        "the stored replay bytes are counted again when the resolved route replays"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_v5_usage_result_restores_and_compacts_under_v6() {
    let store = Arc::new(CountContextReads::default());
    let driver = Arc::new(Driver {
        record: false,
        ..Driver::default()
    });
    let (agent, session) = session_with(
        driver.clone(),
        selection("plain-a", false, OFFICIAL_WINDOW),
        Some(store.clone()),
        Arc::new(ProductContextModel),
    )
    .await;
    for text in ["x".repeat(600), "y".repeat(600)] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let before = usage(&session).await;
    let mut old = chain_events(&session, "main", ..)
        .await
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::Extension(data) if data.key() == "context-usage/recovered" => {
                Some(data.data().clone())
            }
            _ => None,
        })
        .expect("the Session saved a usage result");
    let epoch = old
        .get("epoch")
        .and_then(serde_json::Value::as_str)
        .expect("a saved epoch")
        .to_owned();
    old["schema"] = serde_json::Value::String("context-usage/v5".into());
    let totals = old
        .get_mut("current")
        .and_then(|current| current.get_mut("totals"))
        .and_then(serde_json::Value::as_object_mut)
        .expect("the saved totals");
    totals.remove("replay_bytes");
    if let Some(compression) = totals
        .get_mut("compression")
        .and_then(serde_json::Value::as_object_mut)
    {
        compression.remove("removed_replay_bytes");
        compression.remove("replacement_replay_bytes");
    }
    let id = session.id().to_owned();
    session
        .line_of("main")
        .unwrap()
        .timeline()
        .append(
            EventKind::Extension(ExtensionEvent::new("context-usage", "recovered", old).unwrap())
                .into(),
        )
        .unwrap();
    agent.close().await.unwrap();

    let builder = restored_builder(
        store.clone(),
        Arc::new(ProductContextModel),
        selection("plain-a", false, OFFICIAL_WINDOW),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver))?;
        root.provide(ProviderConnectionResolver(Arc::new(Local)))?;
        Ok(())
    })
    .await
    .unwrap();
    let restored = agent.restore_session(id, Default::default()).await.unwrap();
    let usage = restored
        .line("main")
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await
        .expect("v5 statistics restore under v6");
    assert_eq!(
        usage.estimated_input_tokens, before.estimated_input_tokens,
        "the v5 result keeps its saved count with zero replay bytes"
    );
    assert_eq!(
        usage_epoch(&restored).await,
        epoch,
        "reading a v5 result does not replace its epoch"
    );
    let result = compact_and_wait(&restored).await;
    assert!(
        matches!(result.outcome, ContextCompactionResult::Completed { .. }),
        "a v5 result stays usable across a compaction cut: {result:?}"
    );
    let after = restored
        .line("main")
        .unwrap()
        .service::<ContextPreparation>()
        .unwrap()
        .usage()
        .await;
    assert!(
        after.is_ok(),
        "the compacted v5 Session keeps usage available: {after:?}"
    );
    agent.close().await.unwrap();
}
