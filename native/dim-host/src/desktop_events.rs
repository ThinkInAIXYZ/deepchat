use dim_agent_capabilities::methods::{
    Caller, Interruption, MethodDecl, NotifyError, RpcError, params, reply,
};
use dim_agent_runtime::{AgentBuilder, Dispatcher, Feature, TimelineIdentity, TimelineKey};
use dim_agent_types::AgentEvent;
use dim_app_server::{methods::ManagementMethods, storage::SessionStore};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const MAX_WATCHES: usize = 1024;
const EVENT_NOTIFICATION: &str = "deepchat.native_events.event";
const GAP_NOTIFICATION: &str = "deepchat.native_events.gap";

pub fn install(builder: &mut AgentBuilder) -> Arc<WatchRegistry> {
    let registry = Arc::new(WatchRegistry::default());
    let process_registry = registry.clone();
    builder.plugin(move |names| {
        Ok(Box::new(NativeDesktopEvents {
            methods: names.key()?,
            registry: process_registry.clone(),
        }))
    });
    let branch_registry = registry.clone();
    builder.require_feature(Feature::new("DeepChatNativeDesktopEvents").branch(
        "DeepChatNativeDesktopEvents",
        move |names| {
            Ok(Box::new(BranchObserver {
                dispatcher: names.key()?,
                identity: names.key()?,
                registry: branch_registry.clone(),
            }))
        },
    ));
    registry
}

trait NoticeSink: Send + Sync {
    fn connection_id(&self) -> &str;
    fn notify(&self, method: &str, params: Map<String, Value>) -> Result<(), NotifyError>;
}

impl NoticeSink for Caller {
    fn connection_id(&self) -> &str {
        self.id()
    }

    fn notify(&self, method: &str, params: Map<String, Value>) -> Result<(), NotifyError> {
        Caller::notify(self, method, params)
    }
}

struct WatchEntry {
    session_id: String,
    branch_id: String,
    sink: Arc<dyn NoticeSink>,
}

#[derive(Default)]
struct WatchState {
    watches: HashMap<String, WatchEntry>,
    tracked_connections: HashSet<String>,
}

#[derive(Default)]
pub(crate) struct WatchRegistry {
    state: Mutex<WatchState>,
    #[cfg(unix)]
    streams: Mutex<HashMap<Uuid, DesktopStream>>,
}

#[cfg(unix)]
struct DesktopStream {
    key: TimelineKey,
    sequence: tokio::sync::watch::Sender<u64>,
    invalidated: tokio_util::sync::CancellationToken,
}

#[cfg(unix)]
pub(crate) struct EventWatch {
    registry: Arc<WatchRegistry>,
    pub id: Uuid,
    pub sequence: tokio::sync::watch::Receiver<u64>,
    pub invalidated: tokio_util::sync::CancellationToken,
}

#[cfg(unix)]
impl Drop for EventWatch {
    fn drop(&mut self) {
        self.registry.streams.lock().unwrap().remove(&self.id);
    }
}

impl WatchRegistry {
    #[cfg(unix)]
    pub(crate) fn watch(self: &Arc<Self>, key: TimelineKey) -> Option<EventWatch> {
        let mut streams = self.streams.lock().unwrap();
        if streams.len() >= MAX_WATCHES {
            return None;
        }
        let id = Uuid::new_v4();
        let (sender, sequence) = tokio::sync::watch::channel(0);
        let invalidated = tokio_util::sync::CancellationToken::new();
        streams.insert(
            id,
            DesktopStream {
                key,
                sequence: sender,
                invalidated: invalidated.clone(),
            },
        );
        Some(EventWatch {
            registry: self.clone(),
            id,
            sequence,
            invalidated,
        })
    }

    /// Call under the generation write guard after changing the binding, so
    /// no subscription to the replaced physical session can slip in.
    #[cfg(unix)]
    pub(crate) fn invalidate_desktop_streams(&self, physical_id: &str) {
        self.streams.lock().unwrap().retain(|_, stream| {
            if stream.key.session_id == physical_id {
                stream.invalidated.cancel();
                false
            } else {
                true
            }
        });
    }

    fn subscribe(
        &self,
        session_id: String,
        branch_id: String,
        sink: Arc<dyn NoticeSink>,
    ) -> Result<(String, bool), RpcError> {
        let mut state = self.state.lock().unwrap();
        if state.watches.len() >= MAX_WATCHES {
            return Err(RpcError::service(
                "capacity",
                "Too many desktop subscriptions",
            ));
        }
        let watch_id = Uuid::new_v4().to_string();
        let track_connection = state
            .tracked_connections
            .insert(sink.connection_id().to_owned());
        state.watches.insert(
            watch_id.clone(),
            WatchEntry {
                session_id,
                branch_id,
                sink,
            },
        );
        Ok((watch_id, track_connection))
    }

    fn unsubscribe(&self, watch_id: &str, connection_id: &str) {
        let mut state = self.state.lock().unwrap();
        if state
            .watches
            .get(watch_id)
            .is_some_and(|watch| watch.sink.connection_id() == connection_id)
        {
            state.watches.remove(watch_id);
        }
    }

    fn remove_connection(&self, connection_id: &str) {
        let mut state = self.state.lock().unwrap();
        state.tracked_connections.remove(connection_id);
        state
            .watches
            .retain(|_, watch| watch.sink.connection_id() != connection_id);
    }

    pub(crate) fn notify_event(&self, session_id: &str, branch_id: &str, event: &AgentEvent) {
        #[cfg(unix)]
        for stream in self.streams.lock().unwrap().values() {
            if stream.key.session_id == session_id && stream.key.branch_id == branch_id {
                stream.sequence.send_if_modified(|through| {
                    if event.sequence <= *through {
                        return false;
                    }
                    *through = event.sequence;
                    true
                });
            }
        }
        let targets: Vec<(String, Arc<dyn NoticeSink>)> = {
            let state = self.state.lock().unwrap();
            state
                .watches
                .iter()
                .filter(|(_, watch)| watch.session_id == session_id && watch.branch_id == branch_id)
                .map(|(watch_id, watch)| (watch_id.clone(), Arc::clone(&watch.sink)))
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let notice = desktop_event_notice(event);
        let mut stale = Vec::new();
        for (watch_id, sink) in targets {
            let mut params = Map::new();
            params.insert("watchId".into(), Value::String(watch_id.clone()));
            params.insert("sessionId".into(), Value::String(session_id.to_owned()));
            params.insert("branchId".into(), Value::String(branch_id.to_owned()));
            params.insert("event".into(), notice.clone());
            if let Err(NotifyError::Gone | NotifyError::Undeclared) =
                sink.notify(EVENT_NOTIFICATION, params)
            {
                stale.push(watch_id);
            }
        }
        if !stale.is_empty() {
            let mut state = self.state.lock().unwrap();
            for watch_id in stale {
                state.watches.remove(&watch_id);
            }
        }
    }
}

fn desktop_event_notice(event: &AgentEvent) -> Value {
    event_notice(&event.id, event.sequence, event.create_at, event.kind.key())
}

pub(crate) fn event_notice(id: &str, sequence: u64, create_at: u64, kind: &str) -> Value {
    let (event_type, event_name) = kind.split_once('/').unwrap_or(("", kind));
    json!({
        "id": id,
        "sequence": sequence,
        "create_at": create_at,
        "type": event_type,
        "name": event_name,
        "data": {}
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubscribeParams {
    session_id: String,
    branch_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UnsubscribeParams {
    watch_id: String,
}

struct NativeDesktopEvents {
    methods: Key<ManagementMethods>,
    registry: Arc<WatchRegistry>,
}

impl DynPlugin for NativeDesktopEvents {
    fn name(&self) -> &str {
        "DeepChatNativeEvents"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.methods.erase(), TypeKey::of::<SessionStore>()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let store = ctx.require::<SessionStore>()?.timeline_store();
            let registry = self.registry.clone();
            let mut subscribe = MethodDecl::new(
                "deepchat.native_events.subscribe",
                false,
                Interruption::Report,
            );
            subscribe.notifications = vec![EVENT_NOTIFICATION.into(), GAP_NOTIFICATION.into()];
            let unsubscribe = MethodDecl::new(
                "deepchat.native_events.unsubscribe",
                false,
                Interruption::Report,
            );
            ctx.require_at(&self.methods)?.register(
                ctx,
                "deepchat.native_events",
                vec![subscribe, unsubscribe],
                Arc::new(move |call, cancel, _| {
                    let store = store.clone();
                    let registry = registry.clone();
                    Box::pin(async move {
                        if call.method.ends_with(".unsubscribe") {
                            let p: UnsubscribeParams = params(call.params)?;
                            if let Some(caller) = call.origin.caller {
                                registry.unsubscribe(&p.watch_id, caller.id());
                            }
                            return reply(json!({}));
                        }
                        let Some(caller) = call.origin.caller else {
                            return Err(RpcError::invalid(
                                "Subscription requires a local connection and session/branch identity",
                            ));
                        };
                        let p: SubscribeParams = params(call.params)?;
                        if p.session_id.is_empty() || p.branch_id.is_empty() {
                            return Err(RpcError::invalid(
                                "Subscription requires a local connection and session/branch identity",
                            ));
                        }
                        let key = TimelineKey {
                            session_id: p.session_id.clone(),
                            branch_id: p.branch_id.clone(),
                        };
                        tokio::select! {
                            _ = cancel.cancelled() => return Err(RpcError::interrupted()),
                            result = store.head(&key) => { result?; }
                        }
                        let connection_id = caller.id().to_owned();
                        let closed = caller.closed();
                        let (watch_id, track_connection) =
                            registry.subscribe(p.session_id, p.branch_id, Arc::new(caller))?;
                        if track_connection {
                            let cleanup_registry = registry.clone();
                            tokio::spawn(async move {
                                closed.await;
                                cleanup_registry.remove_connection(&connection_id);
                            });
                        }
                        reply(json!({ "watchId": watch_id }))
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

struct BranchObserver {
    dispatcher: Key<Dispatcher>,
    identity: Key<TimelineIdentity>,
    registry: Arc<WatchRegistry>,
}

impl DynPlugin for BranchObserver {
    fn name(&self) -> &str {
        "DeepChatNativeDesktopEvents"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.dispatcher.erase(), self.identity.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let identity = ctx.require_at(&self.identity)?;
            let session_id = identity.session_id.clone();
            let branch_id = identity.branch_id.clone();
            let registry = self.registry.clone();
            dispatcher.subscribe_all(ctx, "DeepChatNativeDesktopEvents", move |event| {
                registry.notify_event(&session_id, &branch_id, &event);
                Box::pin(async { Ok(()) })
            })?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_capabilities::{
        adapters::DefaultPrepareModelPlugin,
        defaults,
        history::HistoryRenderer,
        host::{
            CompactionStrategyHost, ContextModelHost, ContextSource, HostFuture, ModelChunk,
            ModelConnection, ModelDriver, ModelHost, ModelStopReason, ModelStream, PrepareContext,
            PrepareContextHost, ToolDriver, ToolExecutionContext, ToolHost,
        },
        tool_registry::definition,
    };
    use dim_agent_runtime::{
        AgentConfig, SessionConfig, Timeline,
        testing::{MinimalHost, branch_events},
    };
    use dim_agent_types::{
        EventKind, InputMessageData, ModelRequest, Role, ToolCall, ToolDefinition, ToolResult,
        TurnEndData, TurnOutcome,
    };
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    struct NoopPrepare;
    impl PrepareContext for NoopPrepare {
        fn prepare(
            &self,
            request: Arc<ModelRequest>,
            _: ContextSource,
            _: CancellationToken,
        ) -> HostFuture<'_, Arc<ModelRequest>> {
            Box::pin(async move { Ok(request) })
        }
    }

    struct ParallelLargeToolsModel;
    impl ModelDriver for ParallelLargeToolsModel {
        fn invoke(
            &self,
            request: Arc<ModelRequest>,
            _: ModelConnection,
            _: CancellationToken,
        ) -> HostFuture<'_, ModelStream> {
            Box::pin(async move {
                let has_tool_result = request
                    .messages
                    .iter()
                    .any(|message| message.role == Role::ToolResult);
                let message_id = Uuid::new_v4().to_string();
                let mut chunks = vec![Ok(ModelChunk::MessageStart {
                    message_id: message_id.clone(),
                })];
                let reason = if has_tool_result {
                    chunks.push(Ok(ModelChunk::Text("all large results received".into())));
                    chunks.push(Ok(ModelChunk::TextEnd));
                    ModelStopReason::EndTurn
                } else {
                    for call_id in ["c1", "c2", "c3"] {
                        let call = ToolCall {
                            id: call_id.into(),
                            name: "large_chunk".into(),
                            input: Map::new(),
                        };
                        chunks.push(Ok(ModelChunk::ToolStart {
                            id: call.id.clone(),
                            name: call.name.clone(),
                        }));
                        chunks.push(Ok(ModelChunk::ToolUse(call)));
                    }
                    ModelStopReason::ToolUse
                };
                chunks.push(Ok(ModelChunk::MessageStop { message_id, reason }));
                Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
            })
        }
    }

    struct LargeChunkTools;
    impl ToolDriver for LargeChunkTools {
        fn definitions(&self) -> Vec<ToolDefinition> {
            vec![ToolDefinition {
                risk: Some("session".into()),
                ..definition(
                    "large_chunk",
                    "Return a 6 MiB payload.",
                    json!({"type": "object", "additionalProperties": false, "properties": {}}),
                )
            }]
        }

        fn execute(
            &self,
            _: ToolCall,
            _: ToolExecutionContext,
            _: CancellationToken,
        ) -> HostFuture<'_, ToolResult> {
            Box::pin(async move { Ok(ToolResult::text("x".repeat(6 * 1024 * 1024))) })
        }
    }

    const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

    struct RecordingSink {
        id: String,
        closed: Mutex<bool>,
        notices: Mutex<Vec<(String, Map<String, Value>, usize)>>,
    }

    impl RecordingSink {
        fn new(id: &str) -> Self {
            Self {
                id: id.into(),
                closed: Mutex::new(false),
                notices: Mutex::new(Vec::new()),
            }
        }
    }

    impl NoticeSink for RecordingSink {
        fn connection_id(&self) -> &str {
            &self.id
        }

        fn notify(&self, method: &str, params: Map<String, Value>) -> Result<(), NotifyError> {
            if *self.closed.lock().unwrap() {
                return Err(NotifyError::Gone);
            }
            let encoded = serde_json::to_vec(&params).unwrap();
            if encoded.len() > MAX_FRAME_BYTES {
                return Err(NotifyError::TooLarge);
            }
            self.notices
                .lock()
                .unwrap()
                .push((method.to_owned(), params, encoded.len()));
            Ok(())
        }
    }

    struct BranchProbe {
        timeline: Key<Timeline>,
        dispatcher: Key<Dispatcher>,
        captured: Arc<Mutex<Option<(Arc<Timeline>, Arc<Dispatcher>)>>>,
    }

    impl DynPlugin for BranchProbe {
        fn name(&self) -> &str {
            "TestBranchProbe"
        }

        fn injects(&self) -> Vec<TypeKey> {
            vec![self.timeline.erase(), self.dispatcher.erase()]
        }

        fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
            Box::pin(async move {
                let timeline = ctx.require_at(&self.timeline)?;
                let dispatcher = ctx.require_at(&self.dispatcher)?;
                *self.captured.lock().unwrap() = Some((timeline, dispatcher));
                Ok(Effect::Done)
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keeps_branch_running_and_notifies_desktop_for_over_16_mib_tool_result_batch() {
        let registry = Arc::new(WatchRegistry::default());
        let captured = Arc::new(Mutex::new(None));
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(Arc::new(ParallelLargeToolsModel))))
            .session_value(Arc::new(ToolHost(Arc::new(LargeChunkTools))))
            .session_value(Arc::new(PrepareContextHost(Arc::new(NoopPrepare))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        defaults::install(&mut builder);
        let branch_registry = registry.clone();
        builder.require_feature(Feature::new("DeepChatNativeDesktopEvents").branch(
            "DeepChatNativeDesktopEvents",
            move |names| {
                Ok(Box::new(BranchObserver {
                    dispatcher: names.key()?,
                    identity: names.key()?,
                    registry: branch_registry.clone(),
                }))
            },
        ));
        let probe_slot = captured.clone();
        builder.require_feature(Feature::new("TestBranchProbe").branch(
            "TestBranchProbe",
            move |names| {
                Ok(Box::new(BranchProbe {
                    timeline: names.key()?,
                    dispatcher: names.key()?,
                    captured: probe_slot.clone(),
                }))
            },
        ));

        let host = MinimalHost::start(&builder).await.unwrap();
        let session = host
            .agent()
            .create_session(SessionConfig {
                tools: Some(vec!["large_chunk".into()]),
                ..SessionConfig::default()
            })
            .await
            .unwrap();
        let session_id = session.id().to_owned();
        let (timeline, dispatcher) = captured
            .lock()
            .unwrap()
            .clone()
            .expect("branch probe captured timeline and dispatcher");

        let mut watch = dispatcher.watch();
        let initial_committed = timeline.committed();
        tokio::time::timeout(Duration::from_secs(5), async {
            while watch.borrow().sequence < initial_committed {
                watch.changed().await.unwrap();
            }
        })
        .await
        .expect("initial branch events settled");

        let sink = Arc::new(RecordingSink::new("conn-1"));
        let (watch_id, _) = registry
            .subscribe(session_id.clone(), "main".into(), sink.clone())
            .unwrap();

        // Trigger a real turn that executes three parallel 6 MiB tool calls so
        // ToolExecutor emits a single >18 MiB `step/tool-result` batch event.
        session
            .input(
                InputMessageData::text("run three large tools", None),
                "main",
            )
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(failure) = dispatcher.failure() {
                    panic!("dispatcher failed during >16 MiB tool-result turn: {failure:?}");
                }
                let done = sink.notices.lock().unwrap().iter().any(|(_, params, _)| {
                    params["event"]["type"] == "turn" && params["event"]["name"] == "end"
                });
                if done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("turn completed past >16 MiB step/tool-result batch");

        assert!(dispatcher.failure().is_none());

        let events = branch_events(&session, "main", ..).await.unwrap();
        let batch_event = events
            .iter()
            .find(|event| matches!(&event.kind, EventKind::ToolResult(_)))
            .unwrap_or_else(|| {
                let summary: Vec<String> = events
                    .iter()
                    .map(|e| format!("{}:{:?}", e.kind.key(), &e.kind))
                    .collect();
                panic!("timeline missing step/tool-result batch; events={summary:#?}");
            });
        let batch_bytes = serde_json::to_vec(batch_event.as_ref()).unwrap().len();
        assert!(
            batch_bytes > MAX_FRAME_BYTES,
            "expected step/tool-result batch > 16 MiB, got {batch_bytes} bytes"
        );
        let end_event = events
            .iter()
            .find(|event| {
                matches!(
                    &event.kind,
                    EventKind::TurnEnd(TurnEndData {
                        outcome: TurnOutcome::Completed { .. },
                        ..
                    })
                )
            })
            .expect("timeline contains completed turn/end");

        let notices = sink.notices.lock().unwrap().clone();
        let batch_notice = notices
            .iter()
            .find(|(_, params, _)| params["event"]["id"] == batch_event.id)
            .expect("desktop sink received wake-up notice for >16 MiB step/tool-result");
        assert_eq!(batch_notice.0, EVENT_NOTIFICATION);
        assert_eq!(batch_notice.1["watchId"], watch_id);
        assert_eq!(batch_notice.1["sessionId"], session_id);
        assert_eq!(batch_notice.1["branchId"], "main");
        assert_eq!(batch_notice.1["event"]["type"], "step");
        assert_eq!(batch_notice.1["event"]["name"], "tool-result");
        assert_eq!(batch_notice.1["event"]["data"], json!({}));
        assert!(
            batch_notice.2 < 512,
            "notice should be compact: {} bytes",
            batch_notice.2
        );

        let end_notice = notices
            .iter()
            .find(|(_, params, _)| params["event"]["id"] == end_event.id)
            .expect("desktop sink received wake-up notice for turn/end");
        assert_eq!(end_notice.0, EVENT_NOTIFICATION);
        assert_eq!(end_notice.1["event"]["type"], "turn");
        assert_eq!(end_notice.1["event"]["name"], "end");
        assert_eq!(end_notice.1["event"]["data"], json!({}));
        assert!(end_notice.2 < 512);

        host.close().await.unwrap();
    }

    #[test]
    fn enforces_unsubscribe_ownership_and_prunes_closed_sinks() {
        let registry = WatchRegistry::default();
        let sink = Arc::new(RecordingSink::new("conn-a"));
        let (watch_id, first) = registry
            .subscribe("sess".into(), "main".into(), sink.clone())
            .unwrap();
        assert!(first);

        // Unsubscribe from another connection must not remove the watch.
        registry.unsubscribe(&watch_id, "conn-other");
        let event = AgentEvent {
            id: "evt-1".into(),
            sequence: 1,
            create_at: 100,
            tags: None,
            parent_call_id: None,
            kind: EventKind::TurnEnd(TurnEndData {
                turn_id: "t1".into(),
                outcome: TurnOutcome::Completed {
                    reason: "ok".into(),
                },
            }),
        };
        registry.notify_event("sess", "main", &event);
        assert_eq!(sink.notices.lock().unwrap().len(), 1);

        // A closed sink returning Gone is pruned automatically.
        *sink.closed.lock().unwrap() = true;
        registry.notify_event("sess", "main", &event);
        assert!(registry.state.lock().unwrap().watches.is_empty());
    }
}
