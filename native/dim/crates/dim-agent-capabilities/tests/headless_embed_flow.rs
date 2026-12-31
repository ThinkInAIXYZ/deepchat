use dim_agent_capabilities::defaults;
use dim_agent_capabilities::host::{
    EmptyPrompt, HostError, HostFuture, LoadPrompt, ModelChunk, ModelConnection, ModelDriver,
    ModelRequest, ModelStopReason, ModelStream, ToolDriver, ToolExecutionContext,
};
use dim_agent_capabilities::prompt::sources;
use dim_agent_capabilities::tool_registry::definition;
use dim_agent_runtime::{
    AgentBuilder, AgentConfig, BoxFuture, CreateSessionOptions, EmbeddedHost, MemoryTimelineStore,
    NonEmptyGroups, PromptSourceTarget, PublishCallback, QueryComparison, QueryFilter,
    QueryOperand, QueryOutput, QueryPage, QueryResult, QuerySpec, Result as RuntimeResult,
    RowQuerySpec, SessionConfig, StoredBranch, StoredEvent, TimelineKey, TimelineQueryScope,
    TimelineReadScope, TimelineReadSegment, TimelineStore, TimelineStoreBinding, TimelineTrace,
    TypedQuery,
};
use dim_agent_types::{
    AgentEvent, EventKind, InputMessageData, InputMode, JsonObject, PromptDelivery, PromptEntry,
    ROOT_BRANCH_ID, SystemPrompt, ToolCall, ToolContent, ToolDefinition, ToolResult, ToolRisk,
};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct RecordingModel {
    calls: AtomicUsize,
    seen_models: Mutex<Vec<String>>,
    seen_systems: Mutex<Vec<Option<SystemPrompt>>>,
}

impl RecordingModel {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            seen_models: Mutex::new(Vec::new()),
            seen_systems: Mutex::new(Vec::new()),
        }
    }
}

impl ModelDriver for RecordingModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        self.seen_models
            .lock()
            .unwrap()
            .push(format!("{}:{}", request.provider_id, request.model_id));
        self.seen_systems
            .lock()
            .unwrap()
            .push(request.system.as_deref().cloned());
        let turn = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let message_id = format!("msg-{turn}");
            let chunks = if turn == 0 {
                let mut input = JsonObject::new();
                input.insert("text".into(), serde_json::Value::String("headless".into()));
                let call = ToolCall {
                    id: "call-1".into(),
                    name: "echo".into(),
                    input,
                };
                vec![
                    Ok(ModelChunk::MessageStart {
                        message_id: message_id.clone(),
                    }),
                    Ok(ModelChunk::ToolStart {
                        id: call.id.clone(),
                        name: call.name.clone(),
                    }),
                    Ok(ModelChunk::ToolUse(call)),
                    Ok(ModelChunk::MessageStop {
                        message_id,
                        reason: ModelStopReason::ToolUse,
                    }),
                ]
            } else {
                vec![
                    Ok(ModelChunk::MessageStart {
                        message_id: message_id.clone(),
                    }),
                    Ok(ModelChunk::Text("headless-reply".into())),
                    Ok(ModelChunk::TextEnd),
                    Ok(ModelChunk::MessageStop {
                        message_id,
                        reason: ModelStopReason::EndTurn,
                    }),
                ]
            };
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

struct EchoTool;

impl ToolDriver for EchoTool {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![
            definition(
                "echo",
                "Echo input text.",
                serde_json::json!({
                    "type": "object",
                    "required": ["text"],
                    "additionalProperties": false,
                    "properties": {
                        "text": { "type": "string" }
                    }
                }),
            )
            .with_risk(ToolRisk::ReadFilesystem),
        ]
    }

    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            let text = call
                .input
                .get("text")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| HostError::failed("echo requires a string text field"))?;
            Ok(ToolResult::text(text))
        })
    }
}

struct CustomStore {
    inner: MemoryTimelineStore,
    recorded: Mutex<Vec<StoredEvent>>,
}

impl CustomStore {
    fn new(events: Vec<StoredEvent>) -> Self {
        Self {
            inner: MemoryTimelineStore::default(),
            recorded: Mutex::new(events),
        }
    }

    fn load_segments(&self, scope: &TimelineReadScope) -> Vec<Vec<StoredEvent>> {
        let events = self.recorded.lock().unwrap().clone();
        scope.segments.iter().map(|_| events.clone()).collect()
    }
}

impl TimelineStore for CustomStore {
    fn query<'a>(
        &'a self,
        scope: &'a TimelineReadScope,
        query: &'a QuerySpec,
        page: Option<&'a QueryPage>,
    ) -> BoxFuture<'a, RuntimeResult<QueryResult>> {
        Box::pin(async move {
            let segments = self.load_segments(scope);
            dim_agent_runtime::timeline_store::evaluate_store_query(&segments, scope, query, page)
        })
    }

    fn create_session<'a>(
        &'a self,
        session_id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, RuntimeResult<()>> {
        self.inner.create_session(session_id, config)
    }

    fn rollback_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, RuntimeResult<()>> {
        self.inner.rollback_session(session_id)
    }

    fn release_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, RuntimeResult<()>> {
        self.inner.release_session(session_id)
    }

    fn session_config<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, RuntimeResult<Option<SessionConfig>>> {
        self.inner.session_config(session_id)
    }

    fn branches<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, RuntimeResult<Vec<StoredBranch>>> {
        self.inner.branches(session_id)
    }

    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, RuntimeResult<u64>> {
        self.inner.head(key)
    }

    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> RuntimeResult<()> {
        self.recorded.lock().unwrap().extend(events.clone());
        self.inner.append(key, events, publish)
    }

    fn batch_end<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, RuntimeResult<()>> {
        self.inner.batch_end(key, sequence)
    }

    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, RuntimeResult<Option<TimelineTrace>>> {
        self.inner.trace(key, sequence)
    }
}

struct FixedPromptHost {
    loads: AtomicUsize,
    body: String,
}

impl LoadPrompt for FixedPromptHost {
    fn load(
        &self,
        target: PromptSourceTarget,
        _: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        let body = self.body.clone();
        Box::pin(async move {
            Ok(Some(PromptEntry {
                source: target.source,
                version: "v1".into(),
                body,
                scope: target.scope,
                delivery: PromptDelivery::System,
                order: 0,
            }))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headless_embedder_runs_session_and_queries_memory_timeline() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let config = SessionConfig::default();
        let mut changed = config.clone();
        changed.cwd = "/other".into();
        assert_eq!(config, SessionConfig::default());
        assert_ne!(config, changed);

        let model = Arc::new(RecordingModel::new());

        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::install_headless(&mut builder, model.clone(), Arc::new(EchoTool));

        let host = EmbeddedHost::start(&builder).await.unwrap();
        let session = host
            .agent()
            .create_session(config, CreateSessionOptions::default())
            .await
            .unwrap();
        let line = session.line(ROOT_BRANCH_ID).unwrap();
        line.context()
            .input(InputMessageData::text("run", Some(InputMode::Queue)))
            .await
            .unwrap();
        line.context().idle().await.unwrap();

        let page = QueryPage {
            limit: NonZeroU64::new(64).unwrap(),
            after: None,
        };
        let reply = line
            .query(TypedQuery::events(None, page).into_timeline_query(
                TimelineQueryScope::Chain,
                None,
                None,
            ))
            .await
            .unwrap();
        let QueryOutput::Events { events } = reply.result else {
            panic!("expected events output, got {:?}", reply.result);
        };
        assert!(
            events.iter().any(|row| {
                matches!(
                    &row.event.kind,
                    EventKind::ToolResult(data)
                        if data.results.iter().any(|item| item.result.content == ToolContent::Text("headless".into()))
                )
            }),
            "expected echo ToolResult in {events:?}"
        );
        assert!(events.iter().any(|row| {
            matches!(&row.event.kind, EventKind::Text(data) if data.delta == "headless-reply")
        }));
        assert_eq!(
            model.seen_models.lock().unwrap().as_slice(),
            ["mock:deterministic", "mock:deterministic"]
        );

        let through = line.sequence();
        let session_scope = TimelineReadScope {
            key: TimelineKey {
                session_id: session.id().to_owned(),
                branch_id: ROOT_BRANCH_ID.into(),
            },
            through,
            segments: vec![TimelineReadSegment {
                branch_id: ROOT_BRANCH_ID.into(),
                from: 1,
                through,
                stored_through: through,
                tail: Vec::new(),
            }],
        };
        let count = host
            .agent()
            .query_scalar(&session_scope, TypedQuery::count(None))
            .await
            .unwrap();
        assert!(matches!(count, QueryOutput::Count { count } if count == through));

        let row_reply = host
            .agent()
            .query_rows(
                &session_scope,
                TypedQuery::rows(
                    RowQuerySpec::Events {
                        filter: None,
                        pick: None,
                        order_by: Vec::new(),
                    },
                    QueryPage {
                        limit: NonZeroU64::new(2).unwrap(),
                        after: None,
                    },
                ),
            )
            .await
            .unwrap();
        assert!(matches!(row_reply.result, QueryOutput::Events { ref events } if events.len() == 2));
        assert!(row_reply.next.is_some());

        let grouped_reply = host
            .agent()
            .query_rows(
                &session_scope,
                TypedQuery::grouped_count(
                    NonEmptyGroups::one("kind"),
                    None,
                    Vec::new(),
                    QueryPage {
                        limit: NonZeroU64::new(32).unwrap(),
                        after: None,
                    },
                ),
            )
            .await
            .unwrap();
        assert!(matches!(grouped_reply.result, QueryOutput::Rows { ref rows } if !rows.is_empty()));

        let stored = vec![
            StoredEvent {
                event: Arc::new(AgentEvent {
                    id: "ev-1".into(),
                    sequence: 1,
                    create_at: 0,
                    tags: None,
                    parent_call_id: None,
                    kind: EventKind::InputMessage(InputMessageData::text("hello", None)),
                }),
                trace: None,
                batch_end: 1,
            },
            StoredEvent {
                event: Arc::new(AgentEvent {
                    id: "ev-2".into(),
                    sequence: 2,
                    create_at: 1,
                    tags: None,
                    parent_call_id: None,
                    kind: EventKind::InputMessage(InputMessageData::text("world", None)),
                }),
                trace: None,
                batch_end: 2,
            },
        ];
        let custom_store = Arc::new(CustomStore::new(stored));
        let mut store_builder = AgentBuilder::new(AgentConfig::default());
        store_builder.timeline_store(TimelineStoreBinding::new(custom_store));
        let store_host = EmbeddedHost::start(&store_builder).await.unwrap();
        let scope = TimelineReadScope {
            key: TimelineKey {
                session_id: "headless".into(),
                branch_id: ROOT_BRANCH_ID.into(),
            },
            through: 2,
            segments: vec![TimelineReadSegment {
                branch_id: ROOT_BRANCH_ID.into(),
                from: 1,
                through: 2,
                stored_through: 2,
                tail: Vec::new(),
            }],
        };
        let filter = QueryFilter::Compare {
            left: QueryOperand::Field { path: "id".into() },
            comparison: QueryComparison::Eq,
            right: QueryOperand::Value {
                value: serde_json::json!("ev-2"),
            },
        };
        let filtered = store_host
            .agent()
            .query_rows(
                &scope,
                TypedQuery::events(
                    Some(filter.clone()),
                    QueryPage {
                        limit: NonZeroU64::new(10).unwrap(),
                        after: None,
                    },
                ),
            )
            .await
            .unwrap();
        match filtered.result {
            QueryOutput::Events { events } => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].event.id, "ev-2");
            }
            other => panic!("expected events output, got {other:?}"),
        }
        let filtered_count = store_host
            .agent()
            .query_scalar(&scope, TypedQuery::count(Some(filter)))
            .await
            .unwrap();
        assert!(matches!(filtered_count, QueryOutput::Count { count: 1 }));

        store_host.close().await.unwrap();
        session.close().await.unwrap();
        host.close().await.unwrap();
    })
    .await
    .expect("headless embed flow completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_fixed_without_initial_loads_default_prompt_source() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let model = Arc::new(RecordingModel::new());
        let prompt_host = Arc::new(FixedPromptHost {
            loads: AtomicUsize::new(0),
            body: "Fixed headless system prompt".into(),
        });

        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::install_headless(&mut builder, model.clone(), Arc::new(EchoTool));
        sources::install_fixed(&mut builder, prompt_host.clone(), None);

        let host = EmbeddedHost::start(&builder).await.unwrap();
        let session = host
            .agent()
            .create_session(SessionConfig::default(), CreateSessionOptions::default())
            .await
            .unwrap();
        assert_eq!(
            prompt_host.loads.load(Ordering::SeqCst),
            1,
            "install_fixed(..., None) must invoke LoadPrompt::load on session open"
        );
        let line = session.line(ROOT_BRANCH_ID).unwrap();
        line.context()
            .input(InputMessageData::text("hello", Some(InputMode::Queue)))
            .await
            .unwrap();
        line.context().idle().await.unwrap();

        let systems = model.seen_systems.lock().unwrap().clone();
        assert!(
            systems.iter().any(|system| matches!(
                system,
                Some(SystemPrompt::Text(text)) if text.contains("Fixed headless system prompt")
            )),
            "expected loaded fixed prompt in model request system: {systems:?}"
        );

        session.close().await.unwrap();
        host.close().await.unwrap();

        let mut empty_builder = AgentBuilder::new(AgentConfig::default());
        defaults::install_headless(
            &mut empty_builder,
            Arc::new(RecordingModel::new()),
            Arc::new(EchoTool),
        );
        sources::install_fixed(&mut empty_builder, Arc::new(EmptyPrompt), None);
        let empty_host = EmbeddedHost::start(&empty_builder).await.unwrap();
        let empty_session = empty_host
            .agent()
            .create_session(SessionConfig::default(), CreateSessionOptions::default())
            .await
            .unwrap();
        empty_session.close().await.unwrap();
        empty_host.close().await.unwrap();
    })
    .await
    .expect("install_fixed initial load regression completed");
}
