use crate::support;
use dim_agent_capabilities::{
    agent_loop::AgentLoop,
    defaults,
    defaults::adapters::{DefaultPrepareModelPlugin, EchoModel, MockTools},
    host::*,
    model_provider::{ModelProgress, ToolProgress},
    tool_registry::definition,
};
use dim_agent_runtime::testing::MinimalHost;
use dim_agent_runtime::testing::chain_events;
use dim_agent_runtime::*;
use dim_agent_types::*;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Plugin};
use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const FLOW_GUARD: Duration = Duration::from_secs(60);

fn builder(model: Arc<dyn ModelDriver>, tools: Arc<dyn ToolDriver>) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(model)))
        .session_value(Arc::new(ToolHost::new(tools)))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    builder
}

struct Rewrite {
    timeline: Key<Timeline>,
}
impl Rewrite {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            timeline: names.key()?,
        })
    }
}
impl DynPlugin for Rewrite {
    fn name(&self) -> &str {
        "Rewrite"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            dim_agent_runtime::testing::timeline_before(
                &timeline,
                ctx,
                "rewrite-model",
                &["model/call"],
                |mut draft| {
                    if let EventKind::ModelCall(call) = &mut draft.kind {
                        Arc::make_mut(&mut call.request).model_id = "final-model".into();
                    }
                    Ok(draft)
                },
            )?;
            Ok(Effect::Done)
        })
    }
}
struct RecordingModel(Arc<Mutex<Vec<Arc<ModelRequest>>>>);

struct TimelineHandle {
    timeline: Key<Timeline>,
    slot: Arc<Mutex<Option<Timeline>>>,
}
impl DynPlugin for TimelineHandle {
    fn name(&self) -> &str {
        "test.timeline-handle"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            *self.slot.lock().unwrap() = Some((*timeline).clone());
            Ok(Effect::Done)
        })
    }
}

struct OutputLimitedModel;
impl ModelDriver for OutputLimitedModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if request.config.as_ref().and_then(|config| config.max_tokens) == Some(16.0) {
            Box::pin(async {
                Ok(Box::pin(futures_util::stream::iter([
                    Ok(ModelChunk::MessageStart {
                        message_id: "limited".into(),
                    }),
                    Ok(ModelChunk::Text("partial output".into())),
                    Ok(ModelChunk::MessageStop {
                        message_id: "limited".into(),
                        reason: ModelStopReason::MaxTokens,
                    }),
                ])) as ModelStream)
            })
        } else {
            EchoModel.invoke(request, connection, cancel)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    CallAtMaxTokens,
    UnparseableCall,
    IncompleteCallAtStop,
    NothingAtMaxTokens,
    TextAtMaxTokens,
}

struct TruncatingModel {
    cut: Cut,
    cuts: usize,
    seen: std::sync::atomic::AtomicUsize,
}

fn malformed_call() -> HostError {
    HostError::Failed {
        message: "The provider sent a response Dim could not use: invalid arguments for tool \
                  'echo'."
            .into(),
        budget: None,
        kind: HostErrorKind::Other,
        model: Some(Box::new(ModelFailureFacts {
            http_rejection: false,
            kind: ModelFailureKind::MalformedResponse,
            reason: Some("invalid arguments for tool 'echo'".into()),
            status: None,
            provider_code: None,
            request_id: None,
            cause: Vec::new(),
            retry_after: None,
            attempts: 1,
            waited: std::time::Duration::ZERO,
            retry_after_stop: None,
            retry_forbidden: false,
        })),
        presentation: None,
    }
}

fn cut_chunks(cut: Cut) -> Vec<std::result::Result<ModelChunk, HostError>> {
    let start = ModelChunk::MessageStart {
        message_id: "cut".into(),
    };
    let announce = |chunks: &mut Vec<std::result::Result<ModelChunk, HostError>>| {
        chunks.push(Ok(ModelChunk::ToolStart {
            id: "call-1".into(),
            name: "echo".into(),
        }));
        chunks.push(Ok(ModelChunk::ToolArguments {
            id: "call-1".into(),
            name: "echo".into(),
            delta: "{\"text\":\"hel".into(),
        }));
    };
    let stop = |reason| {
        Some(Ok(ModelChunk::MessageStop {
            message_id: "cut".into(),
            reason,
        }))
    };
    let mut chunks = vec![Ok(start)];
    match cut {
        Cut::CallAtMaxTokens => {
            announce(&mut chunks);
            chunks.extend(stop(ModelStopReason::MaxTokens));
        }
        Cut::UnparseableCall => {
            announce(&mut chunks);
            chunks.push(Err(malformed_call()));
        }
        Cut::IncompleteCallAtStop => {
            announce(&mut chunks);
            chunks.extend(stop(ModelStopReason::ToolUse));
        }
        Cut::NothingAtMaxTokens => chunks.extend(stop(ModelStopReason::MaxTokens)),
        Cut::TextAtMaxTokens => {
            chunks.push(Ok(ModelChunk::Text("half an answer".into())));
            chunks.extend(stop(ModelStopReason::MaxTokens));
        }
    }
    chunks
}

impl ModelDriver for TruncatingModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let seen = self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if seen >= self.cuts {
            return EchoModel.invoke(request, connection, cancel);
        }
        let chunks = cut_chunks(self.cut);
        Box::pin(async move { Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream) })
    }
}

fn starts(events: &[std::sync::Arc<AgentEvent>]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ModelStart(_)))
        .count()
}

fn turn_outcome(events: &[std::sync::Arc<AgentEvent>]) -> Option<TurnOutcome> {
    events.iter().rev().find_map(|event| match &event.kind {
        EventKind::TurnEnd(data) => Some(data.outcome.clone()),
        _ => None,
    })
}

async fn run_cut(cut: Cut) -> (Vec<std::sync::Arc<AgentEvent>>, MinimalHost) {
    run_cuts(cut, 1).await
}

async fn run_cuts(cut: Cut, cuts: usize) -> (Vec<std::sync::Arc<AgentEvent>>, MinimalHost) {
    let model = TruncatingModel {
        cut,
        cuts,
        seen: std::sync::atomic::AtomicUsize::new(0),
    };
    let agent = MinimalHost::start(&builder(Arc::new(model), Arc::new(MockTools)))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("cut".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    (events, agent)
}

struct BlockingModel {
    arrived: Arc<tokio::sync::Notify>,
    gate: Arc<tokio::sync::Notify>,
    seen: std::sync::atomic::AtomicUsize,
}

impl ModelDriver for BlockingModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let seen = self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if seen > 0 {
            return EchoModel.invoke(request, connection, cancel);
        }
        let arrived = self.arrived.clone();
        let gate = self.gate.clone();
        Box::pin(async move {
            arrived.notify_waiters();
            gate.notified().await;
            let chunks = cut_chunks(Cut::UnparseableCall);
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

#[tokio::test]
async fn a_steer_applied_before_a_failed_step_takes_over_instead_of_continuing() {
    let arrived = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let model = BlockingModel {
        arrived: arrived.clone(),
        gate: gate.clone(),
        seen: std::sync::atomic::AtomicUsize::new(0),
    };
    let agent = MinimalHost::start(&builder(Arc::new(model), Arc::new(MockTools)))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let waiting = arrived.notified();
    session
        .submit("cut".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    waiting.await;
    session
        .submit("instead".into(), InputMode::Steer, "main")
        .await
        .unwrap();
    gate.notify_waiters();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        starts(&events),
        2,
        "the cut request and the steer's own request, no continuation"
    );
    assert!(matches!(
        turn_outcome(&events),
        Some(TurnOutcome::Completed { .. })
    ));
    agent.close().await.unwrap();
}

struct RecordingCutModel {
    cut: Cut,
    requests: Arc<std::sync::Mutex<Vec<Vec<String>>>>,
    seen: std::sync::atomic::AtomicUsize,
}

impl ModelDriver for RecordingCutModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let rendered: Vec<String> = request
            .messages
            .iter()
            .flat_map(|message| match &message.content {
                MessageContent::Parts(parts) => parts
                    .iter()
                    .map(|part| format!("{part:?}"))
                    .collect::<Vec<_>>(),
                MessageContent::Text(text) => vec![text.clone()],
            })
            .collect();
        self.requests.lock().unwrap().push(rendered);
        let seen = self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if seen > 0 {
            return EchoModel.invoke(request, connection, cancel);
        }
        let chunks = cut_chunks(self.cut);
        Box::pin(async move { Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream) })
    }
}

#[tokio::test]
async fn the_continuation_reads_the_closure_result_of_the_announced_call() {
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let model = RecordingCutModel {
        cut: Cut::CallAtMaxTokens,
        requests: requests.clone(),
        seen: std::sync::atomic::AtomicUsize::new(0),
    };
    let agent = MinimalHost::start(&builder(Arc::new(model), Arc::new(MockTools)))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("cut".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let rendered = requests.lock().unwrap().clone();
    assert_eq!(rendered.len(), 2, "the turn continued once");
    let second = &rendered[1];
    assert!(
        second
            .iter()
            .any(|part| part.contains("Tool was not executed")),
        "the continuation reads the per-call error: {second:?}"
    );
    assert!(
        second
            .iter()
            .any(|part| part.contains("call-1") && part.starts_with("ToolResult")),
        "the result is addressed to the announced call: {second:?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_incomplete_call_reports_a_malformed_response() {
    let (events, agent) = run_cuts(Cut::IncompleteCallAtStop, 2).await;
    let failure = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => match &data.outcome {
                ModelOutputOutcome::Failed {
                    failure: Some(failure),
                    ..
                } => Some(failure.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("a failed terminal carrying facts");
    assert_eq!(failure.kind, ModelFailureKind::MalformedResponse);
    assert!(
        failure
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("before its tool arguments were complete")),
        "{:?}",
        failure.reason
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_call_announced_and_never_executed_continues_the_turn_once() {
    for cut in [
        Cut::CallAtMaxTokens,
        Cut::UnparseableCall,
        Cut::IncompleteCallAtStop,
    ] {
        let (events, agent) = run_cut(cut).await;
        assert_eq!(starts(&events), 2, "{cut:?}: the turn continues once");
        assert!(matches!(
            turn_outcome(&events),
            Some(TurnOutcome::Completed { .. })
        ));
        let closed = events
            .iter()
            .position(|event| {
                matches!(&event.kind, EventKind::ToolResult(data) if data.call_event_id.is_none())
            })
            .expect("the announced call is closed");
        let second = events
            .iter()
            .enumerate()
            .filter(|(_, event)| matches!(event.kind, EventKind::ModelStart(_)))
            .nth(1)
            .map(|(index, _)| index)
            .expect("a second request");
        assert!(
            closed < second,
            "{cut:?}: the result precedes the continuation"
        );
        let ToolResultData { results, .. } = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::ToolResult(data) if data.call_event_id.is_none() => Some(data.clone()),
                _ => None,
            })
            .expect("closed calls");
        assert_eq!(results.len(), 1, "{cut:?}");
        assert_eq!(results[0].result.is_error, Some(true), "{cut:?}");
        assert!(
            matches!(&results[0].result.content, ToolContent::Text(text)
                if text.starts_with("Tool was not executed:")),
            "{cut:?}: {:?}",
            results[0].result.content
        );
        agent.close().await.unwrap();
    }
}

#[derive(Clone)]
struct AnnouncingFailure {
    failure: ModelFailureKind,
    vetoed: bool,
    seen: Arc<std::sync::atomic::AtomicUsize>,
}
impl ModelFailurePolicy for AnnouncingFailure {
    fn forbids_retry(&self, _: &HostError) -> bool {
        self.vetoed
    }
}
impl ResolveModelConnection for AnnouncingFailure {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async move {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Local,
                failure_policy: Some(Arc::new(self.clone())),
                recovery: None,
            })
        })
    }
}
impl ModelDriver for AnnouncingFailure {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        if self.seen.fetch_add(1, Ordering::SeqCst) > 0 {
            return EchoModel.invoke(request, connection, cancel);
        }
        let error = HostError::Failed {
            message: "fixture rejection".into(),
            budget: None,
            kind: HostErrorKind::Other,
            model: Some(Box::new(ModelFailureFacts {
                http_rejection: false,
                kind: self.failure,
                reason: Some("fixture rejection".into()),
                status: None,
                provider_code: None,
                request_id: None,
                cause: Vec::new(),
                retry_after: None,
                attempts: 1,
                waited: Duration::ZERO,
                retry_after_stop: None,
                retry_forbidden: false,
            })),
            presentation: None,
        };
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "announced".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "call-1".into(),
                    name: "echo".into(),
                }),
                Ok(ModelChunk::ToolArguments {
                    id: "call-1".into(),
                    name: "echo".into(),
                    delta: "{\"text\":\"hel".into(),
                }),
                Err(error),
            ])) as ModelStream)
        })
    }
}

struct AnnouncingHosts(AnnouncingFailure);
impl Plugin for AnnouncingHosts {
    type Deps = ();
    fn name(&self) -> &str {
        "test.announcing-failure"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide(ModelHost(Arc::new(self.0.clone())))?;
        ctx.provide(ProviderConnectionResolver(Arc::new(self.0.clone())))?;
        Ok(())
    }
}

async fn run_announcing_failure(
    failure: ModelFailureKind,
    vetoed: bool,
) -> (Vec<std::sync::Arc<AgentEvent>>, MinimalHost) {
    let model = AnnouncingFailure {
        failure,
        vetoed,
        seen: Default::default(),
    };
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install_with_process_model(&mut builder);
    let hosts = model.clone();
    builder.plugin(move |_| Ok(Box::new(AnnouncingHosts(hosts.clone()))));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("announced".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    (events, agent)
}

#[tokio::test]
async fn a_vetoed_failure_does_not_continue_the_turn() {
    let (events, agent) = run_announcing_failure(ModelFailureKind::ServerError, true).await;
    assert_eq!(starts(&events), 1, "the provider vetoed the continuation");
    assert!(matches!(
        turn_outcome(&events),
        Some(TurnOutcome::Failed { .. })
    ));
    let closed = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) if data.call_event_id.is_none() => Some(data.clone()),
            _ => None,
        })
        .expect("the announced call is closed");
    assert_eq!(closed.results.len(), 1);
    assert_eq!(closed.results[0].result.is_error, Some(true));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_failure_no_new_request_can_settle_ends_the_turn() {
    for kind in [
        ModelFailureKind::AuthRejected,
        ModelFailureKind::QuotaExhausted,
        ModelFailureKind::NotFound,
        ModelFailureKind::InvalidRequest,
        ModelFailureKind::ContentFiltered,
        ModelFailureKind::ContextTooLong,
    ] {
        let (events, agent) = run_announcing_failure(kind, false).await;
        assert_eq!(starts(&events), 1, "{kind:?}: no continuation");
        assert!(
            matches!(turn_outcome(&events), Some(TurnOutcome::Failed { .. })),
            "{kind:?}: {:?}",
            turn_outcome(&events)
        );
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_failure_a_new_request_can_settle_continues_the_turn() {
    for kind in [
        ModelFailureKind::Network,
        ModelFailureKind::RateLimited,
        ModelFailureKind::ServerError,
        ModelFailureKind::MalformedResponse,
        ModelFailureKind::Unknown,
    ] {
        let (events, agent) = run_announcing_failure(kind, false).await;
        assert_eq!(starts(&events), 2, "{kind:?}: the turn continues once");
        agent.close().await.unwrap();
    }
}

#[derive(Clone)]
struct QuietThenAnnounced {
    announced: Arc<AtomicBool>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    hold: Arc<AtomicBool>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}
impl QuietThenAnnounced {
    fn announced_stream() -> ModelStream {
        let error = Self::failure();
        Box::pin(futures_util::stream::iter(vec![
            Ok(ModelChunk::MessageStart {
                message_id: "announced".into(),
            }),
            Ok(ModelChunk::ToolStart {
                id: "call-1".into(),
                name: "echo".into(),
            }),
            Ok(ModelChunk::ToolArguments {
                id: "call-1".into(),
                name: "echo".into(),
                delta: "{\"text\":\"hel".into(),
            }),
            Err(error),
        ]))
    }
    fn failure() -> HostError {
        HostError::Failed {
            message: "fixture rejection".into(),
            budget: None,
            kind: HostErrorKind::Http {
                status: Some(503),
                code: None,
            },
            model: Some(Box::new(ModelFailureFacts {
                http_rejection: false,
                kind: ModelFailureKind::ServerError,
                reason: Some("fixture rejection".into()),
                status: Some(503),
                provider_code: None,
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
}
impl ModelDriver for QuietThenAnnounced {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let announce = call == 3 && !self.announced.swap(true, Ordering::SeqCst);
        if !announce {
            return Box::pin(async { Err(Self::failure()) });
        }
        if !self.hold.swap(false, Ordering::SeqCst) {
            return Box::pin(async { Ok(Self::announced_stream() as ModelStream) });
        }
        let entered = self.entered.clone();
        let release = self.release.clone();
        Box::pin(async move {
            entered.notify_one();
            tokio::select! {
                _ = cancel.cancelled() => Err(HostError::Cancelled("model cancelled".into())),
                _ = release.notified() => Ok(Self::announced_stream()),
            }
        })
    }
}
impl ResolveModelConnection for QuietThenAnnounced {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async move {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Local,
                failure_policy: None,
                recovery: None,
            })
        })
    }
}
struct QuietThenAnnouncedHosts(QuietThenAnnounced);
impl Plugin for QuietThenAnnouncedHosts {
    type Deps = ();
    fn name(&self) -> &str {
        "test.quiet-then-announced"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide(ModelHost(Arc::new(self.0.clone())))?;
        ctx.provide(ProviderConnectionResolver(Arc::new(self.0.clone())))?;
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn a_continuation_spends_the_rest_of_the_failed_request_chain() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install_with_process_model(&mut builder);
    let hosts = QuietThenAnnounced {
        announced: Arc::new(AtomicBool::new(false)),
        calls: calls.clone(),
        hold: Arc::new(AtomicBool::new(false)),
        entered: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
    };
    builder.plugin(move |_| Ok(Box::new(QuietThenAnnouncedHosts(hosts.clone()))));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("announced".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(starts(&events), 2, "the turn continues once");
    assert_eq!(calls.load(Ordering::SeqCst), 8, "one shared chain");
    let ends: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => match &data.outcome {
                ModelOutputOutcome::Failed {
                    failure: Some(failure),
                    ..
                } => Some(failure.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 2, "{ends:?}");
    assert_eq!(ends[0].attempts, 4, "{:?}", ends[0]);
    assert_eq!(ends[1].attempts, 8, "{:?}", ends[1]);
    assert!(
        ends[1].waited_ms > ends[0].waited_ms,
        "the continuation reports the chain's total wait: {:?}",
        ends[1]
    );
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_compaction_step_before_the_continuation_keeps_its_chain() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install_with_process_model(&mut builder);
    let hosts = QuietThenAnnounced {
        announced: Arc::new(AtomicBool::new(false)),
        calls: calls.clone(),
        hold: Arc::new(AtomicBool::new(true)),
        entered: entered.clone(),
        release: release.clone(),
    };
    builder.plugin(move |_| Ok(Box::new(QuietThenAnnouncedHosts(hosts.clone()))));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("announced".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    entered.notified().await;
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    release.notify_one();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(starts(&events), 2, "the turn continues once");
    assert_eq!(calls.load(Ordering::SeqCst), 8, "one shared chain");
    let ends: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => match &data.outcome {
                ModelOutputOutcome::Failed {
                    failure: Some(failure),
                    ..
                } => Some(failure.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 2, "{ends:?}");
    assert_eq!(ends[0].attempts, 4, "{:?}", ends[0]);
    assert_eq!(ends[1].attempts, 8, "{:?}", ends[1]);
    let terminal = events
        .iter()
        .position(|event| {
            matches!(
                &event.kind,
                EventKind::ModelOutputEnd(data)
                    if matches!(data.outcome, ModelOutputOutcome::Failed { .. })
            )
        })
        .expect("the failed request ends");
    let start = events
        .iter()
        .enumerate()
        .skip(terminal)
        .find(|(_, event)| matches!(event.kind, EventKind::ModelStart(_)))
        .map(|(index, _)| index)
        .expect("the continuation starts");
    let steps: Vec<_> = events[terminal + 1..start]
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(
        steps.len(),
        1,
        "the step's result resumes the turn: {steps:?}"
    );
    assert_eq!(steps[0].command, Some(command));
    assert!(matches!(
        steps[0].outcome,
        ContextCompactionResult::Failed { .. }
    ));
    let prepares: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(prepares.len(), 2, "one preparation per request");
    let chain = prepares[1]
        .failure_chain
        .as_ref()
        .expect("the resumed request carries the chain");
    assert_eq!(chain.from_request_id, prepares[0].request_id);
    assert_eq!(chain.attempts, ends[0].attempts);
    assert_eq!(chain.waited_ms, ends[0].waited_ms);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_second_truncated_call_settles_the_turn() {
    for (cut, expected) in [
        (Cut::UnparseableCall, false),
        (Cut::IncompleteCallAtStop, false),
        (Cut::CallAtMaxTokens, true),
    ] {
        let (events, agent) = run_cuts(cut, 2).await;
        assert_eq!(starts(&events), 2, "{cut:?}: the slot is spent once");
        match (turn_outcome(&events), expected) {
            (Some(TurnOutcome::Completed { reason }), true) => assert_eq!(reason, "output_limit"),
            (Some(TurnOutcome::Failed { .. }), false) => {}
            (other, _) => panic!("{cut:?}: {other:?}"),
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn an_output_limit_with_no_call_completes_the_turn() {
    for cut in [Cut::NothingAtMaxTokens, Cut::TextAtMaxTokens] {
        let (events, agent) = run_cut(cut).await;
        assert_eq!(starts(&events), 1, "{cut:?}: nothing to continue");
        assert!(
            matches!(&turn_outcome(&events), Some(TurnOutcome::Completed { reason })
                if reason == "output_limit"),
            "{cut:?}: {:?}",
            turn_outcome(&events)
        );
        assert!(
            events.iter().any(|event| matches!(&event.kind,
            EventKind::ModelOutputEnd(data) if matches!(
                &data.outcome,
                ModelOutputOutcome::Failed { failure: Some(failure), .. }
                    if failure.kind == ModelFailureKind::OutputLimit
            ))),
            "{cut:?}"
        );
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_max_tokens_turn_keeps_the_session_usable_with_a_larger_output_limit() {
    let agent = MinimalHost::start(&builder(Arc::new(OutputLimitedModel), Arc::new(MockTools)))
        .await
        .unwrap();
    let mut config = SessionConfig::default();
    config.model.config = Some(ModelConfig {
        max_tokens: Some(16.0),
        ..Default::default()
    });
    let mut model = config.model.clone();
    let session = agent
        .create_session(config, Default::default())
        .await
        .unwrap();
    session
        .submit("first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let history = chain_events(&session, "main", ..).await.unwrap();
    assert!(history.iter().any(|event| matches!(&event.kind,
        EventKind::ModelOutputEnd(ModelOutputEndData { outcome: ModelOutputOutcome::Failed { error, budget: None, presentation: Some(presentation), failure: Some(failure) }, .. })
        if error.contains(&model.provider_id) && error.contains(&model.model_id)
            && presentation.source == model.provider_id && presentation.reason == "max_tokens"
            && presentation.action.as_deref().is_some_and(|action| action.contains("output token limit"))
            && failure.kind == ModelFailureKind::OutputLimit
            && failure.reason.as_deref().is_some_and(|reason| reason.contains("max_tokens")))));
    assert!(matches!(
        &history
            .iter()
            .rev()
            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            .unwrap()
            .kind,
        EventKind::TurnEnd(TurnEndData {
            outcome: TurnOutcome::Completed { reason },
            ..
        }) if reason == "output_limit"
    ));
    model.config.as_mut().unwrap().max_tokens = Some(128.0);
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
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let history = chain_events(&session, "main", ..).await.unwrap();
    assert!(matches!(
        &history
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
    agent.close().await.unwrap();
}

struct LongFailure;
impl ModelDriver for LongFailure {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async {
            Err(HostError::failed(format!(
                "first line\n{}\nlast line",
                "x".repeat(1_000)
            )))
        })
    }
}

#[tokio::test]
async fn a_failure_without_facts_keeps_its_message_and_bounds_the_reason() {
    let agent = MinimalHost::start(&builder(Arc::new(LongFailure), Arc::new(MockTools)))
        .await
        .unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    session
        .submit("long failure".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let message = format!("first line\n{}\nlast line", "x".repeat(1_000));
    let ModelOutputOutcome::Failed {
        error,
        failure: Some(failure),
        ..
    } = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => Some(&data.outcome),
            _ => None,
        })
        .expect("a terminal model output")
    else {
        panic!("the terminal is not a failure");
    };
    assert_eq!(
        error, &message,
        "the host's message is passed through unchanged"
    );
    assert_eq!(failure.kind, ModelFailureKind::Unknown);
    let reason = failure.reason.as_deref().expect("a reason");
    assert!(!reason.contains('\n'), "{reason}");
    assert!(reason.chars().count() <= 300, "{reason}");
    assert!(reason.starts_with("first line "), "{reason}");
    agent.close().await.unwrap();
}

impl ModelDriver for RecordingModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: dim_agent_capabilities::host::ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        self.0.lock().unwrap().push(request.clone());
        EchoModel.invoke(
            request,
            dim_agent_capabilities::host::ModelConnection::Local,
            cancel,
        )
    }
}

struct BoundaryTools {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}
impl ToolDriver for BoundaryTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![definition(
            "boundary",
            "Hold the tool-result boundary",
            serde_json::json!({"type":"object","properties":{"image":{"type":"boolean"}}}),
        )]
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            self.entered.notify_one();
            tokio::select! {
                _ = cancel.cancelled() => Err(HostError::Cancelled("boundary cancelled".into())),
                _ = self.release.notified() => {
                    let mut result = ToolResult::text("boundary completed");
                    if call.input.get("image") == Some(&serde_json::Value::Bool(true)) {
                        result.content = ToolContent::Blocks(vec![tool_image("image/png", Some(TOOL_IMAGE), None)]);
                    }
                    Ok(result)
                },
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_and_append_enter_the_current_turn_at_tool_result_while_queue_waits() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let boundary = BoundaryTools {
            entered: entered.clone(),
            release: release.clone(),
        };
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(boundary),
        ))
        .await
        .unwrap();
        let session = agent.create_session(SessionConfig { tools: Some(vec!["boundary".into()]), permission_policy: dim_agent_runtime::PermissionPolicy { preset: dim_agent_runtime::PermissionPreset::FullAccess, ..Default::default() }, ..Default::default() }, Default::default()).await.unwrap();
        session.submit("tool:boundary {}".into(), InputMode::Queue, "main").await.unwrap();
        entered.notified().await;
        let queued = session.submit("next turn".into(), InputMode::Queue, "main").await.unwrap();
        let steered = session.submit("change current request".into(), InputMode::Steer, "main").await.unwrap();
        let appended = session.submit("extra current context".into(), InputMode::Append, "main").await.unwrap();
        let mut dispatch = session.dispatch_watch("main").unwrap();
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            let applied = events.iter().filter(|event| matches!(&event.kind,
                EventKind::InputApplied(data) if [&steered.id, &appended.id].contains(&&data.input_id))).count();
            if applied == 2 && dispatch.borrow().sequence >= events.last().unwrap().sequence {
                break;
            }
            dispatch.changed().await.unwrap();
        }
        assert!(!chain_events(&session, "main", ..).await.unwrap().iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == queued.id)));
        assert!(!chain_events(&session, "main", ..).await.unwrap().iter().any(|event| matches!(&event.kind,
            EventKind::InputConsumed(data) if [&queued.id, &steered.id, &appended.id].contains(&&data.input_id))));
        release.notify_one();
        session.idle("main").await.unwrap();
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        assert!(requests[1].messages.contains(&Arc::new(Message::text(Role::User, "change current request"))));
        assert!(requests[1].messages.contains(&Arc::new(Message::text(Role::User, "extra current context"))));
        assert!(!requests[1].messages.contains(&Arc::new(Message::text(Role::User, "next turn"))));
        assert!(requests[2].messages.contains(&Arc::new(Message::text(Role::User, "next turn"))));
        let events = chain_events(&session, "main", ..).await.unwrap();
        let applied = |id: &str| events.iter().find(|event| matches!(&event.kind, EventKind::InputConsumed(data) if data.input_id == id)).unwrap().sequence;
        let tool_result = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::ToolResult(_)))
            .unwrap()
            .sequence;
        let turn_end = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            .unwrap()
            .sequence;
        assert!(tool_result < applied(&steered.id));
        assert!(applied(&steered.id) < applied(&appended.id));
        assert!(applied(&appended.id) < turn_end);
        assert!(turn_end < applied(&queued.id));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
                .count(),
            2
        );
        agent.close().await.unwrap();
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_receives_the_committed_before_result_and_fixed_history() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut builder = builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(MockTools),
        );
        builder.require_feature(
            Feature::new("Rewrite").branch("Rewrite", |names| Ok(Box::new(Rewrite::new(names)?))),
        );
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
        let frozen = chain_events(&session, "main", ..).await.unwrap();
        session
            .submit("second".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests[0].model_id, "final-model");
        assert_eq!(
            requests[0].messages,
            vec![Arc::new(Message::text(Role::User, "first"))]
        );
        assert_eq!(requests[1].messages.len(), 3);
        assert_eq!(
            frozen
                .iter()
                .filter(|event| matches!(event.kind, EventKind::InputMessage(_)))
                .count(),
            1
        );
        let call = frozen
            .iter()
            .find(|event| matches!(event.kind, EventKind::ModelCall(_)))
            .unwrap();
        assert!(
            matches!(&call.kind, EventKind::ModelCall(data) if data.request.model_id == "final-model")
        );
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

struct DelayedTools {
    started: Arc<Notify>,
    cleaned: Arc<AtomicBool>,
}
impl ToolDriver for DelayedTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![definition(
            "delayed",
            "Test native cleanup",
            serde_json::json!({"type":"object"}),
        )]
    }
    fn execute(
        &self,
        _: ToolCall,
        _: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            self.started.notify_one();
            cancel.cancelled().await;
            tokio::time::sleep(Duration::from_millis(25)).await;
            self.cleaned.store(true, Ordering::SeqCst);
            Ok(ToolResult::text("native operation succeeded"))
        })
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_waits_for_native_cleanup_and_keeps_a_real_success() {
    tokio::time::timeout(FLOW_GUARD, async {
        let started = Arc::new(Notify::new()); let cleaned = Arc::new(AtomicBool::new(false));
        let tools = DelayedTools {
            started: started.clone(),
            cleaned: cleaned.clone(),
        };
        let agent = MinimalHost::start(&builder(Arc::new(EchoModel), Arc::new(tools)))
            .await
            .unwrap();
        let session = agent.create_session(SessionConfig { tools: Some(vec!["delayed".into()]), permission_policy: dim_agent_runtime::PermissionPolicy { preset: dim_agent_runtime::PermissionPreset::FullAccess, ..Default::default() }, ..SessionConfig::default() }, Default::default()).await.unwrap();
        session.submit("tool:delayed {}".into(), InputMode::Queue, "main").await.unwrap();
        started.notified().await;
        session.stop("main", "stop".into()).await.unwrap();
        assert!(cleaned.load(Ordering::SeqCst));
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|event| matches!(&event.kind, EventKind::ToolResult(data) if data.results[0].result.content == ToolContent::Text("native operation succeeded".into()) && data.results[0].result.is_error.is_none())));
        assert!(matches!(
            events
                .iter()
                .rev()
                .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                .unwrap()
                .kind,
            EventKind::TurnEnd(TurnEndData {
                outcome: TurnOutcome::Cancelled { .. },
                ..
            })
        ));
        agent.close().await.unwrap();
    }).await.unwrap();
}

struct BrokenStream {
    cleaned: Arc<AtomicBool>,
}
impl ModelDriver for BrokenStream {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: dim_agent_capabilities::host::ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let cleaned = self.cleaned.clone();
        Box::pin(async move {
            let stream = futures_util::stream::unfold(
                (0, cancel, cleaned),
                |(stage, cancel, cleaned)| async move {
                    match stage {
                        0 | 1 => Some((
                            Ok(ModelChunk::MessageStart {
                                message_id: "duplicate".into(),
                            }),
                            (stage + 1, cancel, cleaned),
                        )),
                        _ => {
                            cancel.cancelled().await;
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            cleaned.store(true, Ordering::SeqCst);
                            None
                        }
                    }
                },
            );
            Ok(Box::pin(stream) as ModelStream)
        })
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_model_stream_is_cancelled_and_drained_before_settlement() {
    tokio::time::timeout(FLOW_GUARD, async {
        let cleaned = Arc::new(AtomicBool::new(false));
        let agent = MinimalHost::start(&builder(
            Arc::new(BrokenStream {
                cleaned: cleaned.clone(),
            }),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("hello".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        assert!(cleaned.load(Ordering::SeqCst));
        assert!(matches!(
            chain_events(&session, "main", ..)
                .await
                .unwrap()
                .iter()
                .rev()
                .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                .unwrap()
                .kind,
            EventKind::TurnEnd(TurnEndData {
                outcome: TurnOutcome::Failed { .. },
                ..
            })
        ));
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mock_hosts_enforce_the_declared_output_byte_limit() {
    use dim_agent_capabilities::defaults::adapters::MAX_MOCK_OUTPUT_BYTES;
    use futures_util::StreamExt;
    let request = Arc::new(ModelRequest::new(
        "mock",
        "echo",
        vec![Message::text(
            Role::User,
            "x".repeat(MAX_MOCK_OUTPUT_BYTES - 6),
        )],
    ));
    let chunks = EchoModel
        .invoke(
            request,
            dim_agent_capabilities::host::ModelConnection::Local,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(chunks.iter().any(
        |chunk| matches!(chunk, Ok(ModelChunk::Text(text)) if text.len() == MAX_MOCK_OUTPUT_BYTES)
    ));
    let request = Arc::new(ModelRequest::new(
        "mock",
        "echo",
        vec![Message::text(
            Role::User,
            "x".repeat(MAX_MOCK_OUTPUT_BYTES - 5),
        )],
    ));
    assert!(
        EchoModel
            .invoke(
                request,
                dim_agent_capabilities::host::ModelConnection::Local,
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    for name in ["echo", "wait"] {
        for size in [MAX_MOCK_OUTPUT_BYTES, MAX_MOCK_OUTPUT_BYTES + 1] {
            let mut input = JsonObject::new();
            input.insert("text".into(), serde_json::Value::String("x".repeat(size)));
            if name == "wait" {
                input.insert("millis".into(), serde_json::Value::from(0));
            }
            let result = MockTools
                .execute(
                    ToolCall {
                        id: "limit".into(),
                        name: name.into(),
                        input,
                    },
                    ToolExecutionContext {
                        turn_id: "turn".into(),
                        request_id: "request".into(),
                        branch_id: "main".into(),
                        env_cwd: None,
                    },
                    CancellationToken::new(),
                )
                .await;
            if size == MAX_MOCK_OUTPUT_BYTES {
                assert!(
                    matches!(result.unwrap().content, ToolContent::Text(text) if text.len() == size)
                );
            } else {
                assert!(
                    matches!(result, Err(HostError::Failed { message, .. }) if message == "Mock tool output exceeds 1 MiB")
                );
            }
        }
    }
}

#[derive(Clone)]
struct RecoveryProbe {
    mode: u8,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    recovered: Arc<std::sync::atomic::AtomicUsize>,
    refreshed_attempts: Arc<std::sync::atomic::AtomicUsize>,
    rejected: Arc<std::sync::atomic::AtomicUsize>,
    drained: Arc<AtomicBool>,
    resume: Option<Arc<Notify>>,
}
impl RecoveryProbe {
    fn connection(&self) -> ResolvedModelConnection {
        ResolvedModelConnection {
            connection: ModelConnection::Local,
            failure_policy: Some(Arc::new(self.clone())),
            recovery: (self.mode != 13)
                .then(|| Arc::new(self.clone()) as Arc<dyn RecoverModelConnection>),
        }
    }
    fn failure(&self, status: u16, retry_after: Option<Duration>) -> HostError {
        let kind = match status {
            401 | 403 => ModelFailureKind::AuthRejected,
            402 => ModelFailureKind::QuotaExhausted,
            404 => ModelFailureKind::NotFound,
            408 | 500..=599 => ModelFailureKind::ServerError,
            413 => ModelFailureKind::InvalidRequest,
            429 => ModelFailureKind::RateLimited,
            400..=499 => ModelFailureKind::InvalidRequest,
            _ => ModelFailureKind::Unknown,
        };
        self.failure_kind(kind, Some(status), retry_after)
    }
    fn failure_kind(
        &self,
        kind: ModelFailureKind,
        status: Option<u16>,
        retry_after: Option<Duration>,
    ) -> HostError {
        HostError::Failed {
            message: "fixture rejection".into(),
            budget: None,
            kind: match status {
                Some(status) => HostErrorKind::Http {
                    status: Some(status),
                    code: None,
                },
                None => HostErrorKind::Transport,
            },
            model: Some(Box::new(ModelFailureFacts {
                http_rejection: false,
                kind,
                reason: Some("fixture rejection".into()),
                status,
                provider_code: None,
                request_id: Some("fixture-request".into()),
                cause: Vec::new(),
                retry_after,
                attempts: 1,
                waited: Duration::ZERO,
                retry_after_stop: None,
                retry_forbidden: false,
            })),
            presentation: None,
        }
    }
}
impl ResolveModelConnection for RecoveryProbe {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async move { Ok(self.connection()) })
    }
}
impl RecoverModelConnection for RecoveryProbe {
    fn authorize_attempt<'a>(
        &'a self,
        _: &'a ModelRequest,
        _: CancellationToken,
    ) -> Option<HostFuture<'a, ()>> {
        if self.mode == 36 {
            self.refreshed_attempts.fetch_add(1, Ordering::SeqCst);
        }
        if self.mode == 35 && self.recovered.load(Ordering::SeqCst) > 0 {
            return Some(Box::pin(async {
                Err(HostError::failed("expired original credential"))
            }));
        }
        None
    }
    fn rejection(&self, error: &HostError, phase: CredentialRecoveryPhase) -> CredentialRejection {
        if self.mode == 20 {
            return CredentialRejection::Recoverable;
        }
        if !matches!(
            error,
            HostError::Failed {
                kind: HostErrorKind::Http {
                    status: Some(401),
                    ..
                },
                ..
            }
        ) {
            return CredentialRejection::Unrelated;
        }
        match phase {
            CredentialRecoveryPhase::Initial => CredentialRejection::Recoverable,
            CredentialRecoveryPhase::Recovered => CredentialRejection::Terminal,
        }
    }
    fn recover(&self, cancel: CancellationToken) -> HostFuture<'_, RecoveredModelConnection> {
        Box::pin(async move {
            self.recovered.fetch_add(1, Ordering::SeqCst);
            if self.mode == 1 {
                assert!(self.drained.load(Ordering::SeqCst));
            }
            if self.mode == 6 {
                cancel.cancel();
            }
            if self.mode == 33 {
                return Err(HostError::failed("fixture credential refresh failed"));
            }
            let mut replacement = self.clone();
            if self.mode == 35 {
                replacement.mode = 36;
            }
            Ok(RecoveredModelConnection {
                connection: ModelConnection::Local,
                recovery: Arc::new(replacement),
            })
        })
    }
    fn finish_rejected(&self, _: CancellationToken) -> HostFuture<'_, ()> {
        Box::pin(async move {
            self.rejected.fetch_add(1, Ordering::SeqCst);
            if self.mode == 34 {
                return Err(HostError::failed("fixture credential settlement failed"));
            }
            Ok(())
        })
    }
}
impl ModelFailurePolicy for RecoveryProbe {
    fn forbids_retry(&self, error: &HostError) -> bool {
        self.mode == 13
            || matches!(error, HostError::Failed {
            kind: HostErrorKind::Http { code: Some(code), .. }, ..
        } if code == "fixture_veto")
    }
    fn presentation(&self, _: &HostError) -> Option<ProviderPresentation> {
        Some(ProviderPresentation {
            source: "fixture_provider".into(),
            reason: "unknown_error".into(),
            action: None,
            request_id: None,
            server_message: None,
        })
    }
}
impl ModelDriver for RecoveryProbe {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            assert!(
                !cancel.is_cancelled(),
                "retry inherited failed attempt cancellation"
            );
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if call == 1
                && let Some(resume) = &self.resume
            {
                resume.notified().await;
            }
            if call > 0 && !matches!(self.mode, 4 | 7 | 8 | 12 | 15..=20 | 23..=34) {
                return EchoModel.invoke(request, connection, cancel).await;
            }
            let special = match self.mode {
                24 if call < 7 => Some(self.failure_kind(ModelFailureKind::Network, None, None)),
                25 => Some(self.failure_kind(ModelFailureKind::ServerError, Some(503), None)),
                26 => Some(self.failure_kind(ModelFailureKind::MalformedResponse, None, None)),
                27 if call == 0 => Some(self.failure_kind(ModelFailureKind::Network, None, None)),
                27 if call < 3 => {
                    Some(self.failure_kind(ModelFailureKind::MalformedResponse, None, None))
                }
                28 => Some(self.failure_kind(
                    ModelFailureKind::ServerError,
                    Some(503),
                    Some(Duration::from_secs(45)),
                )),
                29 => Some(self.failure_kind(
                    ModelFailureKind::ServerError,
                    Some(503),
                    Some(Duration::from_secs(400)),
                )),
                30 => Some(self.failure_kind(
                    ModelFailureKind::ServerError,
                    Some(503),
                    Some(Duration::from_secs(100)),
                )),
                31 => Some(self.failure_kind(
                    ModelFailureKind::AuthRejected,
                    Some(401),
                    Some(Duration::from_secs(30)),
                )),
                32 if call == 0 => Some(self.failure_kind(
                    ModelFailureKind::ServerError,
                    Some(503),
                    Some(Duration::from_secs(5)),
                )),
                32 if call == 1 => {
                    Some(self.failure_kind(ModelFailureKind::ServerError, Some(503), None))
                }
                33 if call == 0 => {
                    Some(self.failure_kind(ModelFailureKind::ServerError, Some(503), None))
                }
                33 if call == 1 => {
                    Some(self.failure_kind(ModelFailureKind::AuthRejected, Some(401), None))
                }
                _ => None,
            };
            if let Some(error) = special {
                return Err(error);
            }
            if matches!(self.mode, 24 | 27) || (self.mode == 32 && call > 1) {
                return EchoModel.invoke(request, connection, cancel).await;
            }
            let status = match self.mode {
                20 => 403,
                16 if call < 2 => 503,
                19 if call == 0 => 503,
                17 | 23 if call > 0 => 503,
                5 | 7 | 12 | 13 | 22 => 503,
                8 if call > 0 => 429,
                9..=11 | 14 => 529,
                _ => 401,
            };
            let mut error = if self.mode >= 7 {
                self.failure(
                    status,
                    match self.mode {
                        12 | 14 | 17 | 22 => Some(Duration::from_secs(40)),
                        21 => Some(Duration::from_secs(61)),
                        23 if call > 0 => Some(Duration::from_secs(60)),
                        _ => None,
                    },
                )
            } else {
                HostError::classified(
                    HostErrorKind::Http {
                        status: Some(status),
                        code: None,
                    },
                    "fixture rejection",
                )
            };
            if self.mode == 15
                && call > 0
                && let HostError::Failed {
                    kind: HostErrorKind::Http { code, .. },
                    ..
                } = &mut error
            {
                *code = Some("fixture_veto".into());
            }
            if !matches!(self.mode, 1..=3 | 9..=11) && !(self.mode == 18 && call > 0) {
                return Err(error);
            }
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: "first".into(),
            })];
            if self.mode == 2 || self.mode == 18 {
                chunks.push(Ok(ModelChunk::Text("already published".into())));
            }
            if self.mode == 3 {
                chunks.push(Ok(ModelChunk::Usage(
                    serde_json::from_value(
                        serde_json::json!({"promptTokens":7,"completionTokens":2,"totalTokens":9}),
                    )
                    .unwrap(),
                )));
            }
            if self.mode == 10 {
                chunks.push(Ok(ModelChunk::Usage(
                    serde_json::from_value(
                        serde_json::json!({"promptTokens":7,"completionTokens":0,"totalTokens":7}),
                    )
                    .unwrap(),
                )));
            }
            if self.mode == 11 {
                chunks.extend([
                    Ok(ModelChunk::ToolStart {
                        id: "partial".into(),
                        name: "echo".into(),
                    }),
                    Ok(ModelChunk::ToolArguments {
                        id: "partial".into(),
                        name: "echo".into(),
                        delta: "{\"text\":".into(),
                    }),
                ]);
            }
            chunks.push(Err(error));
            let drained = self.drained.clone();
            let stream = futures_util::stream::unfold(
                (chunks.into_iter(), cancel, drained),
                |(mut chunks, cancel, drained)| async move {
                    if let Some(chunk) = chunks.next() {
                        return Some((chunk, (chunks, cancel, drained)));
                    }
                    cancel.cancelled().await;
                    drained.store(true, Ordering::SeqCst);
                    None
                },
            );
            Ok(Box::pin(stream) as ModelStream)
        })
    }
}
struct RecoveryHosts(RecoveryProbe);
impl Plugin for RecoveryHosts {
    type Deps = ();
    fn name(&self) -> &str {
        "test.recovery.hosts"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide(ModelHost(Arc::new(self.0.clone())))?;
        ctx.provide(ProviderConnectionResolver(Arc::new(self.0.clone())))?;
        Ok(())
    }
}

struct ChainHook {
    timeline: Key<Timeline>,
    kind: &'static str,
    chain: FailureChain,
}
impl ChainHook {
    fn new(names: &Names<'_>, kind: &'static str, chain: FailureChain) -> rutis::Result<Self> {
        Ok(Self {
            timeline: names.key()?,
            kind,
            chain,
        })
    }
}
impl DynPlugin for ChainHook {
    fn name(&self) -> &str {
        "test.failure-chain"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let chain = self.chain.clone();
            dim_agent_runtime::testing::timeline_before(
                &timeline,
                ctx,
                "attach-failure-chain",
                &[self.kind],
                move |mut draft| {
                    match &mut draft.kind {
                        EventKind::ContextPrepare(data) => data.failure_chain = Some(chain.clone()),
                        EventKind::ModelCall(call) => call.failure_chain = Some(chain.clone()),
                        _ => {}
                    }
                    Ok(draft)
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

async fn recovery_agent(
    mode: u8,
    resume: Option<Arc<Notify>>,
) -> (MinimalHost, dim_agent_runtime::Session, RecoveryProbe) {
    recovery_agent_with(mode, resume, None).await
}

async fn recovery_agent_with(
    mode: u8,
    resume: Option<Arc<Notify>>,
    chain: Option<(&'static str, FailureChain)>,
) -> (MinimalHost, dim_agent_runtime::Session, RecoveryProbe) {
    let probe = RecoveryProbe {
        mode,
        calls: Default::default(),
        recovered: Default::default(),
        refreshed_attempts: Default::default(),
        rejected: Default::default(),
        drained: Default::default(),
        resume,
    };
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install_with_process_model(&mut builder);
    let hosts = probe.clone();
    builder.plugin(move |_| Ok(Box::new(RecoveryHosts(hosts.clone()))));
    if let Some((kind, chain)) = chain {
        builder.require_feature(
            Feature::new("FailureChain").branch("FailureChain", move |names| {
                Ok(Box::new(ChainHook::new(names, kind, chain.clone())?))
            }),
        );
    }
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    (agent, session, probe)
}

async fn model_failure(session: &dim_agent_runtime::Session) -> ModelFailure {
    let events = chain_events(session, "main", ..).await.unwrap();
    events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(ModelOutputEndData {
                outcome:
                    ModelOutputOutcome::Failed {
                        failure: Some(failure),
                        ..
                    },
                ..
            }) => Some(failure.as_ref().clone()),
            _ => None,
        })
        .expect("a failed model output with facts")
}

#[tokio::test(start_paused = true)]
async fn context_preparation_copies_a_failure_chain_into_the_call() {
    let chain = FailureChain {
        from_request_id: "request-before".into(),
        attempts: 2,
        waited_ms: 1_500,
    };
    let (agent, session, _) =
        recovery_agent_with(0, None, Some(("context/prepare", chain.clone()))).await;
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let prepare = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextPrepare(data) => Some(data),
            _ => None,
        })
        .expect("a committed preparation");
    assert_eq!(prepare.failure_chain.as_ref(), Some(&chain));
    let call = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(data),
            _ => None,
        })
        .expect("a committed call");
    assert_eq!(call.failure_chain.as_ref(), Some(&chain));
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_continuation_continues_its_failure_chain_retry_budget() {
    let chain = FailureChain {
        from_request_id: "request-before".into(),
        attempts: 5,
        waited_ms: 0,
    };
    let (agent, session, probe) = recovery_agent_with(25, None, Some(("model/call", chain))).await;
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    let failure = model_failure(&session).await;
    assert_eq!(failure.kind, ModelFailureKind::ServerError);
    assert_eq!(failure.attempts, 8);
    assert!((2_400..=3_000).contains(&failure.waited_ms), "{failure:?}");
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_spent_failure_chain_settles_without_a_call() {
    let chain = FailureChain {
        from_request_id: "request-before".into(),
        attempts: 8,
        waited_ms: 70_000,
    };
    let (agent, session, probe) = recovery_agent_with(25, None, Some(("model/call", chain))).await;
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (error, failure) = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(ModelOutputEndData {
                outcome:
                    ModelOutputOutcome::Failed {
                        error,
                        failure: Some(failure),
                        ..
                    },
                ..
            }) => Some((error, failure)),
            _ => None,
        })
        .expect("a failed model output with facts");
    assert_eq!(error, "the failure chain's retry budget is spent");
    assert_eq!(failure.kind, ModelFailureKind::Unknown);
    assert_eq!(failure.attempts, 8);
    assert_eq!(failure.waited_ms, 70_000);
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_continuation_waits_no_longer_than_the_chain_budget_left() {
    let chain = FailureChain {
        from_request_id: "request-before".into(),
        attempts: 5,
        waited_ms: 299_000,
    };
    let (agent, session, probe) = recovery_agent_with(25, None, Some(("model/call", chain))).await;
    let started = tokio::time::Instant::now();
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    let slept = started.elapsed();
    assert!(
        slept >= Duration::from_millis(800) && slept <= Duration::from_secs(1),
        "{slept:?}"
    );
    let failure = model_failure(&session).await;
    assert_eq!(failure.attempts, 7);
    assert!(
        (299_800..=300_000).contains(&failure.waited_ms),
        "{failure:?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_failed_credential_refresh_keeps_the_chain_totals() {
    let chain = FailureChain {
        from_request_id: "request-before".into(),
        attempts: 5,
        waited_ms: 1_500,
    };
    let (agent, session, probe) = recovery_agent_with(33, None, Some(("model/call", chain))).await;
    let started = tokio::time::Instant::now();
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    assert_eq!(probe.recovered.load(Ordering::SeqCst), 1);
    let slept = started.elapsed();
    assert!(
        slept >= Duration::from_millis(800) && slept <= Duration::from_secs(1),
        "{slept:?}"
    );
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (error, failure) = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(ModelOutputEndData {
                outcome:
                    ModelOutputOutcome::Failed {
                        error,
                        failure: Some(failure),
                        ..
                    },
                ..
            }) => Some((error, failure)),
            _ => None,
        })
        .expect("a failed model output with facts");
    assert_eq!(error, "fixture credential refresh failed");
    assert_eq!(failure.kind, ModelFailureKind::Unknown);
    assert_eq!(failure.attempts, 7);
    assert!((2_300..=2_500).contains(&failure.waited_ms), "{failure:?}");
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_failed_credential_settlement_keeps_the_chain_totals() {
    let chain = FailureChain {
        from_request_id: "request-before".into(),
        attempts: 5,
        waited_ms: 1_500,
    };
    let (agent, session, probe) = recovery_agent_with(34, None, Some(("model/call", chain))).await;
    session
        .submit("continue".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    assert_eq!(probe.recovered.load(Ordering::SeqCst), 1);
    assert_eq!(probe.rejected.load(Ordering::SeqCst), 1);
    let events = chain_events(&session, "main", ..).await.unwrap();
    let (error, failure) = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(ModelOutputEndData {
                outcome:
                    ModelOutputOutcome::Failed {
                        error,
                        failure: Some(failure),
                        ..
                    },
                ..
            }) => Some((error, failure)),
            _ => None,
        })
        .expect("a failed model output with facts");
    assert_eq!(error, "fixture credential settlement failed");
    assert_eq!(failure.kind, ModelFailureKind::Unknown);
    assert_eq!(failure.attempts, 7);
    assert_eq!(failure.waited_ms, 1_500);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn process_model_recovery_respects_output_cleanup_and_cancellation() {
    tokio::time::timeout(FLOW_GUARD, async {
        for mode in 0..=6 {
            let probe = RecoveryProbe {
                mode,
                calls: Default::default(),
                recovered: Default::default(),
                refreshed_attempts: Default::default(),
                rejected: Default::default(),
                drained: Default::default(),
                resume: None,
            };
            let mut builder = AgentBuilder::new(AgentConfig::default());
            builder
                .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
                .session_value(Arc::new(
                    dim_agent_capabilities::history::HistoryRenderer::default(),
                ))
                .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
                .session_value(Arc::new(ContextModelHost(None)))
                .session_value(Arc::new(CompactionStrategyHost(None)))
                .require_feature(
                    Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                        Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                    }),
                );
            defaults::install_with_process_model(&mut builder);
            let hosts = probe.clone();
            builder.plugin(move |_| Ok(Box::new(RecoveryHosts(hosts.clone()))));
            let agent = MinimalHost::start(&builder).await.unwrap();
            let session = agent
                .create_session(SessionConfig::default(), Default::default())
                .await
                .unwrap();
            session
                .submit("hello".into(), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let events = chain_events(&session, "main", ..).await.unwrap();
            let ends: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::ModelOutputEnd(end) => Some(end),
                    _ => None,
                })
                .collect();
            assert_eq!(ends.len(), 1, "mode {mode}");
            assert_eq!(
                matches!(ends[0].outcome, ModelOutputOutcome::Completed { .. }),
                mode <= 1,
                "mode {mode}"
            );
            assert_eq!(
                probe.calls.load(Ordering::SeqCst),
                if matches!(mode, 0 | 1 | 4) { 2 } else { 1 },
                "mode {mode}"
            );
            assert_eq!(
                probe.recovered.load(Ordering::SeqCst),
                usize::from(matches!(mode, 0 | 1 | 4 | 6)),
                "mode {mode}"
            );
            assert_eq!(
                probe.rejected.load(Ordering::SeqCst),
                usize::from(mode == 4),
                "mode {mode}"
            );
            if mode == 2 {
                let text: Vec<_> = events
                    .iter()
                    .filter_map(|event| match &event.kind {
                        EventKind::Text(data) => Some(data.delta.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, ["already published"]);
            }
            if matches!(mode, 1..=3) {
                assert!(probe.drained.load(Ordering::SeqCst));
            }
            agent.close().await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn transient_retries_are_bounded_and_stop_after_irreversible_output() {
    tokio::time::timeout(Duration::from_secs(600), async {
        for (mode, expected_calls, expected_refresh, expected_rejected, completed, continues) in [
            (7, 8, 0, 0, false, false),
            (8, 8, 1, 0, false, false),
            (9, 2, 0, 0, true, false),
            (10, 1, 0, 0, false, false),
            (11, 1, 0, 0, false, true),
            (13, 1, 0, 0, false, false),
            (15, 2, 1, 1, false, false),
            (16, 4, 1, 1, false, false),
            (18, 2, 1, 1, false, false),
            (19, 3, 1, 1, false, false),
            (20, 2, 1, 0, false, false),
        ] {
            let probe = RecoveryProbe {
                mode,
                calls: Default::default(),
                recovered: Default::default(),
                refreshed_attempts: Default::default(),
                rejected: Default::default(),
                drained: Default::default(),
                resume: None,
            };
            let mut builder = AgentBuilder::new(AgentConfig::default());
            builder
                .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
                .session_value(Arc::new(
                    dim_agent_capabilities::history::HistoryRenderer::default(),
                ))
                .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
                .session_value(Arc::new(ContextModelHost(None)))
                .session_value(Arc::new(CompactionStrategyHost(None)))
                .require_feature(
                    Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                        Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                    }),
                );
            defaults::install_with_process_model(&mut builder);
            let hosts = probe.clone();
            builder.plugin(move |_| Ok(Box::new(RecoveryHosts(hosts.clone()))));
            let agent = MinimalHost::start(&builder).await.unwrap();
            let session = agent
                .create_session(SessionConfig::default(), Default::default())
                .await
                .unwrap();
            session
                .submit("retry contract".into(), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();

            assert_eq!(
                probe.calls.load(Ordering::SeqCst),
                expected_calls + usize::from(continues),
                "mode {mode}: the failed request's calls plus its continuation"
            );
            assert_eq!(
                probe.recovered.load(Ordering::SeqCst),
                expected_refresh,
                "mode {mode}"
            );
            assert_eq!(
                probe.rejected.load(Ordering::SeqCst),
                expected_rejected,
                "mode {mode}"
            );
            let events = chain_events(&session, "main", ..).await.unwrap();
            let ends: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::ModelOutputEnd(end) => Some(&end.outcome),
                    _ => None,
                })
                .collect();
            assert_eq!(ends.len(), 1 + usize::from(continues), "mode {mode}");
            if !completed {
                let ModelOutputOutcome::Failed {
                    error,
                    failure: Some(failure),
                    ..
                } = ends[0]
                else {
                    panic!("mode {mode}: {ends:?}");
                };
                let expected_kind = match mode {
                    7 | 10 | 11 | 13 => ModelFailureKind::ServerError,
                    8 => ModelFailureKind::RateLimited,
                    _ => ModelFailureKind::AuthRejected,
                };
                assert_eq!(failure.kind, expected_kind, "mode {mode}");
                assert_eq!(
                    failure.retry_forbidden,
                    matches!(mode, 13 | 15),
                    "mode {mode}"
                );
                assert_eq!(usize::from(failure.attempts), expected_calls, "mode {mode}");
                if matches!(mode, 7 | 8 | 16 | 19) {
                    assert!(failure.waited_ms > 0, "mode {mode}");
                } else {
                    assert_eq!(failure.waited_ms, 0, "mode {mode}");
                }
                assert_eq!(error.as_str(), "fixture rejection", "mode {mode}");
                if !continues {
                    let turn_error = events.iter().find_map(|event| match &event.kind {
                        EventKind::TurnEnd(TurnEndData {
                            outcome: TurnOutcome::Failed { error },
                            ..
                        }) => Some(error.as_str()),
                        _ => None,
                    });
                    assert_eq!(turn_error, Some(error.as_str()), "mode {mode}");
                }
                assert!(
                    matches!(ends[0], ModelOutputOutcome::Failed {
                    presentation: Some(value), ..
                } if value.reason == "unknown_error"),
                    "mode {mode}"
                );
            }
            assert_eq!(
                matches!(ends[0], ModelOutputOutcome::Completed { .. }),
                completed,
                "mode {mode}"
            );
            agent.close().await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_to_retry_obeys_stop_and_provider_reload() {
    tokio::time::timeout(FLOW_GUARD, async {
        for (mode, action) in [14, 22]
            .into_iter()
            .flat_map(|mode| ["stop", "reload"].map(|action| (mode, action)))
        {
            let probe = RecoveryProbe {
                mode,
                calls: Default::default(),
                recovered: Default::default(),
                refreshed_attempts: Default::default(),
                rejected: Default::default(),
                drained: Default::default(),
                resume: None,
            };
            let mut builder = AgentBuilder::new(AgentConfig::default());
            builder
                .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
                .session_value(Arc::new(
                    dim_agent_capabilities::history::HistoryRenderer::default(),
                ))
                .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
                .session_value(Arc::new(ContextModelHost(None)))
                .session_value(Arc::new(CompactionStrategyHost(None)))
                .require_feature(
                    Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                        Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                    }),
                );
            defaults::install_with_process_model(&mut builder);
            let hosts = probe.clone();
            builder.plugin(move |_| Ok(Box::new(RecoveryHosts(hosts.clone()))));
            let agent = MinimalHost::start(&builder).await.unwrap();
            let session = agent
                .create_session(SessionConfig::default(), Default::default())
                .await
                .unwrap();
            session
                .submit("wait before retry".into(), InputMode::Queue, "main")
                .await
                .unwrap();
            while probe.calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            tokio::task::yield_now().await;

            match action {
                "stop" => {
                    session.stop("main", "user stopped".into()).await.unwrap();
                }
                "reload" => agent.loader().restart("test.recovery.hosts").await.unwrap(),
                _ => unreachable!(),
            }
            session.idle("main").await.unwrap();
            assert_eq!(probe.recovered.load(Ordering::SeqCst), 0);
            assert_eq!(probe.rejected.load(Ordering::SeqCst), 0);
            let events = chain_events(&session, "main", ..).await.unwrap();
            match action {
                "stop" => {
                    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
                    let outcomes: Vec<_> = events
                        .iter()
                        .filter_map(|event| match &event.kind {
                            EventKind::ModelOutputEnd(data) => Some(&data.outcome),
                            _ => None,
                        })
                        .collect();
                    assert!(
                        matches!(
                            outcomes.as_slice(),
                            [ModelOutputOutcome::Cancelled { reason }] if reason == "user stopped"
                        ),
                        "{outcomes:?}"
                    );
                    assert!(matches!(
                        &events
                            .iter()
                            .rev()
                            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                            .unwrap()
                            .kind,
                        EventKind::TurnEnd(TurnEndData {
                            outcome: TurnOutcome::Cancelled { reason },
                            ..
                        }) if reason == "user stopped"
                    ));
                }
                "reload" => {
                    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
                    assert!(events.iter().any(|event| matches!(
                        &event.kind,
                        EventKind::ModelOutputEnd(ModelOutputEndData {
                            outcome: ModelOutputOutcome::Cancelled { reason },
                            ..
                        }) if reason == CAPABILITY_RELOADING
                    )));
                }
                _ => unreachable!(),
            }
            agent.close().await.unwrap();
        }
    })
    .await
    .unwrap();
}

struct CompletedThenDrained {
    draining: Arc<Notify>,
}
impl ModelDriver for CompletedThenDrained {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let draining = self.draining.clone();
        Box::pin(async move {
            let chunks = vec![
                ModelChunk::MessageStart {
                    message_id: "complete-before-stop".into(),
                },
                ModelChunk::Text("finished".into()),
                ModelChunk::TextEnd,
                ModelChunk::MessageStop {
                    message_id: "complete-before-stop".into(),
                    reason: ModelStopReason::EndTurn,
                },
            ];
            let stream = futures_util::stream::unfold(
                (chunks.into_iter(), cancel, draining),
                |(mut chunks, cancel, draining)| async move {
                    if let Some(chunk) = chunks.next() {
                        return Some((Ok(chunk), (chunks, cancel, draining)));
                    }
                    draining.notify_one();
                    cancel.cancelled().await;
                    None
                },
            );
            Ok(Box::pin(stream) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_during_native_drain_keeps_an_already_completed_model_result() {
    tokio::time::timeout(FLOW_GUARD, async {
        let draining = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(CompletedThenDrained {
                draining: draining.clone(),
            }),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("finish before stop".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        draining.notified().await;
        session
            .stop("main", "stop during drain".into())
            .await
            .unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ModelOutputEnd(ModelOutputEndData {
                outcome: ModelOutputOutcome::Completed { .. },
                ..
            })
        )));
        assert!(events.iter().any(|event| matches!(
            &event.kind,
            EventKind::Text(data) if data.delta == "finished"
        )));
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn retry_after_sets_the_delay_and_the_budget() {
    let (agent, session, probe) = recovery_agent(28, None).await;
    session
        .submit("retry after".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    while probe.calls.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(44)).await;
    tokio::task::yield_now().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    session.stop("main", "done".into()).await.unwrap();
    session.idle("main").await.unwrap();
    agent.close().await.unwrap();

    let (agent, session, probe) = recovery_agent(29, None).await;
    session
        .submit("retry after".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    let failure = model_failure(&session).await;
    assert_eq!(failure.attempts, 1);
    assert_eq!(failure.waited_ms, 0);
    assert_eq!(failure.retry_after_ms, Some(400_000));
    agent.close().await.unwrap();

    let (agent, session, probe) = recovery_agent(30, None).await;
    let started = tokio::time::Instant::now();
    session
        .submit("retry after".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(started.elapsed() >= Duration::from_secs(300));
    assert_eq!(probe.calls.load(Ordering::SeqCst), 4);
    let failure = model_failure(&session).await;
    assert_eq!(failure.attempts, 4);
    assert_eq!(failure.waited_ms, 300_000);
    assert_eq!(failure.retry_after_ms, Some(100_000));
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_rejected_credential_recovers_without_waiting() {
    let (agent, session, probe) = recovery_agent(31, None).await;
    let started = tokio::time::Instant::now();
    session
        .submit("credential recovery".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    assert_eq!(probe.recovered.load(Ordering::SeqCst), 1);
    assert_eq!(probe.rejected.load(Ordering::SeqCst), 1);
    assert_eq!(started.elapsed(), Duration::ZERO);
    let failure = model_failure(&session).await;
    assert_eq!(failure.kind, ModelFailureKind::AuthRejected);
    assert_eq!(failure.attempts, 2);
    assert_eq!(failure.waited_ms, 0);
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_backoff_counts_every_retry() {
    let (agent, session, probe) = recovery_agent(32, None).await;
    session
        .submit("mixed hints".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    while probe.calls.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(4)).await;
    tokio::task::yield_now().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    tokio::time::advance(Duration::from_millis(1_599)).await;
    tokio::task::yield_now().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    tokio::time::advance(Duration::from_millis(401)).await;
    tokio::task::yield_now().await;
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    session.idle("main").await.unwrap();
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn transient_failures_retry_for_about_ninety_seconds() {
    let (agent, session, probe) = recovery_agent(24, None).await;
    let started = tokio::time::Instant::now();
    session
        .submit("network outage".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 8);
    assert!(started.elapsed() >= Duration::from_millis(72_800));
    assert!(started.elapsed() <= Duration::from_secs(91));
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        EventKind::ModelOutputEnd(ModelOutputEndData {
            outcome: ModelOutputOutcome::Completed { .. },
            ..
        })
    )));
    agent.close().await.unwrap();

    let (agent, session, probe) = recovery_agent(25, None).await;
    session
        .submit("server outage".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 8);
    let failure = model_failure(&session).await;
    assert_eq!(failure.kind, ModelFailureKind::ServerError);
    assert_eq!(failure.attempts, 8);
    assert!(
        (72_800..=91_000).contains(&failure.waited_ms),
        "{failure:?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn malformed_responses_are_retried_once() {
    let (agent, session, probe) = recovery_agent(26, None).await;
    session
        .submit("malformed".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    let failure = model_failure(&session).await;
    assert_eq!(failure.kind, ModelFailureKind::MalformedResponse);
    assert_eq!(failure.attempts, 2);
    agent.close().await.unwrap();

    let (agent, session, probe) = recovery_agent(27, None).await;
    session
        .submit("mixed".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3);
    let failure = model_failure(&session).await;
    assert_eq!(failure.kind, ModelFailureKind::MalformedResponse);
    assert_eq!(failure.attempts, 3);
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_running_retry_is_progress_and_clears_when_the_attempt_starts() {
    let resume = Arc::new(Notify::new());
    let (agent, session, probe) = recovery_agent(25, Some(resume.clone())).await;
    session
        .submit("retry progress".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let mut progress = support::observe_progress(&session, "main").await;
    progress
        .wait_for(|progress| progress.retry.is_some())
        .await
        .unwrap();
    let retry = support::model_progress(&session, "main")
        .retry
        .expect("a retry while sleeping");
    assert_eq!((retry.attempt, retry.max_attempts), (2, 8));
    assert_eq!(retry.kind, ModelFailureKind::ServerError);
    assert_eq!(retry.reason.as_deref(), Some("fixture rejection"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert!(retry.retry_at_ms > now, "{retry:?} {now}");
    tokio::time::advance(Duration::from_secs(1)).await;
    progress
        .wait_for(|progress| progress.retry.is_none())
        .await
        .unwrap();
    assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
    resume.notify_one();
    session.stop("main", "done".into()).await.unwrap();
    session.idle("main").await.unwrap();
    assert!(support::model_progress(&session, "main").retry.is_none());
    agent.close().await.unwrap();

    let (agent, session, _) = recovery_agent(25, None).await;
    session
        .submit("cancelled retry".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let mut progress = support::observe_progress(&session, "main").await;
    progress
        .wait_for(|progress| progress.retry.is_some())
        .await
        .unwrap();
    session.stop("main", "user stopped".into()).await.unwrap();
    session.idle("main").await.unwrap();
    assert!(support::model_progress(&session, "main").retry.is_none());
    agent.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_interrupt_cancels_a_thirty_second_sleep_promptly() {
    let (agent, session, probe) = recovery_agent(25, None).await;
    session
        .submit("slow retry".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    while probe.calls.load(Ordering::SeqCst) < 6 {
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    let stopped = tokio::time::Instant::now();
    session.stop("main", "user stopped".into()).await.unwrap();
    session.idle("main").await.unwrap();
    assert!(stopped.elapsed() < Duration::from_secs(1));
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        EventKind::ModelOutputEnd(ModelOutputEndData {
            outcome: ModelOutputOutcome::Cancelled { .. },
            ..
        })
    )));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_append_starts_no_turn_and_joins_the_next_one() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let appended = session.submit("idle context".into(), InputMode::Append, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == appended.id && data.mode == Some(InputMode::Append))));
        assert!(!events.iter().any(|event| matches!(event.kind, EventKind::TurnStart(_))));
        assert_eq!(
            session.line("main").map(|owner| owner.get::<InputSnapshot>()).unwrap().unwrap().queued,
            1,
            "the appended input waits for a driving turn"
        );
        session.submit("go".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].messages.contains(&Arc::new(Message::text(Role::User, "idle context"))));
        assert!(requests[0].messages.contains(&Arc::new(Message::text(Role::User, "go"))));
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
                .count(),
            1
        );
        agent.close().await.unwrap();
    }).await.unwrap();
}

struct HeldOutput {
    requests: Arc<Mutex<Vec<Arc<ModelRequest>>>>,
    release: Arc<Notify>,
}
impl ModelDriver for HeldOutput {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: dim_agent_capabilities::host::ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let first = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request.clone());
            requests.len() == 1
        };
        if !first {
            return EchoModel.invoke(request, connection, cancel);
        }
        let release = self.release.clone();
        Box::pin(async move {
            use futures_util::StreamExt;
            let head = futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "held".into(),
                }),
                Ok(ModelChunk::Text("partial answer".into())),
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
async fn a_steer_during_output_continues_the_turn_instead_of_ending_it() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(HeldOutput { requests: requests.clone(), release: release.clone() }),
            Arc::new(MockTools),
        )).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session.submit("first".into(), InputMode::Queue, "main").await.unwrap();
        let mut dispatch = session.dispatch_watch("main").unwrap();
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events.iter().any(|event| matches!(event.kind, EventKind::Text(_)))
                && dispatch.borrow().sequence >= events.last().unwrap().sequence
            {
                break;
            }
            dispatch.changed().await.unwrap();
        }
        let steer = session.submit("STEER-MARKER".into(), InputMode::Steer, "main").await.unwrap();
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events.iter().any(|event| matches!(&event.kind, EventKind::InputApplied(data) if data.input_id == steer.id))
                && dispatch.borrow().sequence >= events.last().unwrap().sequence
            {
                break;
            }
            dispatch.changed().await.unwrap();
        }
        release.notify_one();
        session.idle("main").await.unwrap();
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].messages.contains(&Arc::new(Message::text(Role::User, "STEER-MARKER"))));
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                .count(),
            1
        );
        assert!(events.iter().any(|event| matches!(&event.kind, EventKind::Text(data) if data.delta == "partial answer")));
        agent.close().await.unwrap();
    }).await.unwrap();
}

struct ChannelModel(Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<ModelChunk>>>);
impl ModelDriver for ChannelModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: dim_agent_capabilities::host::ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let Some(receiver) = self.0.lock().unwrap().take() else {
            return EchoModel.invoke(request, connection, cancel);
        };
        Box::pin(async move {
            let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
                receiver.recv().await.map(|chunk| (Ok(chunk), receiver))
            });
            Ok(Box::pin(stream) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_output_is_committed_per_block_and_shown_as_progress_until_then() {
    tokio::time::timeout(FLOW_GUARD, async {
        let (chunks, receiver) = tokio::sync::mpsc::unbounded_channel();
        let agent = MinimalHost::start(&builder(
            Arc::new(ChannelModel(Mutex::new(Some(receiver)))),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("go".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        let mut progress = support::observe_progress(&session, "main").await;
        let outputs = |events: &[Arc<AgentEvent>]| -> Vec<String> {
            events
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::Thinking(data) => Some(format!("thinking:{}", data.delta)),
                    EventKind::Text(data) => Some(format!("text:{}", data.delta.len())),
                    EventKind::ToolUseStart(data) => Some(format!("start:{}", data.call_id)),
                    EventKind::ToolUse(data) => Some(format!("use:{}", data.call.id)),
                    _ => None,
                })
                .collect()
        };
        let send = |list: Vec<ModelChunk>| {
            for chunk in list {
                chunks.send(chunk).unwrap();
            }
        };
        send(vec![
            ModelChunk::MessageStart {
                message_id: "blocks".into(),
            },
            ModelChunk::Thinking("deep ".into()),
            ModelChunk::Thinking("thought".into()),
        ]);
        progress
            .wait_for(|progress| progress.thinking == "deep thought")
            .await
            .unwrap();
        let open = support::model_progress(&session, "main");
        let thinking_part = open
            .thinking_part_id
            .clone()
            .expect("open thinking part id");
        let thinking_started = open.thinking_started_at.expect("open thinking start");
        assert!(outputs(&chain_events(&session, "main", ..).await.unwrap()).is_empty());
        send(vec![
            ModelChunk::ThinkingEnd {
                thinking: "deep thought".into(),
            },
            ModelChunk::Text("Hel".into()),
            ModelChunk::Text("lo".into()),
        ]);
        progress
            .wait_for(|progress| progress.text == "Hello" && progress.thinking.is_empty())
            .await
            .unwrap();
        let shown = support::model_progress(&session, "main");
        assert_eq!((shown.text_offset, shown.thinking_offset), (0, 12));
        let first_text_part = shown.text_part_id.clone().expect("first text part id");
        for id in [&thinking_part, &first_text_part] {
            assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 7);
        }
        assert!(shown.thinking_part_id.is_none());
        assert!(shown.thinking_started_at.is_none());
        assert_eq!(
            outputs(&chain_events(&session, "main", ..).await.unwrap()),
            ["thinking:deep thought"]
        );
        let piece = "a".repeat(3000);
        send(vec![
            ModelChunk::TextEnd,
            ModelChunk::Text(piece.clone()),
            ModelChunk::Text(piece.clone()),
            ModelChunk::Text(piece),
            ModelChunk::TextEnd,
            ModelChunk::ToolStart {
                id: "call".into(),
                name: "echo".into(),
            },
            ModelChunk::ToolArguments {
                id: "call".into(),
                name: "echo".into(),
                delta: "{\"text\":".into(),
            },
        ]);
        progress
            .wait_for(|progress| {
                progress.text.is_empty()
                    && progress.tools
                        == [ToolProgress {
                            call_id: "call".into(),
                            name: "echo".into(),
                            arguments: "{\"text\":".into(),
                        }]
            })
            .await
            .unwrap();
        assert_eq!(
            outputs(&chain_events(&session, "main", ..).await.unwrap()),
            [
                "thinking:deep thought",
                "text:5",
                "text:6000",
                "text:3000",
                "start:call"
            ]
        );
        let shown = support::model_progress(&session, "main");
        assert_eq!((shown.text_offset, shown.thinking_offset), (9005, 12));
        assert!(shown.thinking_started_at.is_none());
        send(vec![
            ModelChunk::ToolArguments {
                id: "call".into(),
                name: "echo".into(),
                delta: "\"hi\"}".into(),
            },
            ModelChunk::ToolUse(ToolCall {
                id: "call".into(),
                name: "echo".into(),
                input: serde_json::from_value(serde_json::json!({"text":"hi"})).unwrap(),
            }),
            ModelChunk::MessageStop {
                message_id: "blocks".into(),
                reason: ModelStopReason::ToolUse,
            },
        ]);
        drop(chunks);
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            outputs(&events)[..6],
            [
                "thinking:deep thought",
                "text:5",
                "text:6000",
                "text:3000",
                "start:call",
                "use:call"
            ]
        );
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::ToolResult(data) if data.call_event_id.is_some())));
        let thinking_event = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::Thinking(_)))
            .expect("thinking event");
        assert_eq!(thinking_event.id, thinking_part);
        assert_eq!(thinking_event.create_at, thinking_started);
        let text_events: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Text(_)))
            .collect();
        assert!(text_events.len() >= 3);
        assert_eq!(text_events[0].id, first_text_part);
        assert!(
            text_events[1..]
                .iter()
                .all(|event| event.id != first_text_part),
            "only the first event carries the block id"
        );
        assert_eq!(
            support::model_progress(&session, "main"),
            ModelProgress::default()
        );
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thinking_block_keeps_its_start_in_progress_and_history() {
    tokio::time::timeout(FLOW_GUARD, async {
        let (chunks, receiver) = tokio::sync::mpsc::unbounded_channel();
        let agent = MinimalHost::start(&builder(
            Arc::new(ChannelModel(Mutex::new(Some(receiver)))),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("go".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        let mut progress = support::observe_progress(&session, "main").await;
        let send = |list: Vec<ModelChunk>| {
            for chunk in list {
                chunks.send(chunk).unwrap();
            }
        };
        send(vec![
            ModelChunk::MessageStart {
                message_id: "thinking-start".into(),
            },
            ModelChunk::Thinking("first".into()),
        ]);
        progress
            .wait_for(|progress| progress.thinking == "first")
            .await
            .unwrap();
        let open = support::model_progress(&session, "main");
        let part_id = open
            .thinking_part_id
            .clone()
            .expect("open thinking part id");
        let started_at = open.thinking_started_at.expect("thinking start");

        tokio::time::sleep(Duration::from_millis(20)).await;
        send(vec![ModelChunk::Thinking(" second".into())]);
        progress
            .wait_for(|progress| progress.thinking == "first second")
            .await
            .unwrap();
        let open = support::model_progress(&session, "main");
        assert_eq!(open.thinking_part_id.as_deref(), Some(part_id.as_str()));
        assert_eq!(open.thinking_started_at, Some(started_at));

        tokio::time::sleep(Duration::from_millis(20)).await;
        send(vec![ModelChunk::ThinkingEnd {
            thinking: "first second".into(),
        }]);
        progress
            .wait_for(|progress| progress.thinking_offset == 12 && progress.thinking.is_empty())
            .await
            .unwrap();
        let open = support::model_progress(&session, "main");
        assert_eq!(
            open.thinking_part_id.as_deref(),
            Some(part_id.as_str()),
            "a committed block stays open until another block replaces it"
        );
        assert_eq!(open.thinking_started_at, Some(started_at));

        send(vec![ModelChunk::Text("answer".into())]);
        progress
            .wait_for(|progress| progress.text == "answer")
            .await
            .unwrap();
        let open = support::model_progress(&session, "main");
        assert_eq!(open.thinking_started_at, None);

        tokio::time::sleep(Duration::from_millis(20)).await;
        send(vec![ModelChunk::Thinking("again".into())]);
        progress
            .wait_for(|progress| progress.thinking == "again")
            .await
            .unwrap();
        let next = support::model_progress(&session, "main");
        let next_part_id = next.thinking_part_id.clone().expect("next part id");
        let next_started_at = next.thinking_started_at.expect("next start");
        assert_ne!(next_part_id, part_id);
        assert!(
            next_started_at > started_at,
            "{next_started_at} <= {started_at}"
        );

        send(vec![
            ModelChunk::ThinkingEnd {
                thinking: "again".into(),
            },
            ModelChunk::ToolStart {
                id: "call".into(),
                name: "echo".into(),
            },
        ]);
        progress
            .wait_for(|progress| progress.tools.iter().any(|tool| tool.call_id == "call"))
            .await
            .unwrap();
        let shown = support::model_progress(&session, "main");
        assert!(
            shown.thinking_part_id.is_none(),
            "a tool start ends the thought"
        );
        assert_eq!(shown.thinking_started_at, None);

        send(vec![
            ModelChunk::ToolArguments {
                id: "call".into(),
                name: "echo".into(),
                delta: "{\"text\":\"hi\"}".into(),
            },
            ModelChunk::ToolUse(ToolCall {
                id: "call".into(),
                name: "echo".into(),
                input: serde_json::from_value(serde_json::json!({"text":"hi"})).unwrap(),
            }),
            ModelChunk::MessageStop {
                message_id: "thinking-start".into(),
                reason: ModelStopReason::ToolUse,
            },
        ]);
        drop(chunks);
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let thinking = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::Thinking(_)))
            .expect("thinking event");
        assert_eq!(thinking.id, part_id);
        assert_eq!(thinking.create_at, started_at);
        let second = events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Thinking(_)))
            .nth(1)
            .expect("second thinking event");
        assert_eq!(second.id, next_part_id);
        assert_eq!(second.create_at, next_started_at);
        let text = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::Text(_)))
            .expect("text event");
        assert!(
            text.create_at > thinking.create_at,
            "the block spans wall-clock time: {} -> {}",
            thinking.create_at,
            text.create_at
        );
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_markers_do_not_split_adjacent_blocks() {
    tokio::time::timeout(FLOW_GUARD, async {
        let (chunks, receiver) = tokio::sync::mpsc::unbounded_channel();
        let agent = MinimalHost::start(&builder(
            Arc::new(ChannelModel(Mutex::new(Some(receiver)))),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("go".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        let mut progress = support::observe_progress(&session, "main").await;
        let send = |list: Vec<ModelChunk>| {
            for chunk in list {
                chunks.send(chunk).unwrap();
            }
        };
        send(vec![
            ModelChunk::MessageStart {
                message_id: "ends".into(),
            },
            ModelChunk::Thinking("first".into()),
        ]);
        progress
            .wait_for(|progress| progress.thinking == "first")
            .await
            .unwrap();
        let thinking_id = support::model_progress(&session, "main")
            .thinking_part_id
            .expect("open thinking part id");
        send(vec![
            ModelChunk::ThinkingEnd {
                thinking: "first".into(),
            },
            ModelChunk::Thinking("second".into()),
        ]);
        progress
            .wait_for(|progress| {
                progress.thinking.ends_with("second")
                    && progress.thinking_part_id.as_deref() == Some(thinking_id.as_str())
            })
            .await
            .unwrap();
        send(vec![
            ModelChunk::ThinkingEnd {
                thinking: "second".into(),
            },
            ModelChunk::Text("a".into()),
        ]);
        progress
            .wait_for(|progress| progress.text == "a")
            .await
            .unwrap();
        let text_id = support::model_progress(&session, "main")
            .text_part_id
            .expect("open text part id");
        send(vec![ModelChunk::TextEnd, ModelChunk::Text("b".into())]);
        progress
            .wait_for(|progress| {
                progress.text.ends_with('b')
                    && progress.text_part_id.as_deref() == Some(text_id.as_str())
            })
            .await
            .unwrap();
        send(vec![
            ModelChunk::TextEnd,
            ModelChunk::MessageStop {
                message_id: "ends".into(),
                reason: ModelStopReason::EndTurn,
            },
        ]);
        drop(chunks);
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let thinking: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::Thinking(data) => Some((data.delta.as_str(), event.id.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            thinking.iter().map(|(delta, _)| *delta).collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(thinking[0].1, thinking_id.as_str());
        let texts: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::Text(data) => Some((data.delta.as_str(), event.id.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts.iter().map(|(delta, _)| *delta).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(texts[0].1, text_id.as_str());
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn buffered_text_is_committed_once_a_second_old() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (chunks, receiver) = tokio::sync::mpsc::unbounded_channel();
        let agent = MinimalHost::start(&builder(
            Arc::new(ChannelModel(Mutex::new(Some(receiver)))),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("go".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        let mut progress = support::observe_progress(&session, "main").await;
        let texts = async || -> Vec<String> {
            chain_events(&session, "main", ..)
                .await
                .unwrap()
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::Text(data) => Some(data.delta.clone()),
                    _ => None,
                })
                .collect()
        };
        for chunk in [
            ModelChunk::MessageStart {
                message_id: "aged".into(),
            },
            ModelChunk::Text("é".into()),
            ModelChunk::Text("ü".into()),
        ] {
            chunks.send(chunk).unwrap();
        }
        progress
            .wait_for(|progress| progress.text == "éü")
            .await
            .unwrap();
        assert!(texts().await.is_empty(), "younger than a second");
        tokio::time::advance(Duration::from_secs(1)).await;
        chunks.send(ModelChunk::Text("ß".into())).unwrap();
        progress
            .wait_for(|progress| progress.text.is_empty() && progress.text_offset == 3)
            .await
            .unwrap();
        assert_eq!(texts().await, ["éüß"]);
        for chunk in [
            ModelChunk::TextEnd,
            ModelChunk::MessageStop {
                message_id: "aged".into(),
                reason: ModelStopReason::EndTurn,
            },
        ] {
            chunks.send(chunk).unwrap();
        }
        drop(chunks);
        session.idle("main").await.unwrap();
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_input_is_withdrawn_once_and_an_applied_one_is_not() {
    use dim_agent_capabilities::agent_loop::input_queue::{InputQueue, Withdrawal};
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    tools: Some(vec!["boundary".into()]),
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
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let first = session
            .submit("first queued".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        let second = session
            .submit("second queued".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        let steered = session
            .submit("applied steer".into(), InputMode::Steer, "main")
            .await
            .unwrap();
        let queue = session
            .line("main")
            .and_then(|owner| owner.service::<InputQueue>())
            .unwrap();
        let withdraw = |input_id: &str| InputWithdrawData {
            input_id: input_id.into(),
            reason: Some("user removed it".into()),
            steer: None,
        };

        let outcome = queue.withdraw(withdraw(&first.id)).await.unwrap();
        let Withdrawal::Deleted { sequence } = outcome.withdrawal else {
            panic!("held input not deleted: {outcome:?}")
        };
        let replacement = outcome.replacement;
        assert!(replacement.is_none());
        assert_eq!(
            queue
                .withdraw(withdraw(&first.id))
                .await
                .unwrap()
                .withdrawal,
            Withdrawal::NotHeld
        );
        assert_eq!(
            queue
                .withdraw(withdraw("unknown"))
                .await
                .unwrap()
                .withdrawal,
            Withdrawal::NotHeld
        );
        let mut dispatch = session.dispatch_watch("main").unwrap();
        while !chain_events(&session, "main", ..)
            .await
            .unwrap()
            .iter()
            .any(|event| {
                matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == steered.id)
            })
        {
            dispatch.changed().await.unwrap();
        }
        assert_eq!(
            queue
                .withdraw(withdraw(&steered.id))
                .await
                .unwrap()
                .withdrawal,
            Withdrawal::NotHeld
        );
        let user = UserInput {
            content: vec![ContentBlock::Text {
                text: "second, now as steer".into(),
            }],
        };
        let outcome = queue
            .withdraw(InputWithdrawData {
                steer: Some(InputMessageData {
                    user: Some(user),
                    mode: Some(InputMode::Steer),
                    ..Default::default()
                }),
                ..withdraw(&second.id)
            })
            .await
            .unwrap();
        assert!(matches!(outcome.withdrawal, Withdrawal::Deleted { .. }));
        let replacement = outcome.replacement.unwrap();
        assert!(
            queue
                .withdraw(InputWithdrawData {
                    steer: Some(InputMessageData::text("x", Some(InputMode::Queue))),
                    ..withdraw(&second.id)
                })
                .await
                .is_err()
        );

        release.notify_one();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let deleted: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::InputDeleted(data) => Some((event.sequence, data.input_id.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            deleted,
            [
                (sequence, first.id.clone()),
                (deleted[1].0, second.id.clone())
            ]
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::InputWithdraw(_)))
                .count(),
            5
        );
        for id in [&first.id, &second.id] {
            assert!(!events.iter().any(|event| matches!(&event.kind,
                EventKind::InputApplied(data) if &data.input_id == id)));
            assert!(!events.iter().any(|event| matches!(&event.kind,
                EventKind::InputConsumed(data) if &data.input_id == id)));
        }
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::InputConsumed(data) if data.input_id == replacement.id)));
        let requests = requests.lock().unwrap().clone();
        assert!(
            requests
                .iter()
                .all(|request| !request.messages.iter().any(|message| [
                    Message::text(Role::User, "first queued"),
                    Message::text(Role::User, "second queued")
                ]
                .contains(message)))
        );
        assert!(
            requests
                .last()
                .unwrap()
                .messages
                .contains(&Arc::new(Message::text(Role::User, "second, now as steer")))
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
                .count(),
            1
        );
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

fn handover_input(text: &str, turn_id: &str, request_id: &str) -> InputMessageData {
    InputMessageData {
        user: Some(UserInput {
            content: vec![ContentBlock::Text { text: text.into() }],
        }),
        mode: Some(InputMode::Queue),
        handover: Some(InputHandover {
            turn_id: turn_id.into(),
            request_id: request_id.into(),
        }),
        ..Default::default()
    }
}

async fn open_turn(session: &dim_agent_runtime::Session) -> String {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::TurnStart(data) => Some(data.turn_id.clone()),
            _ => None,
        })
        .expect("a started turn")
}

async fn queue_consumed_through(session: &dim_agent_runtime::Session, sequence: u64) {
    let mut dispatch = session.dispatch_watch("main").unwrap();
    while dispatch.borrow_and_update().sequence < sequence {
        dispatch.changed().await.unwrap();
    }
}

async fn deleted(session: &dim_agent_runtime::Session, id: &str) -> Vec<Arc<AgentEvent>> {
    let mut dispatch = session.dispatch_watch("main").unwrap();
    loop {
        let events = chain_events(session, "main", ..).await.unwrap();
        if events.iter().any(
            |event| matches!(&event.kind, EventKind::InputDeleted(data) if data.input_id == id),
        ) {
            return events;
        }
        tokio::time::timeout(FLOW_GUARD, dispatch.changed())
            .await
            .expect("input/deleted never committed")
            .unwrap();
    }
}

async fn boundary_session(agent: &MinimalHost) -> dim_agent_runtime::Session {
    agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["boundary".into()]),
                permission_policy: dim_agent_runtime::PermissionPolicy {
                    preset: dim_agent_runtime::PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handover_input_is_held_without_being_applied_or_counted() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        ))
        .await
        .unwrap();
        let session = boundary_session(&agent).await;
        session
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let turn = open_turn(&session).await;
        let queued = session
            .submit("operator next".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        queue_consumed_through(&session, queued.sequence).await;
        assert_eq!(
            session
                .line("main")
                .map(|owner| owner.get::<InputSnapshot>())
                .unwrap()
                .unwrap()
                .queued,
            1
        );
        let handover = session
            .input(handover_input("handover text", &turn, "request-1"), "main")
            .await
            .unwrap();
        queue_consumed_through(&session, handover.sequence).await;
        assert_eq!(
            session
                .line("main")
                .map(|owner| owner.get::<InputSnapshot>())
                .unwrap()
                .unwrap()
                .queued,
            1,
            "the handover input is not counted"
        );
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(!events.iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == handover.id)));
        assert!(!events.iter().any(|event| matches!(&event.kind,
            EventKind::InputDeleted(data) if data.input_id == handover.id)));
        assert!(!events.iter().any(|event| matches!(&event.kind,
            EventKind::InputConsumed(data) if data.input_id == handover.id)));
        release.notify_one();
        session.idle("main").await.unwrap();
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handover_input_is_deleted_at_its_turn_end_and_never_reaches_the_model() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        ))
        .await
        .unwrap();
        let session = boundary_session(&agent).await;
        session
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let turn = open_turn(&session).await;
        let handover = session
            .input(handover_input("handover text", &turn, "request-1"), "main")
            .await
            .unwrap();
        queue_consumed_through(&session, handover.sequence).await;
        release.notify_one();
        deleted(&session, &handover.id).await;
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let deleted_twice = events
            .iter()
            .filter(|event| matches!(&event.kind, EventKind::InputDeleted(data) if data.input_id == handover.id))
            .count();
        assert_eq!(deleted_twice, 1, "exactly one input/deleted");
        let turn_end = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            .unwrap();
        let deleted_at = events
            .iter()
            .find(|event| matches!(&event.kind, EventKind::InputDeleted(data) if data.input_id == handover.id))
            .unwrap();
        assert!(turn_end.sequence < deleted_at.sequence);
        session
            .submit("after".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let requests = requests.lock().unwrap().clone();
        assert!(requests
            .last()
            .unwrap()
            .messages
            .iter()
            .all(|message| *message != Arc::new(Message::text(Role::User, "handover text"))));
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handover_input_for_no_open_turn_is_deleted_on_arrival() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        ))
        .await
        .unwrap();
        let session = boundary_session(&agent).await;
        session
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let turn = open_turn(&session).await;
        let wrong = session
            .input(
                handover_input("another turn", "turn-that-is-not-open", "request-1"),
                "main",
            )
            .await
            .unwrap();
        let events = deleted(&session, &wrong.id).await;
        assert!(
            !events.iter().any(|event| matches!(&event.kind,
                EventKind::InputApplied(data) if data.input_id == wrong.id)),
            "a dead-on-arrival handover input is not applied"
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
        release.notify_one();
        session.idle("main").await.unwrap();
        let closed = session
            .input(handover_input("closed turn", &turn, "request-2"), "main")
            .await
            .unwrap();
        deleted(&session, &closed.id).await;
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(!events.iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == closed.id)));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::TurnStart(_)))
                .count(),
            1,
            "the idle handover input starts no turn"
        );
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_consumed_handover_input_is_not_deleted_at_turn_end() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let slot = Arc::new(Mutex::new(None));
        let mut builder = builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        );
        let copy = slot.clone();
        builder.require_feature(Feature::new("test.timeline-handle").branch(
            "test.timeline-handle",
            move |names| {
                Ok(Box::new(TimelineHandle {
                    timeline: names.key()?,
                    slot: copy.clone(),
                }))
            },
        ));
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = boundary_session(&agent).await;
        session
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let turn = open_turn(&session).await;
        let handover = session
            .input(handover_input("handover text", &turn, "request-1"), "main")
            .await
            .unwrap();
        queue_consumed_through(&session, handover.sequence).await;
        let timeline = slot.lock().unwrap().clone().expect("the branch Timeline");
        let consumed = timeline
            .append(
                EventKind::InputConsumed(InputConsumedData {
                    input_id: handover.id.clone(),
                })
                .into(),
            )
            .unwrap();
        queue_consumed_through(&session, consumed.sequence).await;
        release.notify_one();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            !events.iter().any(|event| matches!(&event.kind,
                EventKind::InputDeleted(data) if data.input_id == handover.id)),
            "a consumed handover input is not deleted"
        );
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_handover_input_does_not_steal_the_next_queued_input() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        ))
        .await
        .unwrap();
        let session = boundary_session(&agent).await;
        session
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let turn = open_turn(&session).await;
        let handover = session
            .input(handover_input("handover text", &turn, "request-1"), "main")
            .await
            .unwrap();
        queue_consumed_through(&session, handover.sequence).await;
        let operator = session
            .submit("operator next".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        queue_consumed_through(&session, operator.sequence).await;
        release.notify_one();
        deleted(&session, &handover.id).await;
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == operator.id)));
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::InputConsumed(data) if data.input_id == operator.id)));
        let applied_at = events
            .iter()
            .find(|event| matches!(&event.kind, EventKind::InputApplied(data) if data.input_id == operator.id))
            .unwrap();
        let turn_end = events
            .iter()
            .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
            .unwrap();
        assert!(turn_end.sequence < applied_at.sequence);
        let requests = requests.lock().unwrap().clone();
        let last = requests.last().unwrap();
        assert!(last
            .messages
            .contains(&Arc::new(Message::text(Role::User, "operator next"))));
        assert!(!last
            .messages
            .iter()
            .any(|message| *message == Arc::new(Message::text(Role::User, "handover text"))));
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handover_input_written_while_idle_starts_no_turn() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let handover = session
            .input(
                handover_input("handover text", "turn-1", "request-1"),
                "main",
            )
            .await
            .unwrap();
        let events = deleted(&session, &handover.id).await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.kind, EventKind::TurnStart(_)))
        );
        assert!(!events.iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == handover.id)));
        assert_eq!(
            session
                .line("main")
                .map(|owner| owner.get::<InputSnapshot>())
                .unwrap()
                .unwrap()
                .queued,
            0
        );
        assert!(requests.lock().unwrap().is_empty());
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_handover_input_is_deleted_once() {
    use dim_agent_capabilities::agent_loop::input_queue::{InputQueue, Withdrawal};
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(BoundaryTools {
                entered: entered.clone(),
                release: release.clone(),
            }),
        ))
        .await
        .unwrap();
        let session = boundary_session(&agent).await;
        session
            .submit("tool:boundary {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        entered.notified().await;
        let turn = open_turn(&session).await;
        let handover = session
            .input(handover_input("handover text", &turn, "request-1"), "main")
            .await
            .unwrap();
        queue_consumed_through(&session, handover.sequence).await;
        let queue = session
            .line("main")
            .and_then(|owner| owner.service::<InputQueue>())
            .unwrap();
        let outcome = queue
            .withdraw(InputWithdrawData {
                input_id: handover.id.clone(),
                reason: Some("user removed it".into()),
                steer: None,
            })
            .await
            .unwrap();
        let Withdrawal::Deleted { sequence } = outcome.withdrawal else {
            panic!("held handover input not deleted: {outcome:?}")
        };
        assert!(outcome.replacement.is_none());
        let events = deleted(&session, &handover.id).await;
        let first = events
            .iter()
            .find(|event| {
                matches!(&event.kind, EventKind::InputDeleted(data) if data.input_id == handover.id)
            })
            .unwrap();
        assert_eq!(first.sequence, sequence);
        release.notify_one();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(&event.kind,
                    EventKind::InputDeleted(data) if data.input_id == handover.id))
                .count(),
            1,
            "the turn's end writes no second deletion"
        );
        assert!(!events.iter().any(|event| matches!(&event.kind,
            EventKind::InputApplied(data) if data.input_id == handover.id)));
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

fn model_with_vision(model_id: &str, vision: bool) -> ModelSelection {
    ModelSelection {
        provider_id: "test".into(),
        model_id: model_id.into(),
        capability_snapshot: Some(ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: "test".into(),
                model_id: model_id.into(),
            },
            capabilities: ModelCapabilities {
                input_limits: None,
                modalities: vec!["text".into()],
                tool_calling: true,
                streaming: true,
                structured_output: false,
                vision,
                audio: false,
                reasoning: false,
                provider_web_search: false,
                decision: false,
                context_window: 32_000,
                max_output_tokens: 4096,
                provider_state: None,
            },
            reasoning: None,
            service_tier: None,
        }),
        config: None,
        metadata: None,
    }
}
fn image_source(media_type: &str, data: Option<&str>, url: Option<&str>) -> ImageSource {
    ImageSource {
        file_id: None,
        source_type: if url.is_some() {
            ImageSourceType::Url
        } else {
            ImageSourceType::Base64
        },
        media_type: media_type.into(),
        data: data.map(str::to_owned),
        url: url.map(str::to_owned),
    }
}
fn image(media_type: &str, data: Option<&str>, url: Option<&str>) -> ContentBlock {
    ContentBlock::Image {
        source: image_source(media_type, data, url),
    }
}
fn tool_image(media_type: &str, data: Option<&str>, url: Option<&str>) -> ToolContentBlock {
    ToolContentBlock::Image {
        source: image_source(media_type, data, url),
    }
}
pub(super) fn stored_png(id: &str) -> ImageSource {
    ImageSource {
        source_type: ImageSourceType::File,
        media_type: "image/png".into(),
        file_id: Some(id.into()),
        data: None,
        url: None,
    }
}
pub(super) fn sent_parts(request: &ModelRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .flat_map(|message| match &message.content {
            MessageContent::Parts(parts) => parts
                .iter()
                .map(|part| match part {
                    MessagePart::Image { source } => format!("image:{}", source.media_type),
                    MessagePart::Text { text, .. } => text.clone(),
                    _ => String::new(),
                })
                .collect(),
            MessageContent::Text(text) => vec![text.clone()],
        })
        .collect()
}

fn sent_image_sources(request: &ModelRequest) -> Vec<ImageSource> {
    let mut images = Vec::new();
    for message in &request.messages {
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        for part in parts {
            match part {
                MessagePart::Image { source } => images.push(source.clone()),
                MessagePart::ToolResult {
                    content: ToolContent::Blocks(blocks),
                    ..
                } => images.extend(blocks.iter().filter_map(|block| match block {
                    ToolContentBlock::Image { source } => Some(source.clone()),
                    _ => None,
                })),
                _ => {}
            }
        }
    }
    images
}

fn sent_texts(request: &ModelRequest) -> Vec<String> {
    let mut texts = Vec::new();
    for message in &request.messages {
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        for part in parts {
            match part {
                MessagePart::Text { text, .. } => texts.push(text.clone()),
                MessagePart::ToolResult {
                    content: ToolContent::Blocks(blocks),
                    ..
                } => texts.extend(blocks.iter().filter_map(|block| match block {
                    ToolContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })),
                _ => {}
            }
        }
    }
    texts
}

#[tokio::test]
async fn vision_and_text_models_route_images_without_changing_history() {
    tokio::time::timeout(FLOW_GUARD, async {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(MockTools),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(model_with_vision("seeing", true)),
                ..Default::default()
            })
            .await
            .unwrap();
        let png = TOOL_IMAGE;
        session
            .input(
                InputMessageData {
                    user: Some(UserInput {
                        content: vec![
                            ContentBlock::Text { text: "look".into() },
                            image("image/png", Some(png), None),
                            image("image/jpeg", Some(png), None),
                            image("image/png", None, Some("https://example.test/a.png")),
                            image("image/svg+xml", Some(png), None),
                            image("image/bmp", Some(png), None),
                            image("image/png", Some("not base64!"), None),
                            image("image/png", Some(""), None),
                            image("image/png", None, None),
                        ],
                    }),
                    mode: Some(InputMode::Queue),
                    ..Default::default()
                },
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let unsendable = "[Image omitted: the image cannot be sent to this model.]";
        assert_eq!(
            sent_parts(requests.lock().unwrap().last().unwrap()),
            ["look", "image:image/png", "image:image/jpeg", unsendable, unsendable, unsendable, unsendable, unsendable, unsendable]
        );

        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(model_with_vision("text-only", false)),
                ..Default::default()
            })
            .await
            .unwrap();
        session.submit("next".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let request = requests.lock().unwrap().last().unwrap().clone();
        assert_eq!(request.model_id, "text-only");
        let omitted = "[Image omitted: the current model does not accept images.]";
        let parts = sent_parts(&request);
        assert_eq!(parts[..9], ["look", TOOL_IMAGE_REFERENCE, TOOL_IMAGE_REFERENCE, omitted, omitted, omitted, omitted, omitted, omitted]);
        assert!(parts.contains(&"next".to_string()));
        let history = chain_events(&session, "main", ..).await.unwrap();
        assert!(history.iter().any(|event| matches!(&event.kind, EventKind::Text(data) if data.delta.contains("next"))));
        assert!(history.iter().any(|event| matches!(&event.kind,
            EventKind::InputMessage(data) if data.user.as_ref().is_some_and(|user| user.content.iter().any(|block| matches!(block, ContentBlock::Image { source } if source.data.as_deref() == Some(png)))))));
        assert!(history.iter().any(|event| matches!(&event.kind,
            EventKind::ModelCall(call) if call.request.model_id == "text-only"
                && call.request.messages.iter().any(|message| matches!(&message.content,
                    MessageContent::Parts(parts) if parts.iter().any(|part| matches!(part, MessagePart::Image { .. })))))));
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(model_with_vision("seeing-again", true)),
                ..Default::default()
            })
            .await
            .unwrap();
        session.submit("look again".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let restored = requests.lock().unwrap().last().unwrap().clone();
        assert_eq!(restored.model_id, "seeing-again");
        assert_eq!(sent_parts(&restored)[..9], ["look", "image:image/png", "image:image/jpeg", unsendable, unsendable, unsendable, unsendable, unsendable, unsendable]);
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

const TOOL_IMAGE: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jD1sAAAAASUVORK5CYII=";
const TOOL_IMAGE_REFERENCE: &str = "img:12c5f2d047c10416";

type SessionFileFuture<'a, T> =
    Pin<Box<dyn Future<Output = std::result::Result<T, SessionFileError>> + Send + 'a>>;

#[derive(Default)]
pub(super) struct StoredImages(Mutex<HashMap<(String, String), Vec<u8>>>);

impl SessionFilesService for StoredImages {
    fn put(
        &self,
        session_id: String,
        name: String,
        content: Vec<u8>,
        _: CancellationToken,
    ) -> SessionFileFuture<'_, StoredSessionFile> {
        let stored = StoredSessionFile {
            file_id: name.clone(),
            path: PathBuf::from("/test-files").join(&session_id).join(&name),
            bytes: content.len() as u64,
        };
        self.0.lock().unwrap().insert((session_id, name), content);
        Box::pin(async move { Ok(stored) })
    }

    fn read(
        &self,
        session_id: String,
        file_id: String,
        offset: u64,
        _: CancellationToken,
    ) -> SessionFileFuture<'_, Vec<u8>> {
        let files = self.0.lock().unwrap();
        let result = files
            .get(&(session_id, file_id))
            .map(|bytes| {
                let start = usize::try_from(offset)
                    .unwrap_or(usize::MAX)
                    .min(bytes.len());
                bytes[start..bytes.len().min(start.saturating_add(64 * 1024))].to_vec()
            })
            .ok_or_else(|| SessionFileError {
                code: SessionFileErrorCode::NotFound,
                message: "Image is not owned by this Session".into(),
            });
        Box::pin(async move { result })
    }

    fn register(&self, _: String, _: PathBuf) -> SessionFileFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn owns(&self, _: String, _: PathBuf) -> SessionFileFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    fn owned_paths(&self, _: String) -> SessionFileFuture<'_, Vec<PathBuf>> {
        Box::pin(async { Ok(vec![]) })
    }
}

#[tokio::test]
async fn stored_attachment_and_tool_images_route_by_vision_capability() {
    use base64::Engine;

    let files = Arc::new(StoredImages::default());
    let file_image = |id| ContentBlock::Image {
        source: stored_png(id),
    };
    let attachment = file_image("attachment.png");
    let tool_image = ToolContentBlock::Image {
        source: stored_png("tool.png"),
    };
    let retained = vec![
        attachment.clone(),
        file_image("large.png"),
        file_image("large.png"),
        file_image("large.png"),
    ];
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut builder = builder(
        Arc::new(RecordingModel(requests.clone())),
        Arc::new(Screenshot(vec![tool_image.clone()])),
    );
    builder.process_value(Arc::new(SessionFiles::new(files.clone())));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                model: model_with_vision("vision", true),
                tools: Some(vec!["shot".into()]),
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(TOOL_IMAGE)
        .unwrap();
    for name in ["attachment.png", "tool.png"] {
        files
            .put(
                session.id().into(),
                name.into(),
                bytes.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    let mut large = bytes;
    large.resize(9 * 1024 * 1024, 0);
    assert!(
        3 * dim_agent_capabilities::file_storage::images::base64_len(large.len() as u64)
            > 32 * 1024 * 1024
    );
    files
        .put(
            session.id().into(),
            "large.png".into(),
            large,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let model = |id, vision| {
        let mut model = model_with_vision(id, vision);
        model.metadata = Some(RequestMetadata {
            session_id: Some(session.id().into()),
            ..Default::default()
        });
        model
    };
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(model("vision", true)),
            ..Default::default()
        })
        .await
        .unwrap();
    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: retained.clone(),
                }),
                mode: Some(InputMode::Queue),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(
        requests.lock().unwrap().is_empty(),
        "the over-budget vision request is refused before the model host"
    );
    let events = chain_events(&session, "main", ..).await.unwrap();
    let failure = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::ModelOutputEnd(data) => match &data.outcome {
                ModelOutputOutcome::Failed {
                    failure: Some(failure),
                    ..
                } => Some(failure.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("the refused request settles with a failure");
    assert!(
        failure
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("Model request images exceed")),
        "{:?}",
        failure.reason
    );
    for (model_id, vision) in [("vision", true), ("text", false)] {
        let mut selected = model(model_id, vision);
        selected
            .capability_snapshot
            .as_mut()
            .unwrap()
            .capabilities
            .input_limits = Some(ModelInputLimits {
            max_images: std::num::NonZeroU32::new(2),
            ..Default::default()
        });
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(selected),
                ..Default::default()
            })
            .await
            .unwrap();
        session
            .submit("tool:shot {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        if vision {
            let sent = requests
                .lock()
                .unwrap()
                .last()
                .expect("text after an oversized image turn reaches the model")
                .clone();
            let pixels = sent_image_sources(&sent);
            assert_eq!(pixels.len(), 2);
            assert!(
                pixels
                    .iter()
                    .any(|image| image.data.as_deref() == Some(TOOL_IMAGE))
            );
            assert!(
                sent_texts(&sent)
                    .iter()
                    .any(|text| text == "img:4739787cfd409e67")
            );
            continue;
        }
        let sent = requests.lock().unwrap().last().unwrap().clone();
        assert_eq!(sent.model_id, model_id);
        assert!(sent_image_sources(&sent).is_empty());
        assert_eq!(
            sent_texts(&sent)
                .iter()
                .filter(|text| *text == "img:4739787cfd409e67")
                .count(),
            3,
            "retained images still reach {model_id} as references"
        );
        assert_eq!(
            sent_texts(&sent)
                .iter()
                .filter(|text| *text == TOOL_IMAGE_REFERENCE)
                .count(),
            3,
            "the attachment and both tool results share one reference"
        );
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::InputMessage(data) if data.user.as_ref().is_some_and(|user|
            user.content == retained))));
    assert!(
        events.iter().any(|event| matches!(&event.kind,
        EventKind::ToolResult(data) if data.results.iter().any(|result| matches!(
            &result.result.content, ToolContent::Blocks(blocks) if blocks.contains(&tool_image)))))
    );
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::ModelCall(call) if call.request.messages.iter().any(|message|
            matches!(&message.content, MessageContent::Parts(parts) if parts.iter().any(|part|
                matches!(part, MessagePart::Image { source }
                    if source.source_type == ImageSourceType::File
                        && source.file_id.as_deref() == Some("attachment.png"))))))));
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::ModelCall(call) if call.request.messages.iter().any(|message|
            matches!(&message.content, MessageContent::Parts(parts) if parts.iter().any(|part|
                matches!(part, MessagePart::ToolResult { content: ToolContent::Blocks(blocks), .. }
                    if blocks.contains(&tool_image))))))));
    agent.close().await.unwrap();
}

struct GeminiConnection;
impl ResolveModelConnection for GeminiConnection {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Http(HttpModelConnection {
                    protocol: ModelProtocol::Gemini,
                    base_url: "http://gemini.invalid/v1beta".into(),
                    network: Default::default(),
                    headers: Default::default(),
                    bearer: None,
                    api_key: None,
                    preset: None,
                }),
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

#[tokio::test]
async fn a_gemini_request_does_not_charge_a_gif_against_the_encoded_image_budget() {
    use base64::Engine;

    let files = Arc::new(StoredImages::default());
    let file_image = |media_type: &str, id: &str| ContentBlock::Image {
        source: ImageSource {
            source_type: ImageSourceType::File,
            media_type: media_type.into(),
            file_id: Some(id.into()),
            data: None,
            url: None,
        },
    };
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    builder.process_value(Arc::new(SessionFiles::new(files.clone())));
    defaults::install_with_process_model(&mut builder);
    let model = Arc::new(RecordingModel(requests.clone()));
    let agent = MinimalHost::start_with(&builder, move |root, _| {
        root.provide(ModelHost(model))?;
        root.provide(ProviderConnectionResolver(Arc::new(GeminiConnection)))?;
        Ok(())
    })
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                model: model_with_vision("gemini", true),
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(TOOL_IMAGE)
        .unwrap();
    let mut large = bytes;
    large.resize(9 * 1024 * 1024, 0);
    assert!(
        2 * dim_agent_capabilities::file_storage::images::base64_len(large.len() as u64)
            <= 32 * 1024 * 1024
    );
    assert!(
        3 * dim_agent_capabilities::file_storage::images::base64_len(large.len() as u64)
            > 32 * 1024 * 1024
    );
    for name in ["frame.gif", "one.png", "two.png"] {
        files
            .put(
                session.id().into(),
                name.into(),
                large.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![
                        file_image("image/gif", "frame.gif"),
                        file_image("image/png", "one.png"),
                        file_image("image/png", "two.png"),
                    ],
                }),
                mode: Some(InputMode::Queue),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    {
        let requests = requests.lock().unwrap();
        let sent = requests.last().expect("the request reaches the model host");
        let images = sent_image_sources(sent);
        assert_eq!(images.len(), 2, "the two PNGs stay pixels: {sent:?}");
        assert!(
            images.iter().all(|image| image.media_type == "image/png"),
            "no GIF remains a pixel: {sent:?}"
        );
        assert_eq!(
            sent_texts(sent)
                .iter()
                .filter(|text| text.starts_with("img:"))
                .count(),
            1,
            "the GIF becomes its reference: {sent:?}"
        );
    }
    agent.close().await.unwrap();
}

struct NativeConnection(ModelProtocol);
impl ResolveModelConnection for NativeConnection {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        let protocol = self.0;
        Box::pin(async move {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Http(HttpModelConnection {
                    protocol,
                    base_url: "http://xai.invalid/v1".into(),
                    network: Default::default(),
                    headers: Default::default(),
                    bearer: None,
                    api_key: None,
                    preset: None,
                }),
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

#[tokio::test]
async fn a_native_xai_request_turns_an_unsupported_image_into_its_reference() {
    use base64::Engine;

    for protocol in [ModelProtocol::Xai, ModelProtocol::XaiResponses] {
        let files = Arc::new(StoredImages::default());
        let file_image = |media_type: &str, id: &str| ContentBlock::Image {
            source: ImageSource {
                source_type: ImageSourceType::File,
                media_type: media_type.into(),
                file_id: Some(id.into()),
                data: None,
                url: None,
            },
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
            .session_value(Arc::new(
                dim_agent_capabilities::history::HistoryRenderer::default(),
            ))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        builder.process_value(Arc::new(SessionFiles::new(files.clone())));
        defaults::install_with_process_model(&mut builder);
        let model = Arc::new(RecordingModel(requests.clone()));
        let agent = MinimalHost::start_with(&builder, move |root, _| {
            root.provide(ModelHost(model))?;
            root.provide(ProviderConnectionResolver(Arc::new(NativeConnection(
                protocol,
            ))))?;
            Ok(())
        })
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    model: model_with_vision("native-xai", true),
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(TOOL_IMAGE)
            .unwrap();
        let mut large = bytes;
        large.resize(9 * 1024 * 1024, 0);
        let encoded = dim_agent_capabilities::file_storage::images::base64_len(large.len() as u64);
        assert!(2 * encoded <= 32 * 1024 * 1024);
        assert!(3 * encoded > 32 * 1024 * 1024);
        for name in ["frame.gif", "photo.webp", "shot.png"] {
            files
                .put(
                    session.id().into(),
                    name.into(),
                    large.clone(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
        }
        session
            .input(
                InputMessageData {
                    user: Some(UserInput {
                        content: vec![
                            file_image("image/gif", "frame.gif"),
                            file_image("image/webp", "photo.webp"),
                            file_image("image/png", "shot.png"),
                        ],
                    }),
                    mode: Some(InputMode::Queue),
                    ..Default::default()
                },
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        {
            let requests = requests.lock().unwrap();
            let sent = requests.last().unwrap_or_else(|| {
                panic!("the {protocol:?} request is refused before the model host")
            });
            let images = sent_image_sources(sent);
            assert_eq!(
                images.len(),
                1,
                "only the PNG stays pixels on {protocol:?}: {sent:?}"
            );
            assert_eq!(images[0].media_type, "image/png", "{sent:?}");
            assert_eq!(
                sent_texts(sent)
                    .iter()
                    .filter(|text| text.starts_with("img:"))
                    .count(),
                2,
                "the WebP and the GIF become references: {sent:?}"
            );
        }
        agent.close().await.unwrap();
    }
}

struct CompatibleXaiConnection;
impl ResolveModelConnection for CompatibleXaiConnection {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Http(HttpModelConnection {
                    protocol: ModelProtocol::OpenaiCompatible,
                    base_url: "http://xai.invalid/v1".into(),
                    network: Default::default(),
                    headers: Default::default(),
                    bearer: None,
                    api_key: None,
                    preset: Some("xai".into()),
                }),
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

#[tokio::test]
async fn a_compatible_xai_request_turns_an_unsupported_image_into_its_reference() {
    use base64::Engine;

    let files = Arc::new(StoredImages::default());
    let file_image = |media_type: &str, id: &str| ContentBlock::Image {
        source: ImageSource {
            source_type: ImageSourceType::File,
            media_type: media_type.into(),
            file_id: Some(id.into()),
            data: None,
            url: None,
        },
    };
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    builder.process_value(Arc::new(SessionFiles::new(files.clone())));
    defaults::install_with_process_model(&mut builder);
    let model = Arc::new(RecordingModel(requests.clone()));
    let agent = MinimalHost::start_with(&builder, move |root, _| {
        root.provide(ModelHost(model))?;
        root.provide(ProviderConnectionResolver(Arc::new(
            CompatibleXaiConnection,
        )))?;
        Ok(())
    })
    .await
    .unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                model: model_with_vision("compatible-xai", true),
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(TOOL_IMAGE)
        .unwrap();
    let mut large = bytes;
    large.resize(9 * 1024 * 1024, 0);
    let encoded = dim_agent_capabilities::file_storage::images::base64_len(large.len() as u64);
    assert!(2 * encoded <= 32 * 1024 * 1024);
    assert!(3 * encoded > 32 * 1024 * 1024);
    for name in ["frame.gif", "photo.webp", "shot.png"] {
        files
            .put(
                session.id().into(),
                name.into(),
                large.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![
                        file_image("image/gif", "frame.gif"),
                        file_image("image/webp", "photo.webp"),
                        file_image("image/png", "shot.png"),
                    ],
                }),
                mode: Some(InputMode::Queue),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    {
        let requests = requests.lock().unwrap();
        let sent = requests.last().unwrap_or_else(|| {
            panic!("the compatible xAI request is refused before the model host")
        });
        let images = sent_image_sources(sent);
        assert_eq!(
            images.len(),
            1,
            "only the PNG stays pixels on the compatible xAI route: {sent:?}"
        );
        assert_eq!(images[0].media_type, "image/png", "{sent:?}");
        assert_eq!(
            sent_texts(sent)
                .iter()
                .filter(|text| text.starts_with("img:"))
                .count(),
            2,
            "the WebP and the GIF become references: {sent:?}"
        );
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_updates_preserve_the_operator_image_on_a_tool_follow_up_and_retry() {
    struct LimitedFollowUp(Arc<Mutex<Vec<Arc<ModelRequest>>>>);
    impl ModelDriver for LimitedFollowUp {
        fn invoke(
            &self,
            request: Arc<ModelRequest>,
            connection: ModelConnection,
            cancel: CancellationToken,
        ) -> HostFuture<'_, ModelStream> {
            self.0.lock().unwrap().push(request.clone());
            if request
                .messages
                .iter()
                .any(|message| message.role == Role::ToolResult)
                && sent_image_sources(&request).len() > 1
            {
                return Box::pin(async {
                    Err(HostError::classified(
                        HostErrorKind::RequestTooLarge,
                        "fixture payload limit",
                    ))
                });
            }
            EchoModel.invoke(request, connection, cancel)
        }
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let slot = Arc::new(Mutex::new(None));
    let mut host = builder(
        Arc::new(LimitedFollowUp(requests.clone())),
        Arc::new(BoundaryTools {
            entered: entered.clone(),
            release: release.clone(),
        }),
    );
    let handle = slot.clone();
    host.require_feature(Feature::new("test.timeline-handle").branch(
        "test.timeline-handle",
        move |names| {
            Ok(Box::new(TimelineHandle {
                timeline: names.key()?,
                slot: handle.clone(),
            }))
        },
    ));
    let agent = MinimalHost::start(&host).await.unwrap();
    let mut model = model_with_vision("vision", true);
    model
        .capability_snapshot
        .as_mut()
        .unwrap()
        .capabilities
        .input_limits = Some(ModelInputLimits {
        max_images: std::num::NonZeroU32::new(2),
        ..Default::default()
    });
    let session = agent
        .create_session(
            SessionConfig {
                model,
                tools: Some(vec!["boundary".into()]),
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
    for (text, pixels) in [
        ("earlier", "b2xk"),
        (r#"tool:boundary {"image":true}"#, "bmV3"),
    ] {
        session
            .input(
                InputMessageData {
                    user: Some(UserInput {
                        content: vec![
                            ContentBlock::Text { text: text.into() },
                            image("image/png", Some(pixels), None),
                        ],
                    }),
                    ..Default::default()
                },
                "main",
            )
            .await
            .unwrap();
        if text == "earlier" {
            session.idle("main").await.unwrap();
        }
    }
    tokio::time::timeout(FLOW_GUARD, entered.notified())
        .await
        .unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let pin = requests.lock().unwrap().last().unwrap().clone();
    let operator = pin.messages[pin.operator_message().unwrap()]
        .as_ref()
        .clone();
    let turn = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::TurnStart(data) => Some(data.turn_id.clone()),
            _ => None,
        })
        .unwrap();
    let input = events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            EventKind::InputConsumed(data) => Some(data.input_id.clone()),
            _ => None,
        })
        .unwrap();
    let cut = events
        .iter()
        .rev()
        .find(|event| matches!(event.kind, EventKind::ModelStart(_)))
        .unwrap();
    let timeline: Timeline = slot.lock().unwrap().clone().unwrap();
    timeline
        .append(
            EventKind::ContextCompaction(ContextCompactionData {
                turn_id: Some(turn),
                request_id: None,
                command: None,
                start: None,
                through: cut.sequence,
                outcome: ContextCompactionResult::Completed {
                    retain_from: cut.id.clone(),
                    replacement: vec![operator],
                    strategy: "test".into(),
                    diagnostics: crate::context_flow::checkpoint_projection::diagnostics(),
                    context_baseline: vec![],
                    replacement_parts: Some(ReplacementParts {
                        strategy: 0,
                        digest: 0,
                    }),
                    pinned_inputs: Some(vec![input]),
                    digest_entries: None,
                },
            })
            .into(),
        )
        .unwrap();
    let state = r#"<dim-state source="environment">changed</dim-state>"#;
    let branch =
        r#"<dim-branch-parent branch="main" head="8" after="7">changed</dim-branch-parent>"#;
    let appended = session
        .input(
            InputMessageData {
                mode: Some(InputMode::Append),
                blocks: [state, branch]
                    .into_iter()
                    .map(|text| dim_agent_capabilities::context::block::raw(text.into(), None))
                    .collect(),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    let mut dispatch = session.dispatch_watch("main").unwrap();
    tokio::time::timeout(FLOW_GUARD, async {
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events.iter().any(|event| {
                matches!(&event.kind, EventKind::InputApplied(data) if data.input_id == appended.id)
                    && dispatch.borrow().sequence >= event.sequence
            }) {
                break;
            }
            dispatch.changed().await.unwrap();
        }
    })
    .await
    .expect("the runtime input is applied before the tool finishes");
    release.notify_one();
    session.idle("main").await.unwrap();
    let attempts: Vec<_> = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| {
            request
                .messages
                .iter()
                .any(|message| message.role == Role::ToolResult)
        })
        .cloned()
        .collect();
    let [first, follow_up] = attempts.as_slice() else {
        panic!("expected two attempts, got {}", attempts.len())
    };
    let images = sent_image_sources(first);
    assert_eq!(images.len(), 2);
    assert!(
        images
            .iter()
            .any(|source| source.data.as_deref() == Some("bmV3"))
    );
    assert!(sent_parts(follow_up).iter().any(|text| text == branch));
    assert!(
        sent_parts(follow_up).iter().any(|text| text == state),
        "{:?}",
        sent_parts(follow_up)
    );
    assert!(
        follow_up
            .messages
            .iter()
            .any(|m| m.role == Role::ToolResult)
    );
    assert!(
        sent_texts(follow_up)
            .iter()
            .any(|text| text == TOOL_IMAGE_REFERENCE),
        "{:?}",
        sent_texts(follow_up)
    );
    let images = sent_image_sources(follow_up);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data.as_deref(), Some("bmV3"));
    session
        .input(
            InputMessageData {
                mode: Some(InputMode::Queue),
                blocks: vec![dim_agent_capabilities::context::block::raw(
                    "background completion".into(),
                    None,
                )],
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let background = requests.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        background.metadata.as_ref().unwrap().turn_input,
        Some(TurnInput::Background)
    );
    assert!(
        sent_image_sources(&background).is_empty(),
        "ended-turn pins can be reduced"
    );
    session
        .input(InputMessageData::text(state, None), "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let quoted = requests.lock().unwrap().last().unwrap().clone();
    let current = quoted.operator_message().unwrap();
    assert_eq!(
        quoted.messages[current].as_ref(),
        &Message::text(Role::User, state)
    );
    assert_eq!(quoted.messages.len() - 1, current);
    assert!(sent_image_sources(&quoted).is_empty());
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_vision_model_receives_stored_attachment_and_tool_images_as_pixels() {
    use base64::Engine;

    let files = Arc::new(StoredImages::default());
    let attachment = ContentBlock::Image {
        source: stored_png("attachment.png"),
    };
    let tool_image = ToolContentBlock::Image {
        source: stored_png("tool.png"),
    };
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut builder = builder(
        Arc::new(RecordingModel(requests.clone())),
        Arc::new(Screenshot(vec![tool_image])),
    );
    builder.process_value(Arc::new(SessionFiles::new(files.clone())));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(
            SessionConfig {
                tools: Some(vec!["shot".into()]),
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(TOOL_IMAGE)
        .unwrap();
    for name in ["attachment.png", "tool.png"] {
        files
            .put(
                session.id().into(),
                name.into(),
                bytes.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    let mut model = model_with_vision("vision", true);
    model
        .capability_snapshot
        .as_mut()
        .unwrap()
        .capabilities
        .input_limits = Some(ModelInputLimits {
        max_images: std::num::NonZeroU32::new(2),
        ..Default::default()
    });
    model.metadata = Some(RequestMetadata {
        session_id: Some(session.id().into()),
        ..Default::default()
    });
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
    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![attachment.clone()],
                }),
                mode: Some(InputMode::Queue),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    session
        .submit("tool:shot {}".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let sent = requests.lock().unwrap().last().unwrap().clone();
    let mut user_images = Vec::new();
    let mut tool_images = Vec::new();
    for message in &sent.messages {
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        for part in parts {
            match part {
                MessagePart::Image { source } => user_images.push(source.clone()),
                MessagePart::ToolResult {
                    content: ToolContent::Blocks(blocks),
                    ..
                } => tool_images.extend(blocks.iter().filter_map(|block| match block {
                    ToolContentBlock::Image { source } => Some(source.clone()),
                    _ => None,
                })),
                _ => {}
            }
        }
    }
    let pixels = |sources: &[ImageSource], from: &str| {
        assert_eq!(sources.len(), 1, "{from} is sent");
        let source = &sources[0];
        assert_eq!(
            source.source_type,
            ImageSourceType::Base64,
            "{from} is resolved to pixels: {source:?}"
        );
        assert_eq!(
            source.data.as_deref(),
            Some(TOOL_IMAGE),
            "{from} carries its file bytes: {source:?}"
        );
        assert!(
            source.file_id.is_none(),
            "{from} carries no file id: {source:?}"
        );
    };
    pixels(&user_images, "the stored attachment");
    pixels(&tool_images, "the stored tool image");
    let texts = sent_texts(&sent);
    assert!(
        !texts
            .iter()
            .any(|text| text.starts_with("img:") || text.starts_with("[Image omitted")),
        "no reference or placeholder replaces a pixel: {texts:?}"
    );
    for _ in 0..3 {
        session
            .input(
                InputMessageData {
                    user: Some(UserInput {
                        content: vec![attachment.clone()],
                    }),
                    ..Default::default()
                },
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let sent = requests.lock().unwrap().last().unwrap().clone();
        assert_eq!(sent_image_sources(&sent).len(), 2);
        assert!(
            matches!(&sent.messages.last().unwrap().content, MessageContent::Parts(parts) if parts.iter().any(|part| matches!(part, MessagePart::Image { .. })))
        );
        assert!(
            sent_texts(&sent)
                .iter()
                .any(|text| text == TOOL_IMAGE_REFERENCE)
        );
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn store_result_replaces_an_oversized_tool_image_with_its_size_and_limit() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let files = Arc::new(StoredImages::default());
    let oversized = STANDARD.encode(vec![0u8; 17 * 1024 * 1024]);
    let mut result = ToolResult {
        content: ToolContent::Blocks(vec![
            ToolContentBlock::Text {
                text: "screenshot".into(),
            },
            tool_image("image/png", Some(&oversized), None),
        ]),
        ..Default::default()
    };
    dim_agent_capabilities::file_storage::session_files::store_result(
        &SessionFiles::new(files.clone()),
        "session",
        &mut result,
        &Arc::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let ToolContent::Blocks(blocks) = &result.content else {
        panic!("a blocks result stays blocks")
    };
    assert_eq!(
        blocks.as_slice(),
        [
            ToolContentBlock::Text {
                text: "screenshot".into(),
            },
            ToolContentBlock::Text {
                text: "[Image omitted: the tool image is 17825792 bytes, above the 16 MiB limit.]"
                    .into(),
            },
        ]
    );
    assert_eq!(result.is_error, None);
}

const IMAGE_LIMIT: usize = 16 * 1024 * 1024;

fn encoded_zeroes(bytes: usize) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    STANDARD.encode(vec![0u8; bytes])
}

fn image_block(encoded: String) -> ToolContentBlock {
    ToolContentBlock::Image {
        source: ImageSource {
            file_id: None,
            source_type: ImageSourceType::Base64,
            media_type: "image/png".into(),
            data: Some(encoded),
            url: None,
        },
    }
}

async fn stored_blocks(blocks: Vec<ToolContentBlock>) -> (ToolResult, Arc<StoredImages>) {
    let files = Arc::new(StoredImages::default());
    let mut result = ToolResult {
        content: ToolContent::Blocks(blocks),
        ..Default::default()
    };
    dim_agent_capabilities::file_storage::session_files::store_result(
        &SessionFiles::new(files.clone()),
        "session",
        &mut result,
        &Arc::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    (result, files)
}

fn block_list(result: &ToolResult) -> &[ToolContentBlock] {
    let ToolContent::Blocks(blocks) = &result.content else {
        panic!("a blocks result stays blocks")
    };
    blocks
}

async fn omitted_for_its_size(bytes: usize) {
    let (result, files) = stored_blocks(vec![image_block(encoded_zeroes(bytes))]).await;
    assert_eq!(
        block_list(&result),
        [ToolContentBlock::Text {
            text: format!(
                "[Image omitted: the tool image is {bytes} bytes, above the 16 MiB limit.]"
            ),
        }],
        "an image of {bytes} bytes is above the 16 MiB limit"
    );
    assert_eq!(result.is_error, None);
    assert!(
        files.0.lock().unwrap().is_empty(),
        "an oversized image is not stored"
    );
}

#[tokio::test]
async fn store_result_keeps_an_image_at_the_limit_out_of_the_size_placeholder() {
    let (result, _) = stored_blocks(vec![image_block(encoded_zeroes(IMAGE_LIMIT))]).await;
    assert_eq!(
        block_list(&result),
        [ToolContentBlock::Text {
            text: "[Image omitted: the image cannot be sent to this model.]".into(),
        }],
        "an image at the limit is decoded and scaled, not replaced for its size"
    );
}

#[tokio::test]
async fn store_result_replaces_an_image_one_byte_above_the_limit() {
    omitted_for_its_size(IMAGE_LIMIT + 1).await;
}

#[tokio::test]
async fn store_result_replaces_an_image_two_bytes_above_the_limit() {
    omitted_for_its_size(IMAGE_LIMIT + 2).await;
}

#[tokio::test]
async fn store_result_rejects_malformed_base64_at_the_encoded_limit() {
    let mut encoded = encoded_zeroes(IMAGE_LIMIT + 3);
    assert!(
        encoded.len() as u64
            > dim_agent_capabilities::file_storage::images::base64_len(IMAGE_LIMIT as u64),
        "the encoding is above the limit's length, so only validation decides the outcome"
    );
    encoded.replace_range(8..9, "!");
    let files = Arc::new(StoredImages::default());
    let mut result = ToolResult {
        content: ToolContent::Blocks(vec![image_block(encoded)]),
        ..Default::default()
    };
    let error = dim_agent_capabilities::file_storage::session_files::store_result(
        &SessionFiles::new(files.clone()),
        "session",
        &mut result,
        &Arc::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            error,
            HostError::Failed {
                kind: HostErrorKind::InvalidRequest,
                ..
            }
        ),
        "malformed base64 is an invalid request, not an omission: {error:?}"
    );
    assert!(files.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn store_result_replaces_only_the_oversized_image_between_its_neighbors() {
    let oversized = encoded_zeroes(IMAGE_LIMIT + 2);
    let (result, files) = stored_blocks(vec![
        ToolContentBlock::Text {
            text: "before".into(),
        },
        image_block(oversized),
        ToolContentBlock::Text {
            text: "between".into(),
        },
        tool_image("image/png", Some(TOOL_IMAGE), None),
        ToolContentBlock::Text {
            text: "after".into(),
        },
    ])
    .await;
    assert_eq!(
        block_list(&result),
        [
            ToolContentBlock::Text {
                text: "before".into(),
            },
            ToolContentBlock::Text {
                text: "[Image omitted: the tool image is 16777218 bytes, above the 16 MiB limit.]"
                    .into(),
            },
            ToolContentBlock::Text {
                text: "between".into(),
            },
            ToolContentBlock::Image {
                source: ImageSource {
                    source_type: ImageSourceType::File,
                    media_type: "image/png".into(),
                    file_id: Some("image".into()),
                    data: None,
                    url: None,
                },
            },
            ToolContentBlock::Text {
                text: "after".into(),
            },
        ]
    );
    assert_eq!(
        files.0.lock().unwrap().len(),
        1,
        "only the image within the limit is stored"
    );
}

#[tokio::test]
async fn replacing_a_tool_image_preserves_other_messages_and_the_stored_result() {
    for vision in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let agent = MinimalHost::start(&builder(
            Arc::new(RecordingModel(requests.clone())),
            Arc::new(Screenshot(vec![
                tool_image("image/png", Some(TOOL_IMAGE), None),
                tool_image("image/png", Some(TOOL_IMAGE), None),
                tool_image("image/png", None, Some("https://example.test/tool.png")),
                tool_image("image/png", Some("not base64!"), None),
                tool_image("image/avif", Some(TOOL_IMAGE), None),
                tool_image("image/png", None, None),
                tool_image("image/png", Some(""), None),
            ])),
        ))
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    model: model_with_vision("conversational", vision),
                    tools: Some(vec!["shot".into()]),
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        session
            .submit("keep this answer".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        session
            .submit("tool:shot {}".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let sent = requests.lock().unwrap().last().unwrap().clone();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let stored = events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::ModelCall(call) => Some(call.request.clone()),
                _ => None,
            })
            .unwrap();
        assert!(!Arc::ptr_eq(&sent, &stored));
        assert_eq!(sent.messages.len(), stored.messages.len());
        let mut replaced = 0;
        for (before, after) in stored.messages.iter().zip(&sent.messages) {
            if before == after {
                assert!(Arc::ptr_eq(before, after), "unchanged messages stay shared");
                continue;
            }
            replaced += 1;
            let MessageContent::Parts(parts) = &after.content else {
                panic!("tool results contain parts")
            };
            let [MessagePart::ToolResult { content, .. }] = parts.as_slice() else {
                panic!("one tool result is adapted")
            };
            assert_eq!(
                content,
                &ToolContent::Blocks({
                    let image = || ToolContentBlock::Image {
                        source: ImageSource {
                            file_id: None,
                            source_type: ImageSourceType::Base64,
                            media_type: "image/png".into(),
                            data: Some(TOOL_IMAGE.into()),
                            url: None,
                        },
                    };
                    let mut blocks = vec![ToolContentBlock::Text {
                        text: "screenshot".into(),
                    }];
                    if vision {
                        blocks.extend([image(), image()]);
                    } else {
                        blocks.extend((0..2).map(|_| ToolContentBlock::Text {
                            text: TOOL_IMAGE_REFERENCE.into(),
                        }));
                    }
                    blocks.extend((0..5).map(|_| {
                        ToolContentBlock::Text {
                            text: if vision {
                                "[Image omitted: the image cannot be sent to this model.]"
                            } else {
                                "[Image omitted: the current model does not accept images.]"
                            }
                            .into(),
                        }
                    }));
                    blocks
                })
            );
        }
        assert_eq!(replaced, 1);
        assert!(events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ToolResult(data) if data.results.iter().any(|result| matches!(
                &result.result.content,
                ToolContent::Blocks(blocks)
                    if blocks.iter().any(|block| matches!(block, ToolContentBlock::Image { .. }))
            ))
        )));
        agent.close().await.unwrap();
    }
}

struct Screenshot(Vec<ToolContentBlock>);
impl ToolDriver for Screenshot {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            risk: Some("session".into()),
            ..definition(
                "shot",
                "Capture the screen.",
                serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
            )
        }]
    }
    fn execute(
        &self,
        _: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        let images = self.0.clone();
        Box::pin(async move {
            let mut blocks = vec![ToolContentBlock::Text {
                text: "screenshot".into(),
            }];
            blocks.extend(images);
            Ok(ToolResult {
                content: ToolContent::Blocks(blocks),
                structured_content: None,
                is_error: None,
                blob_refs: None,
                background_task: None,
                context_messages: None,
                effects: None,
            })
        })
    }
}

struct NoConnection;
impl ResolveModelConnection for NoConnection {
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

async fn tool_result_estimates(with_image: bool) -> Vec<f64> {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .session_value(Arc::new(ToolHost::new(Arc::new(Screenshot(
            if with_image {
                vec![tool_image("image/png", Some(TOOL_IMAGE), None)]
            } else {
                vec![]
            },
        )))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install_compaction(
        &mut builder,
        Arc::new(dim_agent_capabilities::context::model::ProductContextModel),
        Default::default(),
    );
    defaults::install(&mut builder);
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(Arc::new(EchoModel))).unwrap();
        root.provide(ProviderConnectionResolver(Arc::new(NoConnection)))
            .unwrap();
        Ok(())
    })
    .await
    .unwrap();
    let mut config = SessionConfig {
        tools: Some(vec!["shot".into()]),
        ..Default::default()
    };
    config.model.capability_snapshot = Some(ModelCapabilitySnapshot {
        target: ModelId {
            provider_id: config.model.provider_id.clone(),
            model_id: config.model.model_id.clone(),
        },
        capabilities: ModelCapabilities::with_limits(128_000, 4_096),
        reasoning: None,
        service_tier: None,
    });
    let session = agent
        .create_session(config, Default::default())
        .await
        .unwrap();
    session
        .submit("tool:shot {}".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert!(
        matches!(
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
        ),
        "{:?}",
        events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::ModelOutputEnd(data) => Some(&data.outcome),
                _ => None,
            })
            .collect::<Vec<_>>()
    );
    let estimates = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data.estimated_input_tokens),
            _ => None,
        })
        .collect();
    agent.close().await.unwrap();
    estimates
}

#[tokio::test]
async fn a_tool_result_image_counts_as_one_image_in_the_estimate() {
    let with = tool_result_estimates(true).await;
    let without = tool_result_estimates(false).await;
    assert_eq!(with.len(), 2, "{with:?}");
    assert_eq!(without.len(), 2, "{without:?}");
    let counted = with[1] - without[1];
    assert!(
        (1_500. ..=1_700.).contains(&counted),
        "one image, not its base64 size: {with:?} against {without:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_turn_is_conditional_consumed_and_deduplicated() {
    use dim_agent_capabilities::agent_loop::{AgentLoopTestExt, submit_prepared};

    let requests = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(crate::input_flow::GatedStore::default());
    let mut builder = builder(
        Arc::new(RecordingModel(requests.clone())),
        Arc::new(MockTools),
    );
    builder.timeline_store(TimelineStoreBinding::new(store.clone()));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let config = SessionConfig::default();
    let model = ModelId {
        provider_id: config.model.provider_id.clone(),
        model_id: config.model.model_id.clone(),
    };
    let session = agent
        .create_session(config, Default::default())
        .await
        .unwrap();
    let branch = String::from("main");
    let line = session.line(&branch).unwrap();
    let mut expected = Vec::new();
    for text in ["first context", "second context"] {
        let event = session
            .submit(text.into(), InputMode::Append, &branch)
            .await
            .unwrap();
        expected.push(event.id.clone());
    }
    session.idle(&branch).await.unwrap();
    let mut input = InputMessageData::text("accepted once", Some(InputMode::Queue));
    input.submission_id = Some(uuid::Uuid::new_v4().to_string());
    let submit = |head, input: &InputMessageData| {
        submit_prepared(
            &line,
            head,
            input.clone(),
            model.clone(),
            ResolvedModelConnection {
                connection: ModelConnection::Local,
                failure_policy: None,
                recovery: None,
            },
        )
    };
    let through = line.sequence();
    assert!(submit(through - 1, &input).await.unwrap().is_none());
    assert!(
        line.context()
            .lookup(input.submission_id.clone().unwrap())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(line.sequence(), through);
    let (waiting, release) = store.hold_submission_query();
    let (delayed, accepted) = tokio::join!(submit(through, &input), async {
        tokio::time::timeout(FLOW_GUARD, waiting)
            .await
            .unwrap()
            .unwrap();
        let accepted = submit(through, &input)
            .await
            .unwrap()
            .expect("only append inputs are pending");
        release.send(()).unwrap();
        accepted
    });
    let delayed = delayed.unwrap().unwrap();
    assert!(accepted.written);
    assert!(!delayed.written);
    assert_eq!(delayed.event.id, accepted.event.id);
    expected.push(accepted.event.id.clone());
    session.idle(&branch).await.unwrap();
    let first = requests.lock().unwrap()[0].clone();
    assert_eq!(
        first.messages.as_slice(),
        ["first context", "second context", "accepted once"]
            .map(|text| Arc::new(Message::text(Role::User, text)))
    );
    let events = chain_events(&session, &branch, through + 1..)
        .await
        .unwrap();
    let model_start = events
        .iter()
        .find(|event| matches!(event.kind, EventKind::ModelStart(_)))
        .unwrap();
    assert_eq!(
        line.timeline().batch_end_at(through + 1).await.unwrap(),
        model_start.sequence
    );
    agent.loader().restart("Loop").await.unwrap();
    let duplicate = submit(through, &input).await.unwrap().unwrap();
    assert!(!duplicate.written);
    assert_eq!(duplicate.event.id, accepted.event.id);
    assert_eq!(requests.lock().unwrap().len(), 1);
    let head = line.sequence();
    let mut scoped = input.clone();
    scoped.submission_id = Some(uuid::Uuid::new_v4().to_string());
    dim_agent_runtime::core::with_parent_call_id("child-tool".into(), async {
        let replay = submit(head, &input).await.unwrap().unwrap();
        assert!(!replay.written);
        assert_eq!(replay.event.id, accepted.event.id);
        assert!(submit(head, &scoped).await.unwrap().is_none());
    })
    .await;
    assert_eq!(line.timeline().committed(), head);
    assert!(
        line.context()
            .lookup(scoped.submission_id.unwrap())
            .await
            .unwrap()
            .is_none()
    );
    let ordinary = session
        .submit("ordinary".into(), InputMode::Queue, &branch)
        .await
        .unwrap();
    expected.push(ordinary.id.clone());
    session.idle(&branch).await.unwrap();
    assert_eq!(requests.lock().unwrap().len(), 2);
    let consumed: Vec<_> = chain_events(&session, &branch, ..)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|event| match &event.kind {
            EventKind::InputConsumed(data) => Some(data.input_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(consumed, expected);
    let head = line.sequence();
    let mut held = dim_agent_runtime::testing::hold_close(session.id(), &branch);
    let owner = line.service::<AgentLoop>().unwrap();
    let _fault = dim_agent_runtime::testing::timeline_before(
        line.timeline(),
        agent.root(),
        "fail-before-prepared-commit",
        &["turn/start"],
        move |draft| {
            owner.fail_dispatch_for_test(AgentError::fault("Loop", "dispatch stopped"));
            Ok(draft)
        },
    )
    .unwrap();
    let assert_rejected = async || {
        let mut fresh = input.clone();
        fresh.submission_id = Some(uuid::Uuid::new_v4().to_string());
        let error = submit(head, &fresh).await.unwrap_err();
        assert!(
            matches!(&error, AgentError::Fault { component, message } if component == "Loop" && message == "dispatch stopped"),
            "unexpected prepared turn error: {error:?}"
        );
        assert_eq!(line.timeline().committed(), head);
        assert_eq!(line.sequence(), head);
        assert!(
            line.context()
                .lookup(fresh.submission_id.unwrap())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(requests.lock().unwrap().len(), 2);
    };
    assert_rejected().await;
    tokio::time::timeout(FLOW_GUARD, held.arrived())
        .await
        .unwrap();
    assert_eq!(
        submit(head, &input).await.unwrap().unwrap().event.id,
        accepted.event.id
    );
    assert_rejected().await;
    held.release();
    assert!(
        session
            .close()
            .await
            .unwrap_err()
            .to_string()
            .contains("dispatch stopped")
    );
    assert_rejected().await;
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_turn_keeps_refreshed_credentials_until_provider_unload() {
    tokio::time::timeout(FLOW_GUARD, async {
        for reload in [false, true] {
            let probe = RecoveryProbe {
                mode: 35,
                calls: Default::default(),
                recovered: Default::default(),
                refreshed_attempts: Default::default(),
                rejected: Default::default(),
                drained: Default::default(),
                resume: None,
            };
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let agent = MinimalHost::start(&builder(
                Arc::new(probe.clone()),
                Arc::new(BoundaryTools {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
            ))
            .await
            .unwrap();
            let session = boundary_session(&agent).await;
            let line = session.line("main").unwrap();
            session.idle(line.id()).await.unwrap();
            let config = &session.config().model;
            let model = ModelId {
                provider_id: config.provider_id.clone(),
                model_id: config.model_id.clone(),
            };
            let mut input = InputMessageData::text("tool:boundary {}", Some(InputMode::Queue));
            input.submission_id = Some(uuid::Uuid::new_v4().to_string());
            let accepted = dim_agent_capabilities::agent_loop::submit_prepared(
                &line,
                line.sequence(),
                input,
                model,
                probe.connection(),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(accepted.written);
            entered.notified().await;
            assert_eq!(probe.recovered.load(Ordering::SeqCst), 1);
            assert_eq!(probe.calls.load(Ordering::SeqCst), 2);
            if reload {
                agent.loader().restart("ModelProvider").await.unwrap();
            }
            release.notify_one();
            session.idle(line.id()).await.unwrap();
            assert_eq!(
                probe.calls.load(Ordering::SeqCst),
                if reload { 2 } else { 3 }
            );
            assert_eq!(probe.recovered.load(Ordering::SeqCst), 1);
            assert_eq!(
                probe.refreshed_attempts.load(Ordering::SeqCst),
                if reload { 1 } else { 2 }
            );
            agent.close().await.unwrap();
        }
    })
    .await
    .unwrap();
}
