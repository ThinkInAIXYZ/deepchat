use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::Response,
    routing::{any, post},
};
use dim_agent_aimux::{AimuxModels, AimuxPlugin, ConfiguredModelsPlugin, config::ModelConfigFile};
use dim_agent_capabilities::model_provider::service::{ProviderService, SelectableRequest};
use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_capabilities::{
    defaults, defaults::adapters::MockTools, history::HistoryRenderer, host::*,
};
use dim_agent_runtime::testing::chain_events;
use dim_agent_runtime::{testing::MinimalHost, *};
use dim_agent_types::*;
use futures_util::StreamExt;
use rutis::host::CtxHost;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct Endpoint {
    requests: Arc<Mutex<Vec<Value>>>,
    authorizations: Arc<Mutex<Vec<Option<String>>>>,
}
struct TestServer {
    endpoint: Endpoint,
    url: String,
    cancel: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}
impl TestServer {
    async fn start() -> Self {
        let endpoint = Endpoint::default();
        let router = Router::new()
            .route("/v1/chat/completions", post(respond))
            .route("/v1/messages", post(limit_tool_input))
            .route("/v1/responses", post(respond_responses))
            .route("/v1/tags/responses", post(respond_tags))
            .route(
                "/v1beta/models/test-model:streamGenerateContent",
                post(respond_gemini),
            )
            .with_state(endpoint.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let join = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        Self {
            endpoint,
            url,
            cancel,
            join,
        }
    }
    fn models(&self) -> Arc<AimuxModels> {
        Arc::new(AimuxModels::from_config(configuration(&self.url)).unwrap())
    }
    async fn close(self) {
        self.cancel.cancel();
        self.join.await.unwrap();
    }
}
fn configuration(url: &str) -> ModelConfigFile {
    serde_json::from_value(json!({"defaultModel":{"providerId":"local","modelId":"test-model"},"providers":[{"id":"local","kind":"openai-compatible","baseUrl":url,"models":[{"id":"test-model","contextWindow":128000,"maxOutputTokens":4096,"config":{"maxTokens":4096,"temperature":0}}]}]})).unwrap()
}
fn frame(delta: Value, finish: Value) -> String {
    format!(
        "data: {}\n\n",
        json!({"id":"remote-id","choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    )
}
fn requested_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .and_then(|last| last["content"].as_str())
        .or_else(|| {
            request["input"]
                .as_array()
                .and_then(|items| items.last())
                .and_then(|item| item["content"].as_array())
                .and_then(|parts| parts.first())
                .and_then(|part| part["text"].as_str())
        })
        .or_else(|| {
            request["contents"]
                .as_array()
                .and_then(|contents| contents.last())
                .and_then(|content| content["parts"].as_array())
                .and_then(|parts| parts.first())
                .and_then(|part| part["text"].as_str())
        })
        .unwrap_or_default()
        .to_owned()
}

fn sse_value(events: &[Value]) -> String {
    let mut body = String::new();
    for event in events {
        body.push_str(&format!("data: {event}\n\n"));
    }
    body
}

async fn limit_tool_input(
    State(endpoint): State<Endpoint>,
    Json(request): Json<Value>,
) -> Response {
    let messages = request["messages"].to_string();
    let partial = if messages.contains("partial") {
        r#"{"text":"#
    } else {
        "{}"
    };
    endpoint.requests.lock().unwrap().push(request);
    let mut frames = vec![
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"test-model","usage":{"input_tokens":3,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool_1","name":"echo","input":{}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":partial}}),
    ];
    if messages.contains("closed partial") {
        frames.push(json!({"type":"content_block_stop","index":0}));
    }
    frames.extend([
        json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ]);
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(sse_value(&frames)))
        .unwrap()
}

async fn respond_responses(
    State(endpoint): State<Endpoint>,
    Json(request): Json<Value>,
) -> Response {
    endpoint.requests.lock().unwrap().push(request.clone());
    let usage = if requested_text(&request).contains("omitted") {
        json!({"input_tokens":3,"output_tokens":6,"total_tokens":9})
    } else {
        json!({"input_tokens":3,"output_tokens":6,"total_tokens":9,
            "input_tokens_details":{"cached_tokens":0},
            "output_tokens_details":{"reasoning_tokens":0}})
    };
    let body = sse_value(&[
        json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"message","id":"msg-1","role":"assistant","content":[]}}),
        json!({"type":"response.output_text.delta","item_id":"msg-1","output_index":0,"delta":"hi"}),
        json!({"type":"response.output_item.done","output_index":0,
            "item":{"type":"message","id":"msg-1","role":"assistant",
                "content":[{"type":"output_text","text":"hi"}]}}),
        json!({"type":"response.completed","response":{"id":"resp-1","status":"completed","usage":usage}}),
    ]);
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

async fn respond_tags(State(endpoint): State<Endpoint>, Json(request): Json<Value>) -> Response {
    endpoint.requests.lock().unwrap().push(request.clone());
    let usage = json!({"input_tokens":3,"output_tokens":6,"total_tokens":9,
        "output_tokens_details":{"reasoning_tokens":0}});
    let scenario = requested_text(&request)
        .strip_prefix("tags:")
        .unwrap_or_default()
        .to_owned();
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(responses_tag_script(&scenario, usage)))
        .unwrap()
}

fn responses_text_events(deltas: &[&str], usage: Value) -> String {
    let mut events = vec![json!({"type":"response.output_item.added","output_index":0,
        "item":{"type":"message","id":"msg-1","role":"assistant","content":[]}})];
    for delta in deltas {
        events.push(
            json!({"type":"response.output_text.delta","item_id":"msg-1","output_index":0,"delta":delta}),
        );
    }
    events.push(json!({"type":"response.output_item.done","output_index":0,
        "item":{"type":"message","id":"msg-1","role":"assistant",
            "content":[{"type":"output_text","text":deltas.concat()}]}}));
    events.push(
        json!({"type":"response.completed","response":{"id":"resp-1","status":"completed","usage":usage}}),
    );
    sse_value(&events)
}

fn responses_tag_script(scenario: &str, usage: Value) -> String {
    let deltas: &[&str] = match scenario {
        "convert" => &["<thinking>\nINNER-THOUGHT\n</think", "ing>\n\nFINAL-ANSWER"],
        "inline" => &["inline <thinking>not a tag</thinking> INLINE-ANSWER"],
        "only" => &["<thinking>EVERYTHING-INSIDE</thinking>"],
        "thin" => &["<thi", "n\nSTILL-TEXT"],
        "unclosed" => &["<thinkin", "g>\nNEVER-CLOSED"],
        _ => panic!("unknown tag scenario: {scenario}"),
    };
    responses_text_events(deltas, usage)
}

async fn respond_gemini(State(endpoint): State<Endpoint>, Json(request): Json<Value>) -> Response {
    endpoint.requests.lock().unwrap().push(request.clone());
    let mut usage = json!({"promptTokenCount":3,"candidatesTokenCount":6,"totalTokenCount":9});
    if requested_text(&request).contains("thinking") {
        usage["thoughtsTokenCount"] = json!(2);
        usage["totalTokenCount"] = json!(11);
    }
    let body = sse_value(&[json!({
        "candidates":[{
            "content":{"parts":[{"text":"hi"}],"role":"model"},
            "finishReason":"STOP",
            "index":0
        }],
        "usageMetadata":usage
    })]);
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

async fn respond(
    State(endpoint): State<Endpoint>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    endpoint.requests.lock().unwrap().push(request.clone());
    endpoint.authorizations.lock().unwrap().push(
        headers
            .get("authorization")
            .map(|value| value.to_str().unwrap().to_owned()),
    );
    let messages = request["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let prompt = last["content"].as_str().unwrap_or("");
    if prompt.starts_with("reject401") {
        return Response::builder()
            .status(401)
            .header("content-type", "application/json")
            .header("x-request-id", "fixture-request-id")
            .header("x-unregistered", "private-response-value")
            .header("set-cookie", "private-cookie-value")
            .body(Body::from(
                r#"{"error":{"message":"Expired credential","code":"token_expired"}}"#,
            ))
            .unwrap();
    }
    if prompt == "slowheaders" {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let (data, hold) = if last["role"] == "tool" {
        (
            frame(json!({"content":"tool completed"}), json!("stop")) + "data: [DONE]\n\n",
            false,
        )
    } else if prompt == "tool" || prompt == "unauthorized" || prompt == "length" {
        let name = if prompt == "unauthorized" {
            "forbidden"
        } else {
            "echo"
        };
        let mut data = frame(
            json!({"tool_calls":[{"index":0,"id":"call-1","type":"function","function":{"name":name,"arguments":"{\"text\":"}}]}),
            Value::Null,
        );
        data += &frame(
            json!({"tool_calls":[{"index":0,"function":{"arguments":"\"result text\"}"}}]}),
            Value::Null,
        );
        data += &frame(
            json!({}),
            json!(if prompt == "length" {
                "length"
            } else {
                "tool_calls"
            }),
        );
        data += "data: [DONE]\n\n";
        (data, false)
    } else if prompt == "wait" {
        (frame(json!({"content":"started"}), Value::Null), true)
    } else if prompt == "usage-nodetails" {
        let mut data = frame(json!({"content":"hello"}), json!("stop"));
        data += &format!(
            "data: {}\n\n",
            json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3}})
        );
        data += "data: [DONE]\n\n";
        (data, false)
    } else if prompt == "usage-zero" {
        let mut data = frame(json!({"content":"hi"}), json!("stop"));
        data += &format!(
            "data: {}\n\n",
            json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":6,"completion_tokens_details":{"reasoning_tokens":0}}})
        );
        data += "data: [DONE]\n\n";
        (data, false)
    } else if prompt == "usage-reasoning" {
        let mut data = frame(json!({"content":"hi"}), json!("stop"));
        data += &format!(
            "data: {}\n\n",
            json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":6,"completion_tokens_details":{"reasoning_tokens":2}}})
        );
        data += "data: [DONE]\n\n";
        (data, false)
    } else if prompt == "truncated" {
        (frame(json!({"content":"partial"}), Value::Null), false)
    } else {
        let mut data = frame(json!({"reasoning_content":"thinking"}), Value::Null);
        data += &frame(json!({"content":"hello"}), json!("stop"));
        data += &format!(
            "data: {}\n\n",
            json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":2}}})
        );
        data += "data: [DONE]\n\n";
        (data, true)
    };
    let body = Body::from_stream(async_stream::stream! {
        yield Ok::<_, Infallible>(data);
        if hold { std::future::pending::<()>().await; }
    });
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(body)
        .unwrap()
}
fn builder(models: Arc<AimuxModels>, tools: Arc<dyn ToolDriver>) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig {
        model: models.default_model().clone(),
        ..Default::default()
    });
    defaults::install_with_process_model(&mut builder);
    builder
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .session_value(Arc::new(ToolHost::new(tools)));
    dim_agent_aimux::install(&mut builder);
    builder
}
async fn model_agent(models: Arc<AimuxModels>, custom: Option<AgentBuilder>) -> MinimalHost {
    model_agent_with_recording(models, custom, Default::default()).await
}

async fn model_agent_with_recording(
    models: Arc<AimuxModels>,
    custom: Option<AgentBuilder>,
    instance: dim_agent_aimux::ModelRequestRecording,
) -> MinimalHost {
    let mut builder = custom.unwrap_or_else(|| builder(models.clone(), Arc::new(MockTools)));
    builder
        .plugin(move |_| {
            Ok(Box::new(
                AimuxPlugin::default().with_recording(instance.clone()),
            ))
        })
        .plugin(move |_| Ok(Box::new(ConfiguredModelsPlugin(models.clone()))));
    MinimalHost::start(&builder).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_configured_profile_resolves_no_modality_connection() {
    let server = TestServer::start().await;
    let host = model_agent(server.models(), None).await;
    let selectable = host.root().get::<ProviderService>().unwrap();
    assert!(
        selectable
            .selectable(SelectableRequest {})
            .await
            .unwrap()
            .modality
            .is_empty()
    );
    let modality = host.root().get::<ModalityConnectionHost>().unwrap();
    let refused = modality
        .0
        .resolve_for_modality(
            ModalityTarget {
                target: ModelId {
                    provider_id: "local".into(),
                    model_id: "test-model".into(),
                },
                operation: "image.generate".into(),
            },
            CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(
        refused,
        HostError::Failed {
            kind: HostErrorKind::InvalidRequest,
            ..
        }
    ));
    assert_eq!(
        refused.to_string(),
        "Model does not declare the image.generate operation"
    );
    let unknown = modality
        .0
        .resolve_for_modality(
            ModalityTarget {
                target: ModelId {
                    provider_id: "local".into(),
                    model_id: "missing".into(),
                },
                operation: "image.generate".into(),
            },
            CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
    assert!(
        unknown.to_string().starts_with("Model is not configured"),
        "{unknown}"
    );
    host.close().await.unwrap();
    server.close().await;
}

fn session_config() -> SessionConfig {
    SessionConfig {
        model: ModelSelection {
            provider_id: "local".into(),
            model_id: "test-model".into(),
            capability_snapshot: None,
            config: None,
            metadata: None,
        },
        system_prompt: "system instructions".into(),
        tools: Some(vec!["echo".into()]),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn process_requests_use_connection_snapshots_and_release_retained_streams_on_close() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let first = TestServer::start().await;
        let second = TestServer::start().await;
        let root = rutis::Ctx::root().unwrap();
        root.plugin(AimuxPlugin::default()).await.unwrap();
        let host = root.get::<ModelHost>().unwrap();
        let request = |text: &str| Arc::new(ModelRequest::new("logical-provider", "test-model", vec![Message::text(Role::User, text)]));
        let connection = |server: &TestServer, key: &str| {
            ModelConnection::Http(HttpModelConnection {
                api_key: None,
                network: Default::default(),
                protocol: ModelProtocol::OpenaiCompatible,
                base_url: server.url.clone(),
                bearer: Some(key.to_owned()),
                headers: Default::default(),
                preset: None,
            })
        };
        for (server, key) in [(&first, "first-secret"), (&second, "second-secret")] {
            let mut stream = host.0.invoke(request("text"), connection(server, key), CancellationToken::new()).await.unwrap();
            while let Some(chunk) = stream.next().await { chunk.unwrap(); }
            assert_eq!(*server.endpoint.authorizations.lock().unwrap(), [Some(format!("Bearer {key}"))]);
            assert!(!server.endpoint.requests.lock().unwrap()[0].to_string().contains(key));
        }
        let failure = host.0.invoke(request("reject401"), connection(&second, "expired-secret"), CancellationToken::new()).await.err().unwrap();
        assert!(matches!(&failure, HostError::Failed { kind: HostErrorKind::Http { status: Some(401), code: Some(code) }, .. } if code == "token_expired"));
        assert!(!failure.to_string().contains("expired-secret"));
        let unused = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = unused.local_addr().unwrap();
        drop(unused);
        let failure = host.0.invoke(request("text"), ModelConnection::Http(HttpModelConnection {
 api_key: None,
            network: Default::default(),
            protocol: ModelProtocol::OpenaiCompatible,
            base_url: format!("http://user:url-secret@{address}/v1?api-key=query-secret"),
            headers: Default::default(), bearer: None, preset: None,
        }), CancellationToken::new()).await.err().unwrap();
        assert!(!failure.to_string().contains("query-secret"));
        assert!(!failure.to_string().contains("url-secret"));
        let failure = host.0.invoke(request("text"), ModelConnection::Http(HttpModelConnection {
 api_key: None,
            network: Default::default(),
            protocol: ModelProtocol::OpenaiCompatible, base_url: first.url.clone(),
            headers: Default::default(), bearer: Some("header-secret\n".into()), preset: None,
        }), CancellationToken::new()).await.err().unwrap();
        assert!(!failure.to_string().contains("header-secret"));
        let mut unpolled = host.0.invoke(request("wait"), connection(&first, "unpolled"), CancellationToken::new()).await.unwrap();
        let mut partial = host.0.invoke(request("wait"), connection(&second, "partial"), CancellationToken::new()).await.unwrap();
        assert!(matches!(partial.next().await.unwrap().unwrap(), ModelChunk::MessageStart { .. }));
        assert!(matches!(partial.next().await.unwrap().unwrap(), ModelChunk::Text(_)));
        root.shutdown().await.unwrap();
        for stream in [&mut unpolled, &mut partial] {
            assert!(matches!(
                stream.next().await,
                Some(Err(HostError::Failed {
                    kind: HostErrorKind::OwnerClosed,
                    ..
                }))
            ));
            assert!(stream.next().await.is_none());
        }
        assert!(matches!(host.0.invoke(request("text"), connection(&first, "old"), CancellationToken::new()).await,
            Err(HostError::Failed { kind: HostErrorKind::OwnerClosed, .. })));
        let next = rutis::Ctx::root().unwrap();
        next.plugin(AimuxPlugin::default()).await.unwrap();
        let mut stream = next.get::<ModelHost>().unwrap().0.invoke(request("text"), connection(&first, "new"), CancellationToken::new()).await.unwrap();
        while let Some(chunk) = stream.next().await { chunk.unwrap(); }
        next.shutdown().await.unwrap();
        first.close().await; second.close().await;
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_http_text_usage_tools_and_continuation_follow_agent_events() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        let session = agent.create_session(session_config(), Default::default()).await.unwrap();
        session.submit("text".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::Thinking(data) if data.delta == "thinking")));
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::Text(data) if data.delta == "hello")));
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::ModelUsage(data) if data.usage.prompt_tokens == 10. && data.usage.total_tokens == 13. && data.usage.cache_read_tokens == Some(2.))));
        let call = events
            .iter()
            .find_map(|e| match &e.kind {
                EventKind::ModelCall(call) => Some(call),
                _ => None,
            })
            .unwrap();
        let metadata = call.request.metadata.as_ref().unwrap();
        assert_eq!(metadata.session_id.as_deref(), Some(session.id()));
        assert_eq!(metadata.turn_id.as_deref(), Some(call.turn_id.as_str()));
        assert_eq!(metadata.extensions["requestId"], call.request_id);
        assert!(metadata.run_id.is_none());
        session.submit("tool".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::ToolResult(data) if data.results[0].result.content == ToolContent::Text("result text".into()))));
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::Text(data) if data.delta == "tool completed")));
        assert!(matches!(
            events
                .iter()
                .rfind(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                .unwrap()
                .kind,
            EventKind::TurnEnd(TurnEndData {
                outcome: TurnOutcome::Completed { .. },
                ..
            })
        ));
        let requests = server.endpoint.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert!(!request.to_string().contains("cache_control"), "{request}");
        }
        assert_eq!(requests[0]["model"], "test-model");
        assert_eq!(requests[0]["temperature"].as_f64(), Some(0.));
        let system = requests[0]["messages"][0]["content"]
            .as_str()
            .expect("the request's system text");
        assert!(
            system.starts_with("system instructions\n\n# How to read your input"),
            "{system:?}"
        );
        assert!(
            system.ends_with("they do not renew any permission."),
            "{system:?}"
        );
        assert_eq!(requests[2]["messages"].as_array().unwrap().last().unwrap()["content"], "result text");

        let mut explicit = session_config();
        explicit.model.config = Some(ModelConfig {
            temperature: Some(0.375),
            ..Default::default()
        });
        explicit.model.metadata = Some(serde_json::from_value(json!({
            "sessionId": "stale-session", "turnId": "stale-turn", "requestId": "stale-request",
            "runId": "caller-run", "traceId": "caller-trace", "experiment": "selected"
        })).unwrap());
        let selected = agent.create_session(explicit, Default::default()).await.unwrap();
        selected.submit("text".into(), InputMode::Queue, "main").await.unwrap();
        selected.idle("main").await.unwrap();
        let events = chain_events(&selected, "main", ..).await.unwrap();
        let call = events
            .iter()
            .find_map(|e| match &e.kind {
                EventKind::ModelCall(call) => Some(call),
                _ => None,
            })
            .unwrap();
        assert_eq!(call.request.config.as_ref().unwrap().temperature, Some(0.375));
        assert_eq!(call.request.config.as_ref().unwrap().max_tokens, None, "An explicit model configuration must not inherit catalog fields");
        let metadata = call.request.metadata.as_ref().unwrap();
        assert_eq!(metadata.session_id.as_deref(), Some(selected.id()));
        assert_eq!(metadata.turn_id.as_deref(), Some(call.turn_id.as_str()));
        assert_eq!(metadata.extensions["requestId"], call.request_id);
        assert_eq!(metadata.run_id.as_deref(), Some("caller-run"));
        assert_eq!(metadata.trace_id.as_deref(), Some("caller-trace"));
        assert_eq!(metadata.extensions["experiment"], "selected");
        let requests = server.endpoint.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[3]["temperature"].as_f64(), Some(0.375));
        assert!(requests[3].get("max_tokens").is_none());
        agent.close().await.unwrap(); server.close().await;
    }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_usage_without_details_records_cache_read_as_unknown() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .submit("usage-nodetails".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::ModelUsage(data)
            if data.usage.prompt_tokens == 10.
                && data.usage.total_tokens == 13.
                && data.usage.cache_read_tokens.is_none()))
        );
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_reasoning_tokens_reach_the_recorded_usage() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .submit("usage-reasoning".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let recorded = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::ModelUsage(data) => Some(serde_json::to_value(&data.usage).unwrap()),
                _ => None,
            })
            .expect("the reply's usage fact");
        assert_eq!(recorded["completionTokens"].as_f64(), Some(6.0));
        assert_eq!(
            recorded["reasoningTokens"].as_f64(),
            Some(2.0),
            "{recorded}"
        );
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

fn configuration_of(base: &str, kind: &str) -> ModelConfigFile {
    serde_json::from_value(json!({"defaultModel":{"providerId":"local","modelId":"test-model"},"providers":[{"id":"local","kind":kind,"baseUrl":base,"models":[{"id":"test-model","contextWindow":128000,"maxOutputTokens":4096,"config":{"maxTokens":4096,"temperature":0}}]}]})).unwrap()
}

async fn protocol_session(
    server: &TestServer,
    kind: &str,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let root = server.url.trim_end_matches("/v1");
    let base = match kind {
        "gemini" => format!("{root}/v1beta"),
        _ => server.url.clone(),
    };
    let models = Arc::new(AimuxModels::from_config(configuration_of(&base, kind)).unwrap());
    let agent = model_agent(models, None).await;
    let session = agent
        .create_session(session_config(), Default::default())
        .await
        .unwrap();
    (agent, session)
}

async fn tagged_session(server: &TestServer) -> (MinimalHost, dim_agent_runtime::Session) {
    let base = format!("{}/tags", server.url);
    let models =
        Arc::new(AimuxModels::from_config(configuration_of(&base, "openai-responses")).unwrap());
    let agent = model_agent(models, None).await;
    let session = agent
        .create_session(session_config(), Default::default())
        .await
        .unwrap();
    (agent, session)
}

async fn recorded_usage(session: &dim_agent_runtime::Session) -> Value {
    let events = chain_events(session, "main", ..).await.unwrap();
    events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelUsage(data) => Some(serde_json::to_value(&data.usage).unwrap()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the reply's usage fact: {events:?}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_without_details_records_no_reasoning_count() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .submit("usage-nodetails".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let usage = recorded_usage(&session).await;
        assert_eq!(usage["completionTokens"].as_f64(), Some(3.0));
        assert_eq!(usage.get("reasoningTokens"), None, "{usage}");
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_with_a_zero_reasoning_count_records_zero() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .submit("usage-zero".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let usage = recorded_usage(&session).await;
        assert_eq!(usage["completionTokens"].as_f64(), Some(6.0));
        assert_eq!(usage["reasoningTokens"].as_f64(), Some(0.0), "{usage}");
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gemini_without_a_thoughts_count_records_zero() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let (agent, session) = protocol_session(&server, "gemini").await;
        session
            .submit("text".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let usage = recorded_usage(&session).await;
        assert_eq!(usage["completionTokens"].as_f64(), Some(6.0));
        assert_eq!(usage["reasoningTokens"].as_f64(), Some(0.0), "{usage}");
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_records_only_reported_cache_and_reasoning_counts() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        for (prompt, expected) in [("omitted", None), ("zero", Some(json!(0.0)))] {
            let (agent, session) = protocol_session(&server, "openai-responses").await;
            session
                .submit(prompt.into(), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let usage = recorded_usage(&session).await;
            assert_eq!(usage["completionTokens"].as_f64(), Some(6.0));
            assert_eq!(usage.get("cacheReadTokens"), expected.as_ref(), "{usage}");
            assert_eq!(usage.get("reasoningTokens"), expected.as_ref(), "{usage}");
            agent.close().await.unwrap();
        }
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupt_releases_native_request_and_keeps_other_branches_usable() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        let session = agent.create_session(session_config(), Default::default()).await.unwrap();
        session.submit("wait".into(), InputMode::Queue, "main").await.unwrap();
        while session
            .line("main")
            .and_then(|owner| {
                owner.service::<dim_agent_capabilities::model_provider::ModelProvider>()
            })
            .unwrap()
            .progress()
            .text
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let branch = session.branch("main".into(), 0, BranchOptions { prompt: "text".into(), source: BranchSource::Host { operation_id: "branch".into() }, title: None }).await.unwrap();
        session.stop("main", "user stop".into()).await.unwrap();
        session.idle(&branch).await.unwrap();
        assert!(chain_events(&session, "main", ..).await.unwrap().iter().any(|e| matches!(&e.kind, EventKind::ModelOutputEnd(data) if matches!(data.outcome, ModelOutputOutcome::Cancelled { .. }))));
        assert!(chain_events(&session, &branch, ..).await.unwrap().iter().any(|e| matches!(&e.kind, EventKind::Text(data) if data.delta == "hello")));
        session.submit("text".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        agent.close().await.unwrap(); server.close().await;
    }).await.unwrap();
}

#[tokio::test]
async fn anthropic_output_limits_never_dispatch_a_truncated_tool() {
    let server = TestServer::start().await;
    let mut config = configuration(&server.url);
    config.providers[0].kind = ModelProtocol::Anthropic;
    let agent = model_agent(Arc::new(AimuxModels::from_config(config).unwrap()), None).await;
    for prompt in ["partial", "valid object", "closed partial"] {
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .submit(prompt.into(), InputMode::Queue, "main")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
            .await
            .unwrap()
            .unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            output_failure(&events).is_some_and(|error| error.contains("max_tokens")),
            "{events:?}"
        );
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::ModelOutputEnd(data) if matches!(&data.outcome,
                ModelOutputOutcome::Failed { failure: Some(failure), .. }
                    if failure.kind == ModelFailureKind::OutputLimit))));
        assert!(
            matches!(
                events.iter().rev().find_map(|event| match &event.kind {
                    EventKind::TurnEnd(data) => Some(&data.outcome),
                    _ => None,
                }),
                Some(TurnOutcome::Completed { reason }) if reason == "output_limit"
            ),
            "{prompt}: {events:?}"
        );
        for event in &events {
            match &event.kind {
                EventKind::ToolCall(_) => panic!("truncated call was dispatched"),
                EventKind::ToolResult(data) => {
                    assert!(data.call_event_id.is_none());
                    assert!(
                        data.results
                            .iter()
                            .all(|entry| entry.result.is_error == Some(true))
                    );
                }
                _ => {}
            }
        }
        session.close().await.unwrap();
        let mut requests = server.endpoint.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "one continuation for {prompt}");
        requests.clear();
    }
    agent.close().await.unwrap();
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_native_outputs_do_not_execute_tools_or_invent_usage() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let agent = model_agent(server.models(), None).await;
        for prompt in ["truncated", "length"] {
            let session = agent.create_session(session_config(), Default::default()).await.unwrap();
            session.submit(prompt.into(), InputMode::Queue, "main").await.unwrap();
            session.idle("main").await.unwrap();
            let events = chain_events(&session, "main", ..).await.unwrap();
            assert!(events.iter().any(|e| matches!(&e.kind, EventKind::ModelOutputEnd(data) if matches!(data.outcome, ModelOutputOutcome::Failed { .. }))), "{prompt}: {events:?}");
            assert!(!events.iter().any(|e| matches!(&e.kind, EventKind::ToolCall(_) | EventKind::ModelUsage(_)) || matches!(&e.kind, EventKind::ToolResult(data) if data.call_event_id.is_some())), "{prompt}: {events:?}");
            session.close().await.unwrap();
        }
        let session = agent.create_session(session_config(), Default::default()).await.unwrap();
        session.submit("unauthorized".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let call_event = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::ToolCall(data) => Some((event, data)),
                _ => None,
            })
            .expect("the refused call is committed");
        let call = call_event
            .1
            .calls
            .iter()
            .find(|call| call.name == "forbidden")
            .expect("the call the output asked for");
        let (error, result_batch) = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::ToolResult(data) => Some(data),
                _ => None,
            })
            .flat_map(|data| data.results.iter().map(move |entry| (entry, data)))
            .find_map(|(entry, data)| {
                let refused = entry.call_id == call.id && entry.result.is_error == Some(true);
                refused.then_some((&entry.result, data))
            })
            .expect("the refused call settles as its own error result");
        assert_eq!(result_batch.call_event_id.as_deref(), Some(call_event.0.id.as_str()), "{events:?}");
        let text = match &error.content {
            ToolContent::Text(text) => text.clone(),
            other => panic!("the refusal result is text: {other:?}"),
        };
        assert!(text.starts_with("Unknown tool: forbidden"), "{text:?}");
        assert!(!events.iter().any(|e| matches!(&e.kind, EventKind::ModelUsage(_))), "{events:?}");
        assert!(matches!(
            events.iter().rfind(|event| matches!(event.kind, EventKind::TurnEnd(_))).unwrap().kind,
            EventKind::TurnEnd(TurnEndData { outcome: TurnOutcome::Completed { .. }, .. })
        ), "{events:?}");
        let requests = server.endpoint.requests.lock().unwrap().clone();
        assert!(
            requests.iter().any(|request| request["messages"].as_array().is_some_and(|messages| messages.iter().any(|message| {
                message["role"] == "tool" && message["tool_call_id"] == call.id && message["content"].as_str() == Some(text.as_str())
            }))),
            "the error result goes back to the model inside the same turn"
        );
        session.close().await.unwrap();
        agent.close().await.unwrap(); server.close().await;
    }).await.unwrap();
}

#[tokio::test]
async fn model_configuration_rejects_unknown_models_before_session_start() {
    let server = TestServer::start().await;
    let agent = model_agent(server.models(), None).await;
    let mut config = session_config();
    config.model.model_id = "not-registered".into();
    assert!(
        agent
            .create_session(config, Default::default())
            .await
            .is_err()
    );
    assert!(agent.sessions().is_empty());
    assert!(server.endpoint.requests.lock().unwrap().is_empty());
    agent.close().await.unwrap();
    server.close().await;
}

#[test]
fn a_model_entry_without_window_facts_fails_loading_and_names_the_model() {
    let configuration = |context_window: Option<u64>, max_output_tokens: Option<u64>| {
        serde_json::from_value::<ModelConfigFile>(json!({
            "defaultModel": {"providerId": "local", "modelId": "test-model"},
            "providers": [{"id": "local", "kind": "openai-compatible",
                "baseUrl": "http://127.0.0.1:9/v1",
                "models": [{"id": "test-model", "contextWindow": context_window,
                    "maxOutputTokens": max_output_tokens, "config": {"maxTokens": 4096}}]}]
        }))
        .unwrap()
    };
    for (context_window, max_output_tokens, field) in [
        (None, Some(4096), "contextWindow"),
        (Some(0), Some(4096), "contextWindow"),
        (Some(128_000), None, "maxOutputTokens"),
        (Some(128_000), Some(0), "maxOutputTokens"),
    ] {
        let error = AimuxModels::from_config(configuration(context_window, max_output_tokens))
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains(&format!("local.test-model.{field}")),
            "{error}"
        );
    }
}

#[test]
fn a_compatible_preset_is_one_the_adapter_builds() {
    let configuration = |preset: &str| {
        serde_json::from_value::<ModelConfigFile>(json!({
            "defaultModel": {"providerId": "local", "modelId": "test-model"},
            "providers": [{"id": "local", "kind": "openai-compatible",
                "baseUrl": "http://127.0.0.1:9/v1",
                "compatible": {"preset": preset},
                "models": [{"id": "test-model", "contextWindow": 128_000,
                    "maxOutputTokens": 4096, "config": {"maxTokens": 4096}}]}]
        }))
        .unwrap()
    };
    let error = AimuxModels::from_config(configuration("anthropic"))
        .expect_err("anthropic is not a compatible preset");
    assert!(
        error
            .to_string()
            .contains("Unknown compatible preset: anthropic"),
        "{error}"
    );
    for preset in ["deepseek", "xai", "moonshotai", "aihubmix", "zenmux"] {
        AimuxModels::from_config(configuration(preset))
            .unwrap_or_else(|error| panic!("{preset}: {error}"));
    }
}

#[test]
fn configured_top_k_on_the_openai_chat_protocol_names_the_setting_and_the_alternative() {
    let configuration = |kind: &str, top_k: Option<f64>| {
        let mut config = json!({
            "defaultModel": {"providerId": "local", "modelId": "test-model"},
            "providers": [{"id": "local", "kind": kind,
                "baseUrl": "http://127.0.0.1:9/v1",
                "models": [{"id": "test-model", "contextWindow": 128_000,
                    "maxOutputTokens": 4096,
                    "config": {"maxTokens": 4096}}]}]
        });
        if let Some(top_k) = top_k {
            config["providers"][0]["models"][0]["config"]["topK"] = json!(top_k);
        }
        serde_json::from_value::<ModelConfigFile>(config).unwrap()
    };
    let error = AimuxModels::from_config(configuration("openai-chat", Some(1.0)))
        .expect_err("the OpenAI Chat protocol does not send top_k");
    let message = error.to_string();
    assert!(message.contains("config.topK"), "{message}");
    assert!(message.contains("openai-compatible"), "{message}");
    AimuxModels::from_config(configuration("openai-chat", None)).unwrap();
    AimuxModels::from_config(configuration("openai-compatible", Some(1.0))).unwrap();
}

#[test]
fn a_network_block_refuses_values_the_transport_cannot_use() {
    let configuration = |network: Value| {
        serde_json::from_value::<ModelConfigFile>(json!({
            "defaultModel": {"providerId": "local", "modelId": "test-model"},
            "providers": [{"id": "local", "kind": "openai-compatible",
                "baseUrl": "http://127.0.0.1:9/v1",
                "network": network,
                "models": [{"id": "test-model", "contextWindow": 128_000,
                    "maxOutputTokens": 4096, "config": {"maxTokens": 4096}}]}]
        }))
        .unwrap()
    };
    for network in [
        json!({"proxy": "socks5://localhost:1080"}),
        json!({"proxy": "https://host/path"}),
        json!({"proxy": "https://host?secret=value"}),
    ] {
        let error = AimuxModels::from_config(configuration(network.clone()))
            .expect_err("a proxy the transport cannot use");
        assert_eq!(
            error.to_string(),
            "Invalid proxy for local: an HTTP or HTTPS root URL is required",
            "{network}"
        );
    }
    for network in [
        json!({"timeoutMs": 0}),
        json!({"timeoutMs": 9_007_199_254_740_992u64}),
    ] {
        let error = AimuxModels::from_config(configuration(network.clone()))
            .expect_err("a timeout outside the safe integer range");
        assert_eq!(
            error.to_string(),
            "Invalid network timeout for local: a positive safe integer is required",
            "{network}"
        );
    }
    for network in [
        json!({"proxy": "https://proxy.example.test/"}),
        json!({"timeoutMs": 30_000}),
        json!({}),
    ] {
        AimuxModels::from_config(configuration(network)).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_network_block_reaches_the_connection_a_request_resolves() {
    let server = TestServer::start().await;
    let config: ModelConfigFile = serde_json::from_value(json!({
        "defaultModel": {"providerId": "local", "modelId": "test-model"},
        "providers": [{"id": "local", "kind": "openai-compatible",
            "baseUrl": server.url,
            "network": {"proxy": "http://127.0.0.1:9/", "timeoutMs": 45},
            "models": [{"id": "test-model", "contextWindow": 128_000,
                "maxOutputTokens": 4096, "config": {"maxTokens": 4096}}]}]
    }))
    .unwrap();
    let agent = model_agent(Arc::new(AimuxModels::from_config(config).unwrap()), None).await;
    let resolver = agent.root().get::<ProviderConnectionResolver>().unwrap();
    let request = Arc::new(ModelRequest::new(
        "local",
        "test-model",
        vec![Message::text(Role::User, "hi")],
    ));
    let resolved = resolver
        .0
        .resolve(request, CancellationToken::new())
        .await
        .unwrap();
    let ModelConnection::Http(connection) = resolved.connection else {
        panic!("the development profile resolves an HTTP connection")
    };
    assert_eq!(
        connection.network.proxy.as_deref(),
        Some("http://127.0.0.1:9/")
    );
    assert_eq!(connection.network.timeout_ms, Some(45));
    agent.close().await.unwrap();
    server.close().await;
}

struct CountingTools {
    inner: MockTools,
    executions: Arc<std::sync::atomic::AtomicUsize>,
}
impl ToolDriver for CountingTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        self.inner.definitions()
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        self.executions
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.execute(call, context, cancel)
    }
}

struct OverrideRequest {
    remove_tools: bool,
    timeline: rutis::host::Key<Timeline>,
}
impl rutis::host::DynPlugin for OverrideRequest {
    fn name(&self) -> &str {
        "test.final-model-request"
    }
    fn injects(&self) -> Vec<rutis::host::TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(
        &'a self,
        ctx: &'a rutis::Ctx,
    ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let remove_tools = self.remove_tools;
            dim_agent_runtime::testing::timeline_before(
                &timeline,
                ctx,
                self.name(),
                &["model/call"],
                move |mut event| {
                    let EventKind::ModelCall(call) = &mut event.kind else {
                        unreachable!()
                    };
                    let request = Arc::make_mut(&mut call.request);
                    request.provider_id = "selected".into();
                    request.model_id = "selected-model".into();
                    request.system = Some(Arc::new(SystemPrompt::Text("final system".into())));
                    request.config = Some(ModelConfig {
                        max_tokens: Some(17.),
                        temperature: Some(0.),
                        ..Default::default()
                    });
                    if remove_tools {
                        request.tools = Some(Arc::new(Vec::new()));
                    }
                    Ok(event)
                },
            )?;
            Ok(rutis::host::Effect::Done)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn before_committed_request_controls_model_settings_and_tool_admission() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let original = TestServer::start().await;
        let selected = TestServer::start().await;
        let mut config = configuration(&original.url);
        config.providers.push(dim_agent_aimux::config::ProviderConfig {
            id: "selected".into(),
            kind: dim_agent_aimux::config::ProviderKind::OpenaiCompatible,
            api_key_env: None,
            base_url: selected.url.clone(),
            network: Default::default(),
            headers: Default::default(),
            compatible: None,
            models: vec![dim_agent_aimux::config::ModelEntry {
                id: "selected-model".into(),
                context_window: Some(128_000),
                max_output_tokens: Some(4096),
                config: ModelConfig {
                    max_tokens: Some(99.),
                    temperature: Some(0.8),
                    ..Default::default()
                },
            }],
        });
        let models = Arc::new(AimuxModels::from_config(config).unwrap());
        for remove_tools in [false, true] {
            let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let tools = CountingTools { inner: MockTools, executions: executions.clone() };
            let mut builder = builder(models.clone(), Arc::new(tools));
            builder.require_feature(Feature::new("test.final-model-request").branch("test.final-model-request", move |names| Ok(Box::new(OverrideRequest { remove_tools, timeline: names.key()? }))));
            let agent = model_agent(models.clone(), Some(builder)).await;
            let session = agent.create_session(session_config(), Default::default()).await.unwrap();
            session.submit("tool".into(), InputMode::Queue, "main").await.unwrap();
            session.idle("main").await.unwrap();
            let events = chain_events(&session, "main", ..).await.unwrap();
            if remove_tools {
                let call_event = events
                    .iter()
                    .find_map(|event| match &event.kind {
                        EventKind::ToolCall(data) => Some((event, data)),
                        _ => None,
                    })
                    .expect("the refused echo call is committed");
                let call = call_event
                    .1
                    .calls
                    .iter()
                    .find(|call| call.name == "echo")
                    .expect("the call the output asked for");
                let (error, result_batch) = events
                    .iter()
                    .filter_map(|event| match &event.kind {
                        EventKind::ToolResult(data) => Some(data),
                        _ => None,
                    })
                    .flat_map(|data| data.results.iter().map(move |entry| (entry, data)))
                    .find_map(|(entry, data)| {
                        let refused =
                            entry.call_id == call.id && entry.result.is_error == Some(true);
                        refused.then_some((&entry.result, data))
                    })
                    .expect("the refused echo call settles as its own error result");
                assert_eq!(result_batch.call_event_id.as_deref(), Some(call_event.0.id.as_str()), "{events:?}");
                let error_text = match &error.content {
                    ToolContent::Text(text) => text.clone(),
                    other => panic!("the refusal result is text: {other:?}"),
                };
                assert!(error_text.starts_with("Unknown tool: echo"), "{error_text:?}");
                assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 0, "the refused call never reaches the handler");
                let end = events
                    .iter()
                    .rfind(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                    .unwrap();
                assert!(matches!(
                    end.kind,
                    EventKind::TurnEnd(TurnEndData { outcome: TurnOutcome::Completed { .. }, .. })
                ), "{events:?}");
                let requests = selected.endpoint.requests.lock().unwrap().clone();
                assert!(
                    requests.iter().any(|request| request["messages"].as_array().is_some_and(|messages| messages.iter().any(|message| {
                        message["role"] == "tool" && message["tool_call_id"] == call.id && message["content"].as_str() == Some(error_text.as_str())
                    }))),
                    "the error result goes back to the model inside the same turn"
                );
            } else {
                assert!(events.iter().any(|event| matches!(&event.kind, EventKind::Text(text) if text.delta == "tool completed")));
            }
            let requests = std::mem::take(&mut *selected.endpoint.requests.lock().unwrap());
            assert_eq!(requests.len(), 2);
            for request in requests {
                assert_eq!(request["model"], "selected-model");
                assert_eq!(request["messages"][0]["content"], "final system");
                assert_eq!(request["max_tokens"], 17);
                assert_eq!(request["temperature"].as_f64(), Some(0.));
                assert_eq!(request.get("tools").is_none(), remove_tools);
            }
            agent.close().await.unwrap();
        }
        assert!(original.endpoint.requests.lock().unwrap().is_empty());
        original.close().await; selected.close().await;
    }).await.unwrap();
}

struct Recording {
    directory: std::path::PathBuf,
    instance: dim_agent_aimux::ModelRequestRecording,
}

impl Recording {
    fn start() -> Self {
        let directory =
            std::env::temp_dir().join(format!("dim-recording-{}", uuid::Uuid::new_v4()));
        let instance = dim_agent_aimux::ModelRequestRecording::default();
        instance.set_directory(Some(&directory)).unwrap();
        Self {
            directory,
            instance,
        }
    }

    fn plugin(&self) -> AimuxPlugin {
        AimuxPlugin::default().with_recording(self.instance.clone())
    }

    fn restart(&self) {
        self.instance.set_directory(None).unwrap();
        self.instance.set_directory(Some(&self.directory)).unwrap();
    }

    fn lines(&self) -> Vec<Value> {
        std::fs::read_to_string(self.directory.join("recordings.jsonl"))
            .unwrap_or_default()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn wait(&self, count: usize, matches: impl Fn(&Value) -> bool) -> Vec<Value> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let lines: Vec<Value> = self
                .lines()
                .into_iter()
                .filter(|line| matches(line))
                .collect();
            if lines.len() >= count {
                return lines;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the recording was not written: {lines:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[cfg(unix)]
    fn assert_private(&self) {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::fs::metadata(&self.directory).unwrap();
        assert_eq!(directory.permissions().mode() & 0o777, 0o700);
        let file = std::fs::metadata(self.directory.join("recordings.jsonl")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let _ = self.instance.set_directory(None);
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn overlapping_recorders_append_complete_jsonl_lines() {
    use aimux_devtools::recording::{JsonlRecorder, OutcomeRecord, OutcomeStatus, Recorder};

    let directory =
        std::env::temp_dir().join(format!("dim-recording-overlap-{}", uuid::Uuid::new_v4()));
    let recorders: Vec<_> = (0..2)
        .map(|_| JsonlRecorder::try_new(&directory).unwrap())
        .collect();
    let options = aimux_provider::options::CallOptions::new(
        aimux_core::prompt::convert_to_language_model_prompt(
            &[aimux_provider_utils::message::ModelMessage::user(
                "x".repeat(16_384),
            )],
            None,
            None,
        )
        .unwrap(),
    );
    for index in 0..128 {
        for (writer, recorder) in recorders.iter().enumerate() {
            let id = format!("writer-{writer}-{index}");
            recorder.record_input(&id, &options, "openai", "test-model");
            recorder.record_outcome(
                &id,
                &OutcomeRecord {
                    status: OutcomeStatus::Success,
                    ..OutcomeRecord::default()
                },
            );
            recorder.record_transport_closed(&id);
        }
    }
    for recorder in &recorders {
        recorder.try_flush().unwrap();
    }
    drop(recorders);
    let content = std::fs::read_to_string(directory.join("recordings.jsonl")).unwrap();
    assert!(content.ends_with('\n'));
    let records: Vec<Value> = content
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 256);
    let ids: std::collections::HashSet<_> = records
        .iter()
        .map(|record| record["callId"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 256);
    for record in records {
        assert_eq!(record["outcome"]["status"], "success");
        assert_eq!(record["complete"], true);
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_repeated_transport_close_does_not_append_an_incomplete_line() {
    use aimux_devtools::recording::{JsonlRecorder, OutcomeRecord, OutcomeStatus, Recorder};

    let directory =
        std::env::temp_dir().join(format!("dim-recording-close-{}", uuid::Uuid::new_v4()));
    let recorder = JsonlRecorder::try_new(&directory).unwrap();
    let options = aimux_provider::options::CallOptions::new(
        aimux_core::prompt::convert_to_language_model_prompt(
            &[aimux_provider_utils::message::ModelMessage::user("hi")],
            None,
            None,
        )
        .unwrap(),
    );
    recorder.record_input("call-1", &options, "openai", "test-model");
    recorder.record_outcome(
        "call-1",
        &OutcomeRecord {
            status: OutcomeStatus::Success,
            ..OutcomeRecord::default()
        },
    );
    recorder.record_transport_closed("call-1");
    recorder.record_transport_closed("call-1");
    recorder.try_flush().unwrap();
    drop(recorder);
    let content = std::fs::read_to_string(directory.join("recordings.jsonl")).unwrap();
    let records: Vec<Value> = content
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 1, "{content}");
    assert_eq!(records[0]["callId"], "call-1");
    assert_eq!(records[0]["complete"], true);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_requests_write_their_wire_exchange() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let recording = Recording::start();
        let server = TestServer::start().await;
        let agent =
            model_agent_with_recording(server.models(), None, recording.instance.clone()).await;
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .submit("text".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();

        let url = format!("{}/chat/completions", server.url);
        let lines = recording
            .wait(1, |line| {
                line["exchanges"][0]["request"]["url"].as_str() == Some(url.as_str())
            })
            .await;
        let recorded = &lines[0];
        let call_id = recorded["callId"].as_str().unwrap();
        assert_eq!(
            recording
                .lines()
                .iter()
                .filter(|line| line["callId"] == call_id)
                .count(),
            1,
            "one line per call, including the transport close"
        );
        assert_eq!(recorded["schema"], 3);
        let exchange = &recorded["exchanges"][0];
        assert_eq!(exchange["response"]["status"].as_u64(), Some(200));
        let bytes = aimux_provider_utils::uint8_utils::convert_base64_to_uint8_array(
            exchange["request"]["body"]["value"].as_str().unwrap(),
        )
        .unwrap();
        assert!(String::from_utf8(bytes).unwrap().contains("\"messages\""));
        assert!(exchange["timing"]["responseHeadOffsetUs"].is_number());
        assert!(exchange["timing"]["terminalOffsetUs"].is_number());
        assert_eq!(recorded["target"]["model"]["provider"], "openai.chat");
        assert_eq!(recorded["target"]["model"]["modelId"], "test-model");
        assert_eq!(recorded["outcome"]["status"], "success");
        assert!(recorded["complete"].as_bool().unwrap());
        assert!(recorded["input"]["value"]["prompt"].is_array());

        recording.restart();
        session
            .submit("again".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let recorded = recording
            .wait(2, |line| {
                line["exchanges"][0]["request"]["url"].as_str() == Some(url.as_str())
            })
            .await;
        assert_eq!(recorded.len(), 2, "the enable/disable cycle records again");
        let calls: std::collections::HashSet<_> = recorded
            .iter()
            .map(|line| line["callId"].as_str())
            .collect();
        assert_eq!(calls.len(), 2);
        for call in &recorded {
            assert_eq!(call["outcome"]["status"], "success");
            assert!(call["complete"].as_bool().unwrap());
        }
        #[cfg(unix)]
        recording.assert_private();

        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_connection_headers_redact_sensitive_names() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let recording = Recording::start();
        let server = TestServer::start().await;
        let url = format!("{}/chat/completions", server.url);
        let root = rutis::Ctx::root().unwrap();
        root.plugin(recording.plugin()).await.unwrap();
        let host = root.get::<ModelHost>().unwrap();
        let connection = ModelConnection::Http(HttpModelConnection {
            api_key: None,
            network: Default::default(),
            protocol: ModelProtocol::OpenaiCompatible,
            base_url: server.url.clone(),
            bearer: None,
            headers: std::collections::HashMap::from([
                (
                    "x-portkey-virtual-key".to_owned(),
                    "pk-virtual-secret".to_owned(),
                ),
                ("helicone-auth".to_owned(), "helicone-secret".to_owned()),
                ("x-team-secret".to_owned(), "zz-team-credential".to_owned()),
                ("x-trace-id".to_owned(), "trace-visible".to_owned()),
            ]),
            preset: None,
        });
        let mut stream = host
            .0
            .invoke(
                Arc::new(ModelRequest::new(
                    "logical-provider",
                    "test-model",
                    vec![Message::text(Role::User, "recorded headers")],
                )),
                connection,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        while let Some(chunk) = stream.next().await {
            chunk.unwrap();
        }
        let lines = recording
            .wait(1, |line| {
                line["exchanges"][0]["request"]["url"].as_str() == Some(url.as_str())
            })
            .await;
        let headers = lines[0]["input"]["value"]["options"]["headers"]
            .as_object()
            .unwrap();
        assert_eq!(headers["x-portkey-virtual-key"], "[REDACTED]");
        assert_eq!(headers["helicone-auth"], "[REDACTED]");
        assert_eq!(headers["x-team-secret"], "[REDACTED]");
        assert_eq!(headers["x-trace-id"], "[REDACTED]");
        assert!(!lines[0].to_string().contains("trace-visible"));
        let recorded = lines[0].to_string();
        for secret in ["pk-virtual-secret", "helicone-secret", "zz-team-credential"] {
            assert!(!recorded.contains(secret), "{secret} was recorded");
        }
        root.shutdown().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_failures_and_cancellations_close_their_record() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let recording = Recording::start();
        let server = TestServer::start().await;
        let url = format!("{}/chat/completions", server.url);
        let root = rutis::Ctx::root().unwrap();
        root.plugin(recording.plugin()).await.unwrap();
        let host = root.get::<ModelHost>().unwrap();
        let request = |text: &str| {
            Arc::new(ModelRequest::new(
                "logical-provider",
                "test-model",
                vec![Message::text(Role::User, text)],
            ))
        };
        let connection = |key: &str| {
            ModelConnection::Http(HttpModelConnection {
                api_key: None,
                network: Default::default(),
                protocol: ModelProtocol::OpenaiCompatible,
                base_url: server.url.clone(),
                bearer: Some(key.to_owned()),
                headers: Default::default(),
                preset: None,
            })
        };

        let failure = host
            .0
            .invoke(
                request("reject401 recorded"),
                connection("expired-secret"),
                CancellationToken::new(),
            )
            .await
            .err()
            .unwrap();
        assert!(matches!(
            failure,
            HostError::Failed {
                kind: HostErrorKind::Http {
                    status: Some(401),
                    ..
                },
                ..
            }
        ));
        let lines = recording
            .wait(1, |line| {
                line["exchanges"][0]["request"]["url"].as_str() == Some(url.as_str())
                    && line["input"]["value"]["prompt"]
                        .to_string()
                        .contains("reject401 recorded")
            })
            .await;
        assert_eq!(lines.len(), 1, "one line for a failed call");
        assert_eq!(lines[0]["outcome"]["status"], "error");
        assert_eq!(lines[0]["outcome"]["error"]["name"], "AuthRejected");
        assert_eq!(lines[0]["outcome"]["errorDetail"]["type"], "forbidden");
        assert_eq!(lines[0]["exchanges"][0]["response"]["status"], 401);
        let headers = lines[0]["exchanges"][0]["response"]["headers"]
            .as_array()
            .unwrap();
        assert!(
            headers
                .iter()
                .any(|h| h["name"] == "x-request-id" && h["value"] == "fixture-request-id")
        );
        let line = lines[0].to_string();
        assert!(!line.contains("private-response-value"));
        assert!(!line.contains("private-cookie-value"));
        assert!(lines[0]["complete"].as_bool().unwrap());

        let mut broken = host
            .0
            .invoke(
                request("truncated"),
                connection("key"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let mut failed = false;
        while let Some(chunk) = broken.next().await {
            failed |= chunk.is_err();
        }
        assert!(failed);
        let lines = recording
            .wait(1, |line| {
                line["input"]["value"]["prompt"]
                    .to_string()
                    .contains("truncated")
            })
            .await;
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["outcome"]["status"], "error");
        assert_eq!(lines[0]["outcome"]["error"]["name"], "MalformedResponse");
        assert_eq!(lines[0]["outcome"]["errorDetail"]["type"], "forbidden");
        assert_eq!(lines[0]["complete"], true);

        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.cancel();
        });
        let failure = host
            .0
            .invoke(request("slowheaders"), connection("key"), cancel)
            .await
            .err()
            .unwrap();
        assert!(matches!(failure, HostError::Cancelled(_)), "{failure:?}");
        let lines = recording
            .wait(1, |line| {
                line["exchanges"][0]["request"]["url"].as_str() == Some(url.as_str())
                    && line["input"]["value"]["prompt"]
                        .to_string()
                        .contains("slowheaders")
            })
            .await;
        assert_eq!(lines.len(), 1, "one line for a cancelled call");
        assert_eq!(lines[0]["outcome"]["status"], "cancelled");
        assert!(lines[0]["exchanges"][0]["response"].is_null());
        assert!(lines[0]["complete"].as_bool().unwrap());

        server.close().await;
    })
    .await
    .unwrap();
}

fn output_failure(events: &[Arc<AgentEvent>]) -> Option<String> {
    events.iter().find_map(|event| match &event.kind {
        EventKind::ModelOutputEnd(data) => match &data.outcome {
            ModelOutputOutcome::Failed { error, .. } => Some(error.clone()),
            _ => None,
        },
        _ => None,
    })
}

#[derive(Clone)]
struct RedirectState {
    hits: Arc<Mutex<Vec<RedirectHit>>>,
    redirect: Option<(StatusCode, String)>,
}
#[derive(Clone, Debug)]
struct RedirectHit {
    method: Method,
    path: String,
    body: Option<Value>,
}
struct RedirectServer {
    state: RedirectState,
    origin: String,
    url: String,
    cancel: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}
impl RedirectServer {
    async fn start(status: StatusCode, location: &str) -> Self {
        Self::launch(Some((status, location.to_owned()))).await
    }
    async fn serving() -> Self {
        Self::launch(None).await
    }
    async fn launch(redirect: Option<(StatusCode, String)>) -> Self {
        let state = RedirectState {
            hits: Arc::default(),
            redirect,
        };
        let router = Router::new()
            .route("/v1/chat/completions", any(serve_redirect))
            .route("/v1b/chat/completions", any(serve_redirect))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{origin}/v1");
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let join = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        Self {
            state,
            origin,
            url,
            cancel,
            join,
        }
    }
    fn hits(&self) -> Vec<RedirectHit> {
        self.state.hits.lock().unwrap().clone()
    }
    fn models(&self) -> Arc<AimuxModels> {
        Arc::new(AimuxModels::from_config(configuration(&self.url)).unwrap())
    }
    async fn close(self) {
        self.cancel.cancel();
        self.join.await.unwrap();
    }
}
async fn serve_redirect(
    State(state): State<RedirectState>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    state.hits.lock().unwrap().push(RedirectHit {
        method,
        path: uri.path().to_owned(),
        body: serde_json::from_slice(&body).ok(),
    });
    match (&state.redirect, uri.path()) {
        (Some((status, location)), "/v1/chat/completions") => Response::builder()
            .status(*status)
            .header("location", location)
            .body(Body::empty())
            .unwrap(),
        _ => Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(
                frame(json!({"content": "hello"}), json!("stop")) + "data: [DONE]\n\n",
            ))
            .unwrap(),
    }
}
async fn redirect_failure(base_url: &str, bearer: &str) -> HostError {
    let root = rutis::Ctx::root().unwrap();
    root.plugin(AimuxPlugin::default()).await.unwrap();
    let host = root.get::<ModelHost>().unwrap();
    let request = Arc::new(ModelRequest::new(
        "local",
        "test-model",
        vec![Message::text(Role::User, "text")],
    ));
    let connection = ModelConnection::Http(HttpModelConnection {
        api_key: None,
        network: Default::default(),
        protocol: ModelProtocol::OpenaiCompatible,
        base_url: base_url.to_owned(),
        bearer: Some(bearer.to_owned()),
        headers: Default::default(),
        preset: None,
    });
    let error = match host
        .0
        .invoke(request, connection, CancellationToken::new())
        .await
    {
        Err(error) => error,
        Ok(mut stream) => loop {
            match stream.next().await {
                Some(Err(error)) => break error,
                Some(Ok(_)) => {}
                None => panic!("the model stream ended without the expected failure"),
            }
        },
    };
    root.shutdown().await.unwrap();
    error
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_same_origin_307_or_308_redirect_completes_the_turn_at_its_target() {
    tokio::time::timeout(Duration::from_secs(30), async {
        for status in [
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            let server = RedirectServer::start(status, "/v1b/chat/completions").await;
            let agent = model_agent(server.models(), None).await;
            let session = agent
                .create_session(session_config(), Default::default())
                .await
                .unwrap();
            session
                .submit("text".into(), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let events = chain_events(&session, "main", ..).await.unwrap();
            assert_eq!(output_failure(&events), None, "{status}: the turn failed");
            assert!(
                events.iter().any(
                    |event| matches!(&event.kind, EventKind::Text(data) if data.delta == "hello")
                ),
                "{status}"
            );
            assert!(
                matches!(
                    events
                        .iter()
                        .rfind(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                        .unwrap()
                        .kind,
                    EventKind::TurnEnd(TurnEndData {
                        outcome: TurnOutcome::Completed { .. },
                        ..
                    })
                ),
                "{status}"
            );
            let hits = server.hits();
            assert_eq!(hits.len(), 2, "{status}: {hits:?}");
            assert_eq!(hits[0].path, "/v1/chat/completions");
            assert_eq!(hits[1].path, "/v1b/chat/completions");
            assert_eq!(hits[1].method, Method::POST);
            assert_eq!(hits[1].body.as_ref().unwrap()["model"], "test-model");
            agent.close().await.unwrap();
            server.close().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_same_origin_301_redirect_is_not_followed_and_names_its_target() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server =
            RedirectServer::start(StatusCode::MOVED_PERMANENTLY, "/v1b/chat/completions").await;
        let moved = format!("{}/v1b/chat/completions", server.origin);
        let error = redirect_failure(&server.url, "301-secret").await;
        let message = error.to_string();
        assert!(message.contains(&moved), "{message}");
        assert!(message.contains("GET without its body"), "{message}");
        let HostError::Failed {
            model: Some(model), ..
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(model.status, Some(301));
        assert!(!message.contains("301-secret"), "{message}");
        let hits = server.hits();
        assert_eq!(hits.len(), 1, "the target was contacted: {hits:?}");
        assert_eq!(hits[0].path, "/v1/chat/completions");
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cross_origin_redirect_is_not_followed_and_names_its_target() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let other = RedirectServer::serving().await;
        let moved = format!("{}/chat/completions", other.url);
        let server = RedirectServer::start(StatusCode::TEMPORARY_REDIRECT, &moved).await;
        let error = redirect_failure(&server.url, "cross-origin-secret").await;
        let message = error.to_string();
        assert!(message.contains(&moved), "{message}");
        assert!(message.contains("different origin"), "{message}");
        assert!(!message.contains("cross-origin-secret"), "{message}");
        let HostError::Failed {
            model: Some(model), ..
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(model.status, Some(307));
        assert!(other.hits().is_empty(), "the other origin was contacted");
        server.close().await;
        let server = RedirectServer::start(StatusCode::FOUND, &moved).await;
        let error = redirect_failure(&server.url, "cross-origin-secret").await;
        let message = error.to_string();
        assert!(message.contains(&moved), "{message}");
        assert!(message.contains("different origin"), "{message}");
        let HostError::Failed {
            model: Some(model), ..
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(model.status, Some(302));
        assert!(other.hits().is_empty(), "the other origin was contacted");
        server.close().await;
        other.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_same_origin_redirect_chain_stops_at_the_limit() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server =
            RedirectServer::start(StatusCode::TEMPORARY_REDIRECT, "/v1/chat/completions").await;
        let error = redirect_failure(&server.url, "chain-secret").await;
        let message = error.to_string();
        assert!(message.contains("redirect limit"), "{message}");
        let HostError::Failed {
            model: Some(model), ..
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(model.status, Some(307));
        assert_eq!(server.hits().len(), 11, "ten hops were followed, no more");
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_wait_for_response_headers_past_the_idle_allowance_fails_as_a_network_failure() {
    use tokio::io::AsyncReadExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (accepted, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let count = socket.read(&mut buffer).await.unwrap();
            assert_ne!(count, 0, "the client closed before sending its request");
            head.extend_from_slice(&buffer[..count]);
            if head.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        accepted.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    let root = rutis::Ctx::root().unwrap();
    root.plugin(AimuxPlugin::default()).await.unwrap();
    let host = root.get::<ModelHost>().unwrap();
    let driver = host.0.clone();
    let request = ModelRequest::new("local", "test-model", vec![Message::text(Role::User, "hi")]);
    let connection = ModelConnection::Http(HttpModelConnection {
        protocol: ModelProtocol::OpenaiCompatible,
        base_url: base,
        network: Default::default(),
        headers: Default::default(),
        bearer: None,
        api_key: None,
        preset: None,
    });
    let invoke = tokio::spawn(async move {
        driver
            .invoke(Arc::new(request), connection, CancellationToken::new())
            .await
    });
    received.await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(300)).await;
    let outcome = tokio::time::timeout(Duration::from_secs(2), invoke)
        .await
        .expect("a request whose response headers never arrive must fail")
        .expect("the request must not panic");
    let error = match outcome {
        Ok(_) => panic!("the wait for the response headers must fail"),
        Err(error) => error,
    };
    let HostError::Failed {
        kind,
        model: Some(model),
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(*kind, HostErrorKind::Transport);
    assert_eq!(model.kind, ModelFailureKind::Network);
    assert_eq!(
        model.reason.as_deref(),
        Some("no response headers arrived within 300 seconds of sending the request")
    );
    server.abort();
    root.shutdown().await.unwrap();
}

async fn thinking_text_flow(session: &dim_agent_runtime::Session) -> Vec<(String, String)> {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Thinking(data) => Some(("thinking".into(), data.delta.clone())),
            EventKind::Text(data) => Some(("text".into(), data.delta.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tagged_replies_stream_verbatim_and_reach_the_next_request() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let (agent, session) = tagged_session(&server).await;
        session
            .submit("tags:convert".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let flow = thinking_text_flow(&session).await;
        assert!(
            flow.iter().all(|(kind, _)| kind == "text"),
            "nothing is thinking: {flow:?}"
        );
        let text: String = flow.iter().map(|(_, delta)| delta.clone()).collect();
        assert_eq!(
            text,
            "<thinking>\nINNER-THOUGHT\n</thinking>\n\nFINAL-ANSWER",
            "the recorded text is the reply byte for byte: {flow:?}"
        );

        session
            .submit("tags:inline".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();

        let requests = server.endpoint.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:?}");
        for request in &requests {
            assert_eq!(request["store"].as_bool(), Some(false), "{request}");
        }
        let assistant: Vec<&str> = requests[1]["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["role"] == "assistant")
            .filter_map(|item| item["content"].as_str())
            .collect();
        assert_eq!(
            assistant,
            ["<thinking>\nINNER-THOUGHT\n</thinking>\n\nFINAL-ANSWER"],
            "the assistant message of the next request is the reply byte for byte: {}",
            requests[1]
        );
        let events = chain_events(&session, "main", ..).await.unwrap();
        let inline: String = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::Text(data) => Some(data.delta.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            inline,
            "<thinking>\nINNER-THOUGHT\n</thinking>\n\nFINAL-ANSWERinline <thinking>not a tag</thinking> INLINE-ANSWER",
            "every reply is its literal text, a tag inside it like any other: {inline}"
        );
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incomplete_tag_replies_stream_verbatim() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let (agent, session) = tagged_session(&server).await;
        for scenario in ["thin", "unclosed"] {
            session
                .submit(format!("tags:{scenario}"), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
        }
        let events = chain_events(&session, "main", ..).await.unwrap();
        let texts: Vec<String> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::Text(data) => Some(data.delta.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|delta| delta.contains("<thin\nSTILL-TEXT")),
            "the split open token is its letters: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|delta| delta.contains("<thinking>\nNEVER-CLOSED")),
            "an unclosed section keeps its tag: {texts:?}"
        );
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tag_only_replies_complete_as_their_verbatim_text() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let server = TestServer::start().await;
        let (agent, session) = tagged_session(&server).await;
        session
            .submit("tags:only".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(
            events.iter().any(|event| matches!(
                &event.kind,
                EventKind::Text(data) if data.delta == "<thinking>EVERYTHING-INSIDE</thinking>"
            )),
            "the whole reply is recorded byte for byte: {events:?}"
        );
        assert!(
            matches!(
                events
                    .iter()
                    .rfind(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                    .unwrap()
                    .kind,
                EventKind::TurnEnd(TurnEndData {
                    outcome: TurnOutcome::Completed { .. },
                    ..
                })
            ),
            "a reply of nothing but its tag completes instead of retrying empty: {events:?}"
        );
        assert_eq!(
            server.endpoint.requests.lock().unwrap().len(),
            1,
            "no empty-reply retry issued another request"
        );
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}

#[path = "model_flow/native.rs"]
mod native;

fn two_model_configuration(url: &str) -> ModelConfigFile {
    serde_json::from_value(json!({
        "defaultModel": {"providerId": "local", "modelId": "agent-model"},
        "providers": [{
            "id": "local",
            "kind": "openai-compatible",
            "baseUrl": url,
            "models": [
                {"id": "agent-model", "contextWindow": 128000, "maxOutputTokens": 4096, "config": {"maxTokens": 1111}},
                {"id": "session-model", "contextWindow": 64000, "maxOutputTokens": 2048, "config": {"maxTokens": 2222}}
            ]
        }]
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_models_defaults_prepare_its_request() {
    let server = TestServer::start().await;
    let models = Arc::new(AimuxModels::from_config(two_model_configuration(&server.url)).unwrap());
    let host = model_agent(models, None).await;
    let agent = host.agent();
    let mut session = session_config();
    session.model.model_id = "session-model".into();
    session.model.config = None;
    let session = agent
        .create_session(session, Default::default())
        .await
        .unwrap();
    session
        .submit("text".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let call = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(call) => Some(call),
            _ => None,
        })
        .expect("the turn calls the model");
    assert_eq!(
        call.request.config.as_ref().unwrap().max_tokens,
        Some(2048.0),
        "the Session model's catalogue defaults (2048), not the Agent model's (4096)"
    );
    assert_eq!(
        call.request.model_id, "session-model",
        "the request is prepared for the Session's model"
    );
    session.close().await.unwrap();
    host.close().await.unwrap();
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_session_model_is_refused() {
    let server = TestServer::start().await;
    let models = Arc::new(AimuxModels::from_config(two_model_configuration(&server.url)).unwrap());
    let host = model_agent(models, None).await;
    let agent = host.agent();
    let mut session = session_config();
    session.model.model_id = "missing-model".into();
    let error = match agent.create_session(session, Default::default()).await {
        Ok(session) => {
            session.close().await.unwrap();
            panic!("an unknown model must be refused");
        }
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        message.contains("missing-model"),
        "the refusal names the model: {message}"
    );
    host.close().await.unwrap();
    server.close().await;
}

#[derive(Default)]
struct RequestIds {
    calls: std::sync::atomic::AtomicUsize,
}
impl PrepareContext for RequestIds {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut request = (*request).clone();
        request
            .metadata
            .get_or_insert_default()
            .extensions
            .insert("requestId".into(), format!("host-call-{call}").into());
        Box::pin(async move { Ok(Arc::new(request)) })
    }
}

fn context_builder(models: Arc<AimuxModels>) -> AgentBuilder {
    use dim_agent_capabilities::context::model::ProductContextModel;
    use dim_agent_capabilities::context::summary_strategy::{
        ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin,
    };
    let mut builder = AgentBuilder::new(AgentConfig {
        model: models.default_model().clone(),
        ..Default::default()
    });
    defaults::install_with_process_model(&mut builder);
    builder
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(
            Arc::new(RequestIds::default()),
        )))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(
            ProductContextModel,
        )))))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))));
    builder.require_feature(Feature::new("ProductSummaryStrategy").session(
        "ProductSummaryStrategy",
        |names| {
            Ok(Box::new(ProductSummaryStrategyPlugin::new(
                names,
                ProductSummaryStrategyConfig::default(),
            )?))
        },
    ));
    dim_agent_aimux::install(&mut builder);
    builder
}

fn context_selection() -> ModelSelection {
    let snapshot = serde_json::json!({
        "target": {"providerId": "local", "modelId": "test-model"},
        "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": 128000, "maxOutputTokens": 4096}
    });
    ModelSelection {
        provider_id: "local".into(),
        model_id: "test-model".into(),
        capability_snapshot: Some(serde_json::from_value(snapshot).unwrap()),
        config: None,
        metadata: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorded_call_ids_survive_provider_usage_calibration() {
    tokio::time::timeout(Duration::from_secs(20), async {
        use dim_agent_capabilities::prompt::{Prompt, PromptConfigure};
        let recording = Recording::start();
        let server = TestServer::start().await;
        let agent = model_agent_with_recording(
            server.models(),
            Some(context_builder(server.models())),
            recording.instance.clone(),
        )
        .await;
        let session = agent
            .create_session(session_config(), Default::default())
            .await
            .unwrap();
        session
            .line("main")
            .unwrap()
            .service::<Prompt>()
            .unwrap()
            .configure(PromptConfigure {
                model: Some(context_selection()),
                ..Default::default()
            })
            .await
            .unwrap();
        for text in ["first", "second"] {
            session
                .submit(text.into(), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
        }
        let events = chain_events(&session, "main", ..).await.unwrap();
        for event in &events {
            if let EventKind::ModelOutputEnd(data) = &event.kind {
                assert!(
                    matches!(data.outcome, ModelOutputOutcome::Completed { .. }),
                    "{:?}",
                    data.outcome
                );
            }
        }
        let url = format!("{}/chat/completions", server.url);
        let lines = recording
            .wait(2, |line| {
                line["exchanges"][0]["request"]["url"].as_str() == Some(url.as_str())
            })
            .await;
        let ids: std::collections::BTreeSet<_> = lines
            .iter()
            .map(|line| line["callId"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            ids,
            ["host-call-0".to_owned(), "host-call-1".to_owned()].into()
        );
        let budgets: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::ContextBudget(data) => Some(data.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(budgets.len(), 2);
        assert_eq!(budgets[0].baseline_source, BaselineSource::FullEstimate);
        assert_eq!(
            budgets[1].baseline_source,
            BaselineSource::ProviderBaseline,
            "a recording id that changes per request does not discard the reported usage"
        );
        agent.close().await.unwrap();
        server.close().await;
    })
    .await
    .unwrap();
}
