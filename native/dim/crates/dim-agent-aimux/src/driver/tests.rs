mod usage;

use std::{
    collections::VecDeque,
    future::Future,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    task::{Wake, Waker},
};

use axum::body::Bytes;
use dim_agent_types::{
    ContentMetadata, ImageSource, ImageSourceType, JsonSchema, Message, MessageContent,
    MessagePart, ModelFailureKind, ProviderResponseOutput, Role, SystemPrompt, ToolDefinition,
    ToolSource,
};
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};

use super::*;

struct ScriptedFetch {
    reply: Mutex<Option<tokio::sync::oneshot::Receiver<ScriptedReply>>>,
}

#[derive(Debug)]
struct ScriptedReply {
    status: http::StatusCode,
    headers: http::HeaderMap,
    body: ScriptedBody,
}

#[async_trait::async_trait]
impl Fetch for ScriptedFetch {
    async fn fetch(&self, _: FetchRequest) -> Result<FetchResponse, FetchError> {
        let reply = self
            .reply
            .lock()
            .unwrap()
            .take()
            .expect("one scripted reply per exchange");
        let reply = reply.await.expect("the scripted reply is released");
        Ok(FetchResponse {
            status: reply.status,
            headers: reply.headers,
            url: url::Url::parse("http://aimux.test/v1").unwrap(),
            body: reply.body.stream(),
        })
    }
}

#[derive(Clone, Debug, Default)]
struct ScriptedBody {
    chunks: Arc<Mutex<VecDeque<Bytes>>>,
    closed: Arc<AtomicBool>,
}

impl ScriptedBody {
    fn push(&self, chunk: impl Into<Bytes>) {
        self.chunks.lock().unwrap().push_back(chunk.into());
    }
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
    fn stream(self) -> BoxStream<'static, Result<Bytes, FetchError>> {
        Box::pin(ScriptedBodyStream(self))
    }
}

struct ScriptedBodyStream(ScriptedBody);

impl Stream for ScriptedBodyStream {
    type Item = Result<Bytes, FetchError>;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let mut chunks = this.0.chunks.lock().unwrap();
        match chunks.pop_front() {
            Some(chunk) => Poll::Ready(Some(Ok(chunk))),
            None if this.0.closed.load(Ordering::SeqCst) => Poll::Ready(None),
            None => Poll::Pending,
        }
    }
}

fn scripted() -> (
    Arc<ScriptedFetch>,
    tokio::sync::oneshot::Sender<ScriptedReply>,
) {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    (
        Arc::new(ScriptedFetch {
            reply: Mutex::new(Some(receiver)),
        }),
        sender,
    )
}

fn driver(fetch: Arc<ScriptedFetch>) -> AimuxDriver {
    AimuxDriver {
        files: None,
        identity: ModelIdentity::default(),
        recording: None,
        transport: ReqwestFetch::default(),
        fetch,
        generation: CancellationToken::new(),
        tasks: TaskTracker::new(),
        streams: Mutex::new(Vec::new()),
        requests: RequestBudget::production(),
    }
}

fn driver_with(fetch: FetchFunction) -> AimuxDriver {
    AimuxDriver {
        files: None,
        identity: ModelIdentity::default(),
        recording: None,
        transport: ReqwestFetch::default(),
        fetch,
        generation: CancellationToken::new(),
        tasks: TaskTracker::new(),
        streams: Mutex::new(Vec::new()),
        requests: RequestBudget::production(),
    }
}

fn budgeted_driver(fetch: FetchFunction, requests: RequestBudget) -> AimuxDriver {
    AimuxDriver {
        files: None,
        identity: ModelIdentity::default(),
        recording: None,
        transport: ReqwestFetch::default(),
        fetch,
        generation: CancellationToken::new(),
        tasks: TaskTracker::new(),
        streams: Mutex::new(Vec::new()),
        requests,
    }
}

struct EndedBodyFetch {
    reply: Mutex<Option<tokio::sync::oneshot::Receiver<EndedBodyReply>>>,
}

#[derive(Debug)]
struct EndedBodyReply {
    status: http::StatusCode,
    headers: http::HeaderMap,
}

#[async_trait::async_trait]
impl Fetch for EndedBodyFetch {
    async fn fetch(&self, _: FetchRequest) -> Result<FetchResponse, FetchError> {
        let reply = self
            .reply
            .lock()
            .unwrap()
            .take()
            .expect("one scripted reply per exchange");
        let reply = reply.await.expect("the scripted reply is released");
        Ok(FetchResponse {
            status: reply.status,
            headers: reply.headers,
            url: url::Url::parse("http://aimux.test/v1").unwrap(),
            body: futures_util::stream::empty::<Result<Bytes, FetchError>>().boxed(),
        })
    }
}

struct FailingFetch {
    reply: Mutex<Option<tokio::sync::oneshot::Receiver<FetchError>>>,
}

#[async_trait::async_trait]
impl Fetch for FailingFetch {
    async fn fetch(&self, _: FetchRequest) -> Result<FetchResponse, FetchError> {
        let error = self
            .reply
            .lock()
            .unwrap()
            .take()
            .expect("one scripted failure per exchange");
        Err(error.await.expect("the scripted failure is released"))
    }
}

fn request() -> ModelRequest {
    ModelRequest::new("local", "test-model", vec![Message::text(Role::User, "hi")])
}

fn connection_at(protocol: ModelProtocol, base_url: &str) -> ModelConnection {
    ModelConnection::Http(HttpModelConnection {
        protocol,
        base_url: base_url.into(),
        network: Default::default(),
        headers: Default::default(),
        bearer: None,
        api_key: None,
        preset: None,
    })
}

fn connection(protocol: ModelProtocol) -> ModelConnection {
    connection_at(protocol, "http://aimux.test/v1")
}

fn headers(content_type: &'static str) -> http::HeaderMap {
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static(content_type),
    );
    headers
}

struct WakeFlag(AtomicBool);

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn poll_until_idle<F: Future + ?Sized>(mut future: Pin<&mut F>) -> Option<F::Output> {
    let flag = Arc::new(WakeFlag(AtomicBool::new(false)));
    let waker = Waker::from(flag.clone());
    let mut context = Context::from_waker(&waker);
    loop {
        flag.0.store(false, Ordering::SeqCst);
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return Some(output),
            Poll::Pending if !flag.0.load(Ordering::SeqCst) => return None,
            Poll::Pending => {}
        }
    }
}

fn poll_once<F: Future + ?Sized>(future: Pin<&mut F>) -> Poll<F::Output> {
    let waker = Waker::from(Arc::new(WakeFlag(AtomicBool::new(false))));
    future.poll(&mut Context::from_waker(&waker))
}

fn next_chunk(stream: &mut ModelStream) -> Option<Result<ModelChunk, HostError>> {
    let mut next = Box::pin(stream.next());
    poll_until_idle(next.as_mut()).flatten()
}

#[tokio::test(start_paused = true)]
async fn a_delayed_header_reply_still_gets_its_first_event_allowance() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT - Duration::from_secs(1)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: body.clone(),
        })
        .unwrap();
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the reply must wait for its first event"
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the first event gets its own allowance after the headers"
    );
    body.push(format!(
        "data: {}\n\n",
        json!({"id": "remote-id", "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": Value::Null}]})
    ));
    let mut stream = poll_until_idle(invoke.as_mut())
        .expect("the first event must start the reply")
        .expect("the reply must start after the first event");
    let start = next_chunk(&mut stream)
        .expect("the reply must deliver its start")
        .expect("the reply must not fail before its start");
    assert!(matches!(start, ModelChunk::MessageStart { .. }));
    let text = next_chunk(&mut stream)
        .expect("the reply must deliver its text")
        .expect("the first event must deliver text");
    assert!(matches!(text, ModelChunk::Text(text) if text == "hello"));
}

#[tokio::test(start_paused = true)]
async fn a_first_event_past_its_own_allowance_fails_as_a_network_failure() {
    let (fetch, reply) = scripted();
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: ScriptedBody::default(),
        })
        .unwrap();
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the reply must wait for its first event"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a reply without a first event must fail"),
        None => panic!("a reply without a first event must fail within the allowance"),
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
        Some("the response headers arrived, but no stream event followed within 300 seconds")
    );
}

#[tokio::test(start_paused = true)]
async fn a_stalled_error_body_keeps_the_response_status() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    body.push(r#"{"error":{"message":"Expired credential""#);
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiCompatible),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    reply
        .send(ScriptedReply {
            status: http::StatusCode::UNAUTHORIZED,
            headers: headers("application/json"),
            body,
        })
        .unwrap();
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the error body must hold the request open"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a 401 response must fail the request"),
        None => panic!("a stalled error body must fail within the allowance"),
    };
    let HostError::Failed {
        kind,
        model: Some(model),
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(
        *kind,
        HostErrorKind::Http {
            status: Some(401),
            code: None,
        }
    );
    assert_eq!(model.kind, ModelFailureKind::AuthRejected);
    assert_eq!(model.status, Some(401));
}

#[tokio::test(start_paused = true)]
async fn a_header_report_read_past_its_allowance_is_on_time() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT - Duration::from_secs(1)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: body.clone(),
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the headers"
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "a report written inside the header allowance must not be read as late"
    );
    body.push(format!(
        "data: {}\n\n",
        json!({"id": "remote-id", "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": Value::Null}]})
    ));
    let mut stream = poll_until_idle(invoke.as_mut())
        .expect("the first event must start the reply")
        .expect("the reply must start after the first event");
    let start = next_chunk(&mut stream)
        .expect("the reply must deliver its start")
        .expect("the reply must not fail before its start");
    assert!(matches!(start, ModelChunk::MessageStart { .. }));
    let text = next_chunk(&mut stream)
        .expect("the reply must deliver its text")
        .expect("the first event must deliver text");
    assert!(matches!(text, ModelChunk::Text(text) if text == "hello"));
}

#[tokio::test(start_paused = true)]
async fn a_header_report_read_past_its_allowance_keeps_the_response_status() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    body.push(r#"{"error":{"message":"Expired credential"#);
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiCompatible),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT - Duration::from_secs(1)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::UNAUTHORIZED,
            headers: headers("application/json"),
            body,
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the headers"
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "a report written inside the header allowance must not become a timeout"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a 401 response must fail the request"),
        None => panic!("a stalled error body must fail within its allowance"),
    };
    let HostError::Failed {
        kind,
        model: Some(model),
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(
        *kind,
        HostErrorKind::Http {
            status: Some(401),
            code: None,
        }
    );
    assert_eq!(model.kind, ModelFailureKind::AuthRejected);
    assert_eq!(model.status, Some(401));
}

#[tokio::test(start_paused = true)]
async fn a_header_report_starts_the_stream_allowance_at_its_instant() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT - Duration::from_secs(1)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body,
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the headers"
    );
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "a report written inside the header allowance must not be read as late"
    );
    tokio::time::advance(Duration::from_secs(298)).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a reply without a first event must fail"),
        None => panic!("the stream allowance must end 300 seconds after the report"),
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
        Some("the response headers arrived, but no stream event followed within 300 seconds")
    );
}

#[tokio::test(start_paused = true)]
async fn a_responses_startup_past_its_allowance_names_the_stream_start() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiResponses),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: body.clone(),
        })
        .unwrap();
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the reply must wait for the start of its stream"
    );
    body.push(format!(
        "data: {}\n\n",
        json!({"type": "response.created", "response": {"id": "resp-1", "created_at": 1, "model": "test-model"}})
    ));
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "decoded metadata must not start the stream"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a stream that never starts must fail"),
        None => panic!("a stream that never starts must fail within the allowance"),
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
        Some("the response headers arrived, but the stream did not start within 300 seconds")
    );
}

#[tokio::test(start_paused = true)]
async fn a_responses_start_inside_its_allowance_delivers_the_output() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiResponses),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: body.clone(),
        })
        .unwrap();
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the reply must wait for the start of its stream"
    );
    body.push(format!(
        "data: {}\n\n",
        json!({"type": "response.created", "response": {"id": "resp-1", "created_at": 1, "model": "test-model"}})
    ));
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "decoded metadata must not start the stream"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT - Duration::from_secs(1)).await;
    for event in [
        json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "message", "id": "msg-1", "role": "assistant", "content": []}}),
        json!({"type": "response.output_text.delta", "item_id": "msg-1", "output_index": 0, "content_index": 0, "delta": "hello"}),
    ] {
        body.push(format!("data: {event}\n\n"));
    }
    let mut stream = poll_until_idle(invoke.as_mut())
        .expect("the output must start the reply")
        .expect("the reply must start after the output");
    let mut text = String::new();
    while let Some(chunk) = next_chunk(&mut stream) {
        if let ModelChunk::Text(part) = chunk.expect("the reply must not fail") {
            text.push_str(&part);
        }
    }
    assert_eq!(text, "hello");
}

#[tokio::test(start_paused = true)]
async fn a_header_report_written_after_its_allowance_is_late() {
    let (fetch, reply) = scripted();
    let driver = driver(fetch);
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT + Duration::from_micros(200)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: ScriptedBody::default(),
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the report"
    );
    tokio::time::advance(Duration::from_micros(100)).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a reply must not start from a late report"),
        None => panic!("a report written after the allowance must fail before the timer fires"),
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
}

#[tokio::test(start_paused = true)]
async fn a_header_report_written_after_its_allowance_is_late_after_the_tick() {
    let (fetch, reply) = scripted();
    let driver = driver(fetch);
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT + Duration::from_micros(200)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: ScriptedBody::default(),
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the report"
    );
    tokio::time::advance(Duration::from_micros(600)).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a reply must not start from a late report"),
        None => panic!("the deadline arm must fail a late report"),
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
}

#[tokio::test(start_paused = true)]
async fn a_late_error_report_fails_as_a_network_failure() {
    let (fetch, reply) = scripted();
    let driver = driver(fetch);
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT + Duration::from_micros(200)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::UNAUTHORIZED,
            headers: headers("application/json"),
            body: ScriptedBody::default(),
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the report"
    );
    tokio::time::advance(Duration::from_micros(100)).await;
    let error = match poll_until_idle(invoke.as_mut()) {
        Some(Err(error)) => error,
        Some(Ok(_)) => panic!("a reply must not start from a late error report"),
        None => panic!("a report written after the allowance must fail before the timer fires"),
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
    assert_eq!(model.status, None);
    assert_eq!(
        model.reason.as_deref(),
        Some("no response headers arrived within 300 seconds of sending the request")
    );
}

#[tokio::test(start_paused = true)]
async fn a_header_report_written_at_the_allowance_stays_on_time() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: body.clone(),
        })
        .unwrap();
    assert!(
        poll_once(invoke.as_mut()).is_pending(),
        "the exchange must stop after the report"
    );
    tokio::time::advance(Duration::from_micros(100)).await;
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "a report written at the allowance must not be read as late"
    );
    body.push(format!(
        "data: {}\n\n",
        json!({"id": "remote-id", "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": Value::Null}]})
    ));
    let mut stream = poll_until_idle(invoke.as_mut())
        .expect("the report must start the reply")
        .expect("the reply must start after the report");
    let start = next_chunk(&mut stream)
        .expect("the reply must deliver its start")
        .expect("the reply must not fail before its start");
    assert!(matches!(start, ModelChunk::MessageStart { .. }));
    let text = next_chunk(&mut stream)
        .expect("the reply must deliver its text")
        .expect("the first event must deliver text");
    assert!(matches!(text, ModelChunk::Text(text) if text == "hello"));
}

#[tokio::test(start_paused = true)]
async fn a_compatible_exchange_completing_after_its_allowance_is_late() {
    let (fetch, reply) = scripted();
    let driver = driver(fetch);
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiCompatible),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT + Duration::from_micros(200)).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: ScriptedBody::default(),
        })
        .unwrap();
    let error = match poll_once(invoke.as_mut()) {
        Poll::Ready(Err(error)) => error,
        Poll::Ready(Ok(_)) => panic!("a reply must not start from a late report"),
        Poll::Pending => panic!("the exchange completion must be judged in the same poll"),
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
}

#[tokio::test(start_paused = true)]
async fn a_late_error_report_with_a_finished_body_fails_as_missing_headers() {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let driver = driver_with(Arc::new(EndedBodyFetch {
        reply: Mutex::new(Some(receiver)),
    }));
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT + Duration::from_micros(200)).await;
    sender
        .send(EndedBodyReply {
            status: http::StatusCode::UNAUTHORIZED,
            headers: headers("application/json"),
        })
        .unwrap();
    let error = match poll_once(invoke.as_mut()) {
        Poll::Ready(Err(error)) => error,
        Poll::Ready(Ok(_)) => panic!("a reply must not start from a late error report"),
        Poll::Pending => panic!("the completed error body must fail the request in this poll"),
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
    assert_eq!(model.status, None);
    assert_eq!(
        model.reason.as_deref(),
        Some("no response headers arrived within 300 seconds of sending the request")
    );
}

#[tokio::test(start_paused = true)]
async fn an_exchange_failure_without_a_report_keeps_its_error() {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let driver = driver_with(Arc::new(FailingFetch {
        reply: Mutex::new(Some(receiver)),
    }));
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiChat),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its transport"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT + Duration::from_micros(200)).await;
    sender
        .send(FetchError::Connect(
            "the connection was refused".to_string().into(),
        ))
        .unwrap();
    let error = match poll_once(invoke.as_mut()) {
        Poll::Ready(Err(error)) => error,
        Poll::Ready(Ok(_)) => panic!("a failed exchange must not start a stream"),
        Poll::Pending => panic!("a transport failure must end the request without a report"),
    };
    let HostError::Failed {
        kind,
        model: Some(model),
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(
        *kind,
        HostErrorKind::Http {
            status: None,
            code: None,
        }
    );
    assert_eq!(model.kind, ModelFailureKind::Network);
    assert_eq!(model.reason.as_deref(), Some("the connection was refused"));
}

#[tokio::test(start_paused = true)]
async fn a_compatible_exchange_completing_at_the_allowance_starts() {
    let (fetch, reply) = scripted();
    let body = ScriptedBody::default();
    let driver = driver(fetch);
    tokio::time::advance(Duration::from_micros(500)).await;
    let mut invoke = driver.invoke(
        Arc::new(request()),
        connection(ModelProtocol::OpenaiCompatible),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(invoke.as_mut()).is_none(),
        "the request must wait for its response headers"
    );
    tokio::time::advance(stream::STREAM_IDLE_TIMEOUT).await;
    reply
        .send(ScriptedReply {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            body: body.clone(),
        })
        .unwrap();
    let mut stream = match poll_once(invoke.as_mut()) {
        Poll::Ready(Ok(stream)) => stream,
        Poll::Ready(Err(error)) => panic!("a report at the allowance must not be late: {error:?}"),
        Poll::Pending => panic!("the exchange completion must be judged in the same poll"),
    };
    body.push(format!(
        "data: {}\n\n",
        json!({"id": "remote-id", "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": Value::Null}]})
    ));
    let start = next_chunk(&mut stream)
        .expect("the reply must deliver its start")
        .expect("the reply must not fail before its start");
    assert!(matches!(start, ModelChunk::MessageStart { .. }));
    let text = next_chunk(&mut stream)
        .expect("the reply must deliver its text")
        .expect("the first event must deliver text");
    assert!(matches!(text, ModelChunk::Text(text) if text == "hello"));
}

struct RecordedFetch {
    replies: Mutex<std::collections::VecDeque<String>>,
    requests: Arc<Mutex<Vec<Value>>>,
}

#[async_trait::async_trait]
impl Fetch for RecordedFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        self.requests
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&request.body).expect("a JSON request body"));
        let body = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("one scripted reply per exchange");
        Ok(FetchResponse::from_bytes(
            http::StatusCode::OK,
            headers("text/event-stream"),
            request.url,
            Bytes::from(body),
        ))
    }
}

fn recorded_fetch(
    replies: impl IntoIterator<Item = String>,
) -> (Arc<RecordedFetch>, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    (
        Arc::new(RecordedFetch {
            replies: Mutex::new(replies.into_iter().collect()),
            requests: requests.clone(),
        }),
        requests,
    )
}

fn official_deepseek_connection() -> ModelConnection {
    ModelConnection::Http(HttpModelConnection {
        protocol: ModelProtocol::OpenaiResponses,
        base_url: "https://api.deepseek.com".into(),
        network: Default::default(),
        headers: Default::default(),
        bearer: None,
        api_key: None,
        preset: None,
    })
}

fn search_request(web_search: Option<bool>, messages: Vec<Message>) -> ModelRequest {
    let mut request = ModelRequest::new("deepseek", "deepseek-flash", messages);
    request.metadata = Some(dim_agent_types::RequestMetadata {
        web_search,
        ..Default::default()
    });
    request
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

async fn chunks(mut stream: ModelStream) -> Vec<Result<ModelChunk, HostError>> {
    let mut chunks = Vec::new();
    while let Some(chunk) = stream.next().await {
        chunks.push(chunk);
    }
    chunks
}

fn search_reply() -> String {
    let citation = json!({
        "type": "url_citation",
        "url": "https://例子.测试/路径",
        "title": "标题",
        "start_index": 0,
        "end_index": 2
    });
    let reasoning = json!({
        "type": "reasoning",
        "id": "r1",
        "summary": [],
        "content": [{"type": "reasoning_text", "text": "分析"}],
        "signature": "sig-中文"
    });
    let message = json!({
        "type": "message",
        "id": "m1",
        "role": "assistant",
        "content": [{"type": "output_text", "text": "答案", "annotations": [citation]}]
    });
    let search = json!({
        "type": "web_search_call",
        "id": "s1",
        "status": "completed",
        "action": {"type": "search", "query": "查询"}
    });
    sse(&[
        json!({"type":"response.output_item.added","output_index":0,"item":reasoning}),
        json!({"type":"response.output_item.added","output_index":1,"item":message}),
        json!({"type":"response.output_text.delta","item_id":"m1","output_index":1,"delta":"答案"}),
        json!({"type":"response.output_text.annotation.added","output_index":1,"content_index":0,"item_id":"m1","annotation_index":0,"annotation":citation}),
        json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
        json!({"type":"response.output_item.done","output_index":1,"item":message}),
        json!({"type":"response.output_item.added","output_index":2,"item":search}),
        json!({"type":"response.output_item.done","output_index":2,"item":search}),
        json!({"type":"response.completed","response":{"id":"resp-1","status":"completed","output":[reasoning,message,search],"usage":{"input_tokens":3,"output_tokens":6,"total_tokens":9}}}),
    ])
}

#[tokio::test]
async fn official_deepseek_search_projects_provider_output_and_replays_it_in_order() {
    use dim_agent_types::{MessageContent, MessagePart};
    let (fetch, requests) = recorded_fetch([
        search_reply(),
        sse(&[
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"m2","role":"assistant","content":[]}}),
            json!({"type":"response.output_text.delta","item_id":"m2","output_index":0,"delta":"第二"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"m2","role":"assistant","content":[{"type":"output_text","text":"第二"}]}}),
            json!({"type":"response.completed","response":{"id":"resp-2","status":"completed","output":[{"type":"message","id":"m2","role":"assistant","content":[{"type":"output_text","text":"第二"}]}],"usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}}}),
        ]),
    ]);
    let driver = driver_with(fetch);

    let first = driver
        .invoke(
            Arc::new(search_request(
                Some(true),
                vec![Message::text(Role::User, "查一下")],
            )),
            official_deepseek_connection(),
            CancellationToken::new(),
        )
        .await
        .expect("the official route starts");
    let first = chunks(first).await;

    let tool = first
        .iter()
        .find_map(|chunk| match chunk {
            Ok(ModelChunk::ProviderTool(tool)) => Some(tool),
            _ => None,
        })
        .expect("the search call is model output");
    assert_eq!(tool.call_id, "s1");
    assert_eq!(tool.name, "deepseek_web_search");
    assert_eq!(tool.input["query"], "查询");
    assert_eq!(tool.output["status"], "completed");
    assert!(!tool.is_error);

    let source = first
        .iter()
        .find_map(|chunk| match chunk {
            Ok(ModelChunk::Source(source)) => Some(source),
            _ => None,
        })
        .expect("the citation is model output");
    assert_eq!(source.url, "https://例子.测试/路径");
    assert_eq!(source.title.as_deref(), Some("标题"));
    let metadata = source
        .provider_metadata
        .as_ref()
        .expect("placement metadata");
    assert_eq!(metadata["deepseek"]["startIndex"], 0);
    assert_eq!(metadata["deepseek"]["endIndex"], 2);
    assert_eq!(metadata["deepseek"]["offsetUnit"], "unicode-code-point");

    let record = first
        .iter()
        .find_map(|chunk| match chunk {
            Ok(ModelChunk::ProviderResponse(record)) => Some(record.clone()),
            _ => None,
        })
        .expect("the terminal output is stored");
    assert_eq!(record.model_id, "deepseek-flash");
    assert_eq!(record.endpoint, "https://api.deepseek.com/responses");
    assert_eq!(
        record
            .items
            .iter()
            .map(|item| item["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["reasoning", "message", "web_search_call"]
    );
    assert_eq!(record.items[0]["signature"], "sig-中文");

    let content = first
        .iter()
        .find_map(|chunk| match chunk {
            Ok(ModelChunk::Content(parts)) => Some(parts.clone()),
            _ => None,
        })
        .expect("the assistant content is preserved");
    assert!(
        content
            .iter()
            .all(|part| !matches!(part, MessagePart::ToolUse { .. })),
        "a provider-executed call is not a local tool call"
    );
    assert!(
        content
            .iter()
            .any(|part| matches!(part, MessagePart::Text { text, .. } if text == "答案"))
    );
    assert!(matches!(
        first.last().unwrap(),
        Ok(ModelChunk::MessageStop {
            reason: ModelStopReason::EndTurn,
            ..
        })
    ));

    let request = requests.lock().unwrap()[0].clone();
    assert!(
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool == &json!({"type":"deepseek_web_search"})),
        "{request}"
    );
    assert_eq!(request["model"], "deepseek-flash");
    assert!(request["input"][0]["content"][0]["text"] == "查一下");

    let assistant = Message {
        role: Role::Assistant,
        content: MessageContent::Parts(content),
        response_output: Some(record.clone()),
    };
    let second = driver
        .invoke(
            Arc::new(search_request(
                Some(false),
                vec![Message::text(Role::User, "查一下"), assistant],
            )),
            official_deepseek_connection(),
            CancellationToken::new(),
        )
        .await
        .expect("the replay route starts");
    let second = chunks(second).await;
    assert!(second.iter().all(Result::is_ok));

    let request = requests.lock().unwrap()[1].clone();
    assert!(
        request["tools"].as_array().is_none_or(|tools| tools
            .iter()
            .all(|tool| tool != &json!({"type":"deepseek_web_search"}))),
        "a search-off turn declares no search tool: {request}"
    );
    let input = request["input"].as_array().expect("the replayed input");
    let replayed: Vec<Value> = record
        .items
        .iter()
        .map(|item| Value::Object(item.clone()))
        .collect();
    assert_eq!(
        &input[1..],
        replayed.as_slice(),
        "items replay in their original order"
    );
}

#[tokio::test]
async fn official_deepseek_source_only_reply_completes_with_its_citation() {
    let citation = json!({
        "type": "url_citation",
        "url": "https://例子.测试/路径",
        "title": "标题",
        "start_index": 0,
        "end_index": 2
    });
    let message = json!({
        "type": "message",
        "id": "m1",
        "role": "assistant",
        "content": [{"type": "output_text", "text": "", "annotations": [citation]}]
    });
    let (fetch, requests) = recorded_fetch([
        sse(&[
            json!({"type":"response.output_item.added","output_index":0,"item":message}),
            json!({"type":"response.output_text.annotation.added","output_index":0,"content_index":0,"item_id":"m1","annotation_index":0,"annotation":citation}),
            json!({"type":"response.output_item.done","output_index":0,"item":message}),
            json!({"type":"response.completed","response":{"id":"resp","status":"completed","output":[message],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
        ]),
        completed_reply(),
    ]);
    let driver = driver_with(fetch);

    let stream = driver
        .invoke(
            Arc::new(search_request(
                Some(true),
                vec![Message::text(Role::User, "查一下")],
            )),
            official_deepseek_connection(),
            CancellationToken::new(),
        )
        .await
        .expect("the official route starts");
    let reply = chunks(stream).await;
    let source = reply
        .iter()
        .find_map(|chunk| match chunk {
            Ok(ModelChunk::Source(source)) => Some(source),
            _ => None,
        })
        .expect("the citation is model output");
    assert_eq!(source.url, "https://例子.测试/路径");
    assert!(
        reply.iter().all(|chunk| chunk.is_ok()),
        "a citation-only reply completes: {reply:?}"
    );
    assert!(matches!(
        reply.last(),
        Some(Ok(ModelChunk::MessageStop {
            reason: ModelStopReason::EndTurn,
            ..
        }))
    ));
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "no retry of a completed reply"
    );

    let stream = driver
        .invoke(
            Arc::new(search_request(
                Some(true),
                vec![Message::text(Role::User, "查一下")],
            )),
            official_deepseek_connection(),
            CancellationToken::new(),
        )
        .await
        .expect("the official route starts");
    let empty = chunks(stream).await;
    let error = empty
        .into_iter()
        .find_map(Result::err)
        .expect("a reply with no output at all still fails");
    let HostError::Failed {
        model: Some(model), ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(model.kind, ModelFailureKind::MalformedResponse);
    assert_eq!(
        model.reason.as_deref(),
        Some("the response had no text and no tool call")
    );
}

#[tokio::test]
async fn the_switch_fails_before_the_request_off_the_official_route() {
    let (fetch, requests) = recorded_fetch([]);
    let driver = driver_with(fetch);
    let error = driver
        .invoke(
            Arc::new(search_request(
                Some(true),
                vec![Message::text(Role::User, "q")],
            )),
            connection(ModelProtocol::OpenaiResponses),
            CancellationToken::new(),
        )
        .await
        .err()
        .expect("an incompatible route refuses the switch");
    assert!(
        matches!(
            &error,
            HostError::Failed {
                kind: HostErrorKind::InvalidRequest,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(requests.lock().unwrap().is_empty(), "no exchange was sent");
}

#[tokio::test]
async fn an_oversized_response_record_fails_and_is_not_truncated() {
    let big = "x".repeat(4 * 1024 * 1024);
    let search = json!({
        "type": "web_search_call",
        "id": "s1",
        "status": "completed",
        "action": {"type": "search", "query": big}
    });
    let body = sse(&[
        json!({"type":"response.output_item.added","output_index":0,"item":search}),
        json!({"type":"response.output_item.done","output_index":0,"item":search}),
        json!({"type":"response.completed","response":{"id":"resp","status":"completed","output":[search],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
    ]);
    let (fetch, requests) = recorded_fetch([body]);
    let driver = driver_with(fetch);
    let stream = driver
        .invoke(
            Arc::new(search_request(
                Some(true),
                vec![Message::text(Role::User, "q")],
            )),
            official_deepseek_connection(),
            CancellationToken::new(),
        )
        .await
        .expect("the exchange starts");
    let chunks = chunks(stream).await;
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(
        chunks.iter().any(|chunk| matches!(chunk, Err(HostError::Failed { kind: HostErrorKind::RequestTooLarge, message, .. }) if message.contains("4"))),
        "the record is refused as too large"
    );
}

#[tokio::test]
async fn the_locked_provider_rejects_the_legacy_web_search_tool_with_the_switch() {
    use aimux_provider::{
        LanguageModel as _,
        options::CallOptions,
        shared::provider_namespace,
        tool::{ProviderTool, Tool},
        types::NamespacedKind,
    };
    use aimux_providers::open_responses::{OpenResponsesProviderSettings, create_open_responses};
    let provider = create_open_responses(OpenResponsesProviderSettings::new(
        "deepseek",
        "https://api.deepseek.com",
    ))
    .unwrap();
    let model = provider.responses("deepseek-flash");
    let mut options = CallOptions::new(vec![
        aimux_provider::language_model_message::LanguageModelMessage::user_text("q"),
    ]);
    options.provider_options =
        Some(provider_namespace("deepseek", json!({"deepseekWebSearch": true})).unwrap());
    options.tools = Some(Arc::from(vec![Tool::Provider(ProviderTool {
        id: NamespacedKind::new("deepseek.web_search").unwrap(),
        name: "web_search".into(),
        args: Default::default(),
        supports_deferred_results: None,
    })]));
    let error = model
        .do_stream(&options)
        .await
        .expect_err("the legacy tool and the switch cannot be combined");
    assert!(error.to_string().contains("cannot be combined"), "{error}");
}

fn completed_reply() -> String {
    sse(&[json!({
        "type": "response.completed",
        "response": {"id": "r", "status": "completed", "output": [],
                     "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}
    })])
}

fn function_tool() -> dim_agent_types::ToolDefinition {
    serde_json::from_value(json!({
        "name": "echo",
        "description": "",
        "inputSchema": {"type": "object"},
        "source": "builtin"
    }))
    .unwrap()
}

async fn recorded_body(request: ModelRequest, connection: ModelConnection) -> Value {
    let (fetch, requests) = recorded_fetch([completed_reply()]);
    let driver = driver_with(fetch);
    let stream = driver
        .invoke(Arc::new(request), connection, CancellationToken::new())
        .await
        .expect("the route starts");
    let _ = chunks(stream).await;
    requests.lock().unwrap()[0].clone()
}

#[tokio::test]
async fn chat_done_without_finish_reason_keeps_the_malformed_response_failure() {
    for protocol in [ModelProtocol::OpenaiChat, ModelProtocol::OpenaiCompatible] {
        let body = sse(&[
            json!({"id":"c","object":"chat.completion.chunk","created":1,"model":"test-model","choices":[{"index":0,"delta":{"content":"partial"},"finish_reason":null}]}),
        ]) + "data: [DONE]\n\n";
        let (fetch, requests) = recorded_fetch([body]);
        let driver = driver_with(fetch);
        let stream = driver
            .invoke(
                Arc::new(request()),
                connection(protocol),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = chunks(stream).await;
        assert!(
            matches!(output.last(), Some(Err(HostError::Failed {kind: HostErrorKind::Other, model: Some(model), ..})) if model.kind == ModelFailureKind::MalformedResponse),
            "{output:?}"
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn chat_tools_preserve_the_requested_effort_and_sampling() {
    for model in [
        "gpt-5.4",
        "gpt-5.5",
        "gpt-5.6-sol",
        "gpt-6-astra",
        "gpt-6-sol",
        "relay-model",
    ] {
        for tools in [false, true] {
            for effort in [None, Some("provider-default"), Some("none"), Some("medium")] {
                let mut call = request();
                call.model_id = model.into();
                call.tools = tools.then(|| Arc::new(vec![function_tool()]));
                let mut config = json!({"temperature":0.25});
                if let Some(effort) = effort {
                    config["reasoning"] = json!({"effort":effort});
                }
                call.config = Some(serde_json::from_value(config).unwrap());
                let body = recorded_body(call, connection(ModelProtocol::OpenaiChat)).await;
                let expected = effort.filter(|e| {
                    *e != "provider-default" && !(model == "gpt-6-astra" && *e == "none")
                });
                assert_eq!(
                    body.get("reasoning_effort"),
                    expected.map(Value::from).as_ref(),
                    "{body}"
                );
                let sampling = model == "relay-model"
                    || (model.starts_with("gpt-5.") && effort == Some("none"));
                assert_eq!(
                    body.get("temperature"),
                    sampling.then(|| json!(0.25)).as_ref(),
                    "{body}"
                );
            }
        }
    }
}

#[tokio::test]
async fn official_route_search_without_function_tools_omits_tool_choice() {
    let body = recorded_body(
        search_request(Some(true), vec![Message::text(Role::User, "查一下")]),
        official_deepseek_connection(),
    )
    .await;
    assert_eq!(
        body,
        json!({
            "model": "deepseek-flash",
            "input": [{"type": "message", "role": "user",
                       "content": [{"type": "input_text", "text": "查一下"}]}],
            "tools": [{"type": "deepseek_web_search"}],
            "stream": true
        })
    );
}

#[tokio::test]
async fn official_route_search_with_function_tools_keeps_auto_choice() {
    let mut request = search_request(Some(true), vec![Message::text(Role::User, "查一下")]);
    request.tools = Some(Arc::new(vec![function_tool()]));
    let body = recorded_body(request, official_deepseek_connection()).await;
    assert_eq!(body["tool_choice"], "auto");
    assert!(
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool == &json!({"type": "deepseek_web_search"})),
        "{body}"
    );
    assert_eq!(body["tools"][0]["type"], "function");
}

#[tokio::test]
async fn official_route_without_search_keeps_the_exact_request() {
    let without_tools = recorded_body(
        search_request(Some(false), vec![Message::text(Role::User, "查一下")]),
        official_deepseek_connection(),
    )
    .await;
    assert_eq!(
        without_tools,
        json!({
            "model": "deepseek-flash",
            "input": [{"type": "message", "role": "user",
                       "content": [{"type": "input_text", "text": "查一下"}]}],
            "tool_choice": "none",
            "stream": true
        })
    );
    let mut with_tools = search_request(Some(false), vec![Message::text(Role::User, "查一下")]);
    with_tools.tools = Some(Arc::new(vec![function_tool()]));
    let with_tools = recorded_body(with_tools, official_deepseek_connection()).await;
    assert_eq!(with_tools["tool_choice"], "auto");
    assert!(
        with_tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool != &json!({"type": "deepseek_web_search"})),
        "{with_tools}"
    );
}

#[tokio::test]
async fn non_official_routes_keep_their_exact_requests() {
    let without_tools = recorded_body(
        search_request(None, vec![Message::text(Role::User, "hi")]),
        connection(ModelProtocol::OpenaiResponses),
    )
    .await;
    assert!(
        without_tools.get("tool_choice").is_none(),
        "{without_tools}"
    );
    assert!(without_tools.get("tools").is_none(), "{without_tools}");
    let mut with_tools = search_request(None, vec![Message::text(Role::User, "hi")]);
    with_tools.tools = Some(Arc::new(vec![function_tool()]));
    let with_tools = recorded_body(with_tools, connection(ModelProtocol::OpenaiResponses)).await;
    assert_eq!(with_tools["tool_choice"], "auto");
    assert!(
        with_tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool != &json!({"type": "deepseek_web_search"})),
        "{with_tools}"
    );
}

#[tokio::test]
async fn a_suggestion_request_after_a_search_turn_declares_no_search_tool() {
    let turn = search_request(Some(true), vec![Message::text(Role::User, "查一下")]);
    let suggestion = dim_agent_capabilities::agent_loop::prompt_suggestion::suggestion_request(
        &Arc::new(turn),
        &[MessagePart::Text {
            provider_metadata: None,
            text: "答案".into(),
            start_time: None,
            end_time: None,
        }],
        "下一句",
    );
    let body = recorded_body((*suggestion).clone(), official_deepseek_connection()).await;
    assert_eq!(
        body,
        json!({
            "model": "deepseek-flash",
            "input": [
                {"type": "message", "role": "user",
                 "content": [{"type": "input_text", "text": "查一下"}]},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "答案"}]},
                {"type": "message", "role": "user",
                 "content": [{"type": "input_text", "text": "下一句"}]}
            ],
            "tool_choice": "none",
            "stream": true
        })
    );
}

#[tokio::test]
async fn a_request_started_while_polling_the_stream_is_recorded_once() {
    use aimux_provider::language_model_message::LanguageModelMessage;
    use aimux_provider::options::CallOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingFetch {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl Fetch for CountingFetch {
        async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(FetchResponse::from_bytes(
                http::StatusCode::OK,
                http::HeaderMap::new(),
                request.url,
                Bytes::from_static(b"{}"),
            ))
        }
    }

    struct Recording {
        directory: std::path::PathBuf,
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    let recording = Recording {
        directory: std::env::temp_dir()
            .join(format!("dim-recording-lazy-{}", uuid::Uuid::new_v4())),
    };
    let instance = crate::ModelRequestRecording::default();
    instance.set_directory(Some(&recording.directory)).unwrap();
    let mut capture = instance
        .capture(|| "lazy-call".into())
        .expect("recording is enabled");
    let mut options = CallOptions::new(vec![LanguageModelMessage::user_text("recorded")]);
    options.provider_options = Some(
        aimux_provider::shared::provider_namespace(
            "test",
            json!({"nested":[{"headers":{"x-trace":"private-trace"}}]}),
        )
        .unwrap(),
    );
    capture.input(&options, "recording.test", "test-model");
    let recorder = capture.recorder.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let fetch: FetchFunction = Arc::new(CountingFetch {
        calls: calls.clone(),
    });
    let fetch = capture.observe(fetch);
    let url =
        url::Url::parse("http://recording.test/v1/chat/completions?custom=private-query").unwrap();
    let lazy = futures_util::stream::once(async move {
        let mut response = fetch
            .fetch(FetchRequest::new(http::Method::POST, url))
            .await
            .expect("the counted exchange succeeds");
        while let Some(chunk) = response.body.next().await {
            chunk.expect("the counted response body reads");
        }
        Ok::<_, AiMuxError>(response.status.as_u16())
    })
    .boxed();
    let mut stream = lazy;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the request must start only when the stream is polled"
    );
    assert_eq!(stream.next().await.unwrap().unwrap(), 200);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(capture);
    drop(stream);
    recorder.try_flush().unwrap();

    let content = std::fs::read_to_string(recording.directory.join("recordings.jsonl")).unwrap();
    let lines: Vec<Value> = content
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["callId"] == "lazy-call")
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "one cancelled lazy call keeps one line: {content}"
    );
    assert!(!content.contains("private-trace"));
    assert!(!content.contains("private-query"));
    assert_eq!(lines[0]["callId"], "lazy-call");
    assert_eq!(lines[0]["outcome"]["status"], "cancelled");
    assert_eq!(lines[0]["exchanges"].as_array().unwrap().len(), 1);
    assert_eq!(
        lines[0]["exchanges"][0]["request"]["url"],
        "http://recording.test/v1/chat/completions"
    );
    assert_eq!(lines[0]["exchanges"][0]["response"]["status"], 200);
    assert!(lines[0]["complete"].as_bool().unwrap());
}

struct GatedFetch {
    arrived: Arc<AtomicUsize>,
    gate: Arc<tokio::sync::Semaphore>,
}

#[async_trait::async_trait]
impl Fetch for GatedFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        self.arrived.fetch_add(1, Ordering::SeqCst);
        let _ = self.gate.acquire().await;
        let body = ScriptedBody::default();
        body.push(ok_event());
        Ok(FetchResponse {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            url: request.url,
            body: body.stream(),
        })
    }
}

struct RoutedFetch {
    slow: Arc<AtomicUsize>,
    fast: Arc<AtomicUsize>,
    gate: Arc<tokio::sync::Semaphore>,
}

#[async_trait::async_trait]
impl Fetch for RoutedFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        if request.url.as_str().contains("slow") {
            self.slow.fetch_add(1, Ordering::SeqCst);
            let _ = self.gate.acquire().await;
        } else {
            self.fast.fetch_add(1, Ordering::SeqCst);
        }
        let body = ScriptedBody::default();
        body.push(ok_event());
        Ok(FetchResponse {
            status: http::StatusCode::OK,
            headers: headers("text/event-stream"),
            url: request.url,
            body: body.stream(),
        })
    }
}

fn ok_reply() -> ScriptedReply {
    let body = ScriptedBody::default();
    body.push(ok_event());
    ScriptedReply {
        status: http::StatusCode::OK,
        headers: headers("text/event-stream"),
        body,
    }
}

struct QueueFetch {
    replies: Mutex<VecDeque<tokio::sync::oneshot::Receiver<ScriptedReply>>>,
}

#[async_trait::async_trait]
impl Fetch for QueueFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("one scripted reply per exchange");
        let reply = reply.await.expect("the scripted reply is released");
        Ok(FetchResponse {
            status: reply.status,
            headers: reply.headers,
            url: request.url,
            body: reply.body.stream(),
        })
    }
}

fn install_test_logger() {
    static INSTALL: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    INSTALL.get_or_init(|| {
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::WARN)
                .with_ansi(false)
                .with_writer(std::io::stderr)
                .finish(),
        );
    });
}

fn capture_logger() -> (tracing::subscriber::DefaultGuard, Arc<Mutex<Vec<u8>>>) {
    install_test_logger();
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let logs = Arc::new(Mutex::new(Vec::new()));
    let sink = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(move || Capture(sink.clone()))
        .finish();
    (tracing::subscriber::set_default(subscriber), logs)
}

fn ok_event() -> Bytes {
    format!(
        "data: {}\n\n",
        json!({"id": "remote-id", "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": Value::Null}]})
    )
    .into()
}

#[tokio::test]
async fn twenty_text_requests_reach_the_provider_without_waiting_for_capacity() {
    let (_guard, logs) = capture_logger();
    let arrived = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let fetch = Arc::new(GatedFetch {
        arrived: arrived.clone(),
        gate: gate.clone(),
    });
    let driver = driver_with(fetch);
    let mut invokes: Vec<Option<HostFuture<'_, ModelStream>>> = (0..20)
        .map(|_| {
            Some(driver.invoke(
                Arc::new(request()),
                connection(ModelProtocol::OpenaiChat),
                CancellationToken::new(),
            ))
        })
        .collect();
    poll_to_the_provider(&mut invokes);
    assert_eq!(
        arrived.load(Ordering::SeqCst),
        20,
        "twenty text-only requests must reach the provider without waiting for each other"
    );
    gate.add_permits(20);
    for future in &mut invokes {
        let Some(mut future) = future.take() else {
            continue;
        };
        let mut stream = poll_until_idle(future.as_mut())
            .expect("a released request must complete")
            .expect("every text-only request must reach the provider");
        let chunk = stream.next().await.expect("the stream must start");
        assert!(chunk.is_ok(), "{chunk:?}");
    }
    let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(
        !captured.contains("waited for response capacity"),
        "requests that never wait must not log: {captured}"
    );
}

#[tokio::test]
async fn a_slow_provider_does_not_delay_another_providers_requests() {
    install_test_logger();
    let slow = Arc::new(AtomicUsize::new(0));
    let fast = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let fetch = Arc::new(RoutedFetch {
        slow: slow.clone(),
        fast: fast.clone(),
        gate: gate.clone(),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(0, 128 * 1024, 512 * 1024));
    let mut slow_invokes: Vec<Option<HostFuture<'_, ModelStream>>> = (0..8)
        .map(|_| {
            Some(driver.invoke(
                Arc::new(request()),
                connection_at(ModelProtocol::OpenaiChat, "http://slow.test/v1"),
                CancellationToken::new(),
            ))
        })
        .collect();
    poll_to_the_provider(&mut slow_invokes);
    assert_eq!(
        slow.load(Ordering::SeqCst),
        2,
        "the per-provider budget admits two requests at a time"
    );
    let mut fast_invoke = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://fast.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(fast_invoke.as_mut()).is_some(),
        "a request to another provider must not wait for the slow provider's budget"
    );
    assert_eq!(
        fast.load(Ordering::SeqCst),
        1,
        "the fast provider answers while the slow provider is still blocked"
    );
    assert_eq!(
        slow.load(Ordering::SeqCst),
        2,
        "the slow provider stays within its own budget"
    );
    gate.add_permits(8);
    for future in &mut slow_invokes {
        let Some(mut future) = future.take() else {
            continue;
        };
        let mut stream = poll_until_idle(future.as_mut())
            .expect("a released request must complete")
            .expect("every slow request eventually reaches the provider");
        let chunk = stream.next().await.expect("the stream must start");
        assert!(chunk.is_ok(), "{chunk:?}");
    }
    assert_eq!(
        slow.load(Ordering::SeqCst),
        8,
        "all slow requests eventually reach the provider"
    );
}

fn poll_to_the_provider(futures: &mut [Option<HostFuture<'_, ModelStream>>]) {
    for future in futures.iter_mut() {
        let Some(inner) = future.as_mut() else {
            continue;
        };
        if poll_until_idle(inner.as_mut()).is_some() {
            panic!("a request must not complete while the provider is gated");
        }
    }
}

#[tokio::test]
async fn cancelling_a_capacity_wait_returns_cancelled_and_logs() {
    let (_guard, logs) = capture_logger();
    let (fetch, reply) = scripted();
    let driver = budgeted_driver(fetch, RequestBudget::new(0, 64 * 1024, 256 * 1024));
    let mut holding = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the first request holds the provider budget"
    );
    let cancel = CancellationToken::new();
    let mut waiting = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        cancel.clone(),
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_none(),
        "the second request waits for the provider budget"
    );
    cancel.cancel();
    let error =
        match poll_until_idle(waiting.as_mut()).expect("the cancelled request must end its wait") {
            Err(error) => error,
            Ok(_) => panic!("the cancelled request must fail"),
        };
    assert!(matches!(error, HostError::Cancelled(_)), "{error:?}");
    reply.send(ok_reply()).unwrap();
    assert!(
        poll_until_idle(holding.as_mut()).is_some(),
        "the first request completes when the provider answers"
    );
    let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(captured.contains("scope=\"provider\""), "{captured}");
    assert!(captured.contains("outcome=\"cancelled\""), "{captured}");
}

#[tokio::test(start_paused = true)]
async fn a_capacity_wait_is_logged_with_its_wait_duration() {
    let (_guard, logs) = capture_logger();
    let (a_send, a_reply) = tokio::sync::oneshot::channel();
    let (b_send, b_reply) = tokio::sync::oneshot::channel();
    let fetch = Arc::new(QueueFetch {
        replies: Mutex::new(VecDeque::from(vec![a_reply, b_reply])),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(0, 256 * 1024, 64 * 1024));
    let mut holding = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the first request holds the process budget"
    );
    let mut waiting = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://other.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_none(),
        "the second request waits for the process budget"
    );
    tokio::time::advance(Duration::from_millis(25)).await;
    a_send.send(ok_reply()).unwrap();
    assert!(
        poll_until_idle(holding.as_mut()).is_some(),
        "the first request completes and releases the process budget"
    );
    b_send.send(ok_reply()).unwrap();
    assert!(
        poll_until_idle(waiting.as_mut()).is_some(),
        "the second request acquires the process budget and completes"
    );
    let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(captured.contains("scope=\"process\""), "{captured}");
    assert!(captured.contains("outcome=\"acquired\""), "{captured}");
    assert!(captured.contains("waited_ms=25"), "{captured}");
    assert!(captured.contains("requested_bytes="), "{captured}");
    assert!(captured.contains("provider_id="), "{captured}");
}

#[tokio::test]
async fn cancelling_a_process_wait_releases_the_provider_permit() {
    let (_guard, logs) = capture_logger();
    let (a_send, a_reply) = tokio::sync::oneshot::channel();
    let (b_send, b_reply) = tokio::sync::oneshot::channel();
    let fetch = Arc::new(QueueFetch {
        replies: Mutex::new(VecDeque::from(vec![a_reply, b_reply])),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(0, 64 * 1024, 64 * 1024));
    let mut holding = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://one.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the first request takes the only process slot"
    );
    let cancel = CancellationToken::new();
    let mut waiting = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://two.test/v1"),
        cancel.clone(),
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_none(),
        "the second request takes its provider permit and waits for the process slot"
    );
    cancel.cancel();
    let error =
        match poll_until_idle(waiting.as_mut()).expect("the cancelled request must end its wait") {
            Err(error) => error,
            Ok(_) => panic!("the cancelled request must fail"),
        };
    assert!(matches!(error, HostError::Cancelled(_)), "{error:?}");
    a_send.send(ok_reply()).unwrap();
    assert!(
        poll_until_idle(holding.as_mut()).is_some(),
        "the first request completes and releases the process slot"
    );
    b_send.send(ok_reply()).unwrap();
    let mut again = driver.invoke(
        Arc::new(request()),
        connection_at(ModelProtocol::OpenaiChat, "http://two.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(again.as_mut()).is_some(),
        "the cancelled request's provider permit must be released"
    );
    let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(captured.contains("scope=\"process\""), "{captured}");
    assert!(captured.contains("outcome=\"cancelled\""), "{captured}");
}

fn text_request(bytes: usize) -> ModelRequest {
    ModelRequest::new(
        "local",
        "test-model",
        vec![Message::text(Role::User, "x".repeat(bytes))],
    )
}

fn image_request(data: usize) -> ModelRequest {
    ModelRequest::new(
        "local",
        "test-model",
        vec![Message {
            role: Role::User,
            content: MessageContent::Parts(vec![MessagePart::Image {
                source: ImageSource {
                    file_id: None,
                    source_type: ImageSourceType::Base64,
                    media_type: "image/png".into(),
                    data: Some("x".repeat(data)),
                    url: None,
                },
            }]),
            response_output: None,
        }],
    )
}

fn file_image_request() -> ModelRequest {
    ModelRequest::new(
        "local",
        "test-model",
        vec![Message {
            role: Role::User,
            content: MessageContent::Parts(vec![MessagePart::Image {
                source: ImageSource {
                    file_id: Some("file-1".into()),
                    source_type: ImageSourceType::File,
                    media_type: "image/png".into(),
                    data: None,
                    url: None,
                },
            }]),
            response_output: None,
        }],
    )
}

fn tool_request() -> ModelRequest {
    let mut request = text_request(2);
    request.tools = Some(Arc::new(vec![ToolDefinition {
        name: "schema_tool".into(),
        description: "d".repeat(5_000),
        input_schema: JsonSchema {
            schema_type: None,
            properties: None,
            items: None,
            required: None,
            enum_values: None,
            description: None,
            extensions: serde_json::Map::new(),
        },
        source: ToolSource::Static,
        risk: None,
        metadata: None,
        file_changes: None,
    }]));
    request
}

fn replay_request() -> ModelRequest {
    ModelRequest::new(
        "local",
        "test-model",
        vec![Message {
            role: Role::Assistant,
            content: MessageContent::Text("hi".into()),
            response_output: Some(ProviderResponseOutput {
                model_id: "test-model".into(),
                endpoint: "replay".into(),
                items: vec![
                    json!({"data": "x".repeat(5_000)})
                        .as_object()
                        .unwrap()
                        .clone(),
                ],
            }),
        }],
    )
}

fn metadata_request() -> ModelRequest {
    ModelRequest::new(
        "local",
        "test-model",
        vec![Message {
            role: Role::Assistant,
            content: MessageContent::Parts(vec![MessagePart::Text {
                provider_metadata: Some(ContentMetadata::OpenaiResponses {
                    item_id: "item-1".into(),
                    encrypted_content: Some("x".repeat(5_000)),
                    summary_index: None,
                    phase: None,
                }),
                text: "hi".into(),
                start_time: None,
                end_time: None,
            }]),
            response_output: None,
        }],
    )
}

fn system_request() -> ModelRequest {
    let mut request = text_request(2);
    request.system = Some(Arc::new(SystemPrompt::Text("s".repeat(5_000))));
    request
}

fn decision_request() -> ModelDecisionRequest {
    ModelDecisionRequest {
        provider_id: "local".into(),
        model_id: "test-model".into(),
        state: "s".repeat(65_537),
        questions: vec![DecisionQuestionSpec {
            id: "decision".into(),
            instructions: "Pick one.".into(),
            options: vec![
                DecisionOption {
                    id: "allow".into(),
                    description: "Allow.".into(),
                },
                DecisionOption {
                    id: "deny".into(),
                    description: "Deny.".into(),
                },
            ],
        }],
        images: vec![],
    }
}

fn decision_reply() -> ScriptedReply {
    let body = ScriptedBody::default();
    body.push(Bytes::from(
        serde_json::to_vec(&json!({
            "model": "test-model",
            "answers": [{
                "name": "decision",
                "type": "choice",
                "choice": "allow",
                "confidence": 0.95,
                "probabilities": [
                    {"value": "allow", "probability": 0.9},
                    {"value": "deny", "probability": 0.1}
                ]
            }],
            "usage": {"input_tokens": 5, "output_tokens": 2}
        }))
        .unwrap(),
    ));
    body.close();
    ScriptedReply {
        status: http::StatusCode::OK,
        headers: headers("application/json"),
        body,
    }
}

#[tokio::test]
async fn a_sized_request_holds_capacity_until_released() {
    install_test_logger();
    let slow = Arc::new(AtomicUsize::new(0));
    let direct = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let fetch = Arc::new(RoutedFetch {
        slow: slow.clone(),
        fast: direct.clone(),
        gate: gate.clone(),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(64 * 1024, 128 * 1024, 512 * 1024));
    let mut holding = driver.invoke(
        Arc::new(text_request(65_537)),
        connection_at(ModelProtocol::OpenaiChat, "http://slow.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the two-unit request holds the provider pool"
    );
    let mut waiting = driver.invoke(
        Arc::new(text_request(65_536)),
        connection_at(ModelProtocol::OpenaiChat, "http://slow.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_none(),
        "the one-unit request must wait for the full provider pool"
    );
    let mut direct_call = driver.invoke(
        Arc::new(text_request(65_535)),
        connection_at(ModelProtocol::OpenaiChat, "http://fast.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(direct_call.as_mut()).is_some(),
        "a request under the fast path must not wait for capacity"
    );
    assert_eq!(
        slow.load(Ordering::SeqCst),
        1,
        "only the sized request may reach the provider before the release"
    );
    gate.add_permits(2);
    assert!(
        poll_until_idle(holding.as_mut()).is_some(),
        "the sized request completes when the provider answers"
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_some(),
        "the waiting request proceeds after the capacity is released"
    );
    assert_eq!(slow.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_sized_request_holds_process_capacity_across_providers() {
    install_test_logger();
    let slow = Arc::new(AtomicUsize::new(0));
    let direct = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let fetch = Arc::new(RoutedFetch {
        slow: slow.clone(),
        fast: direct.clone(),
        gate: gate.clone(),
    });
    let driver = budgeted_driver(
        fetch,
        RequestBudget::new(64 * 1024, 1024 * 1024, 128 * 1024),
    );
    let mut holding = driver.invoke(
        Arc::new(text_request(65_537)),
        connection_at(ModelProtocol::OpenaiChat, "http://slow.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the sized request holds the process pool"
    );
    let mut waiting = driver.invoke(
        Arc::new(text_request(65_537)),
        connection_at(ModelProtocol::OpenaiChat, "http://other.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_none(),
        "the other provider's sized request must wait for the process pool"
    );
    let mut direct_call = driver.invoke(
        Arc::new(text_request(65_535)),
        connection_at(ModelProtocol::OpenaiChat, "http://fast.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(direct_call.as_mut()).is_some(),
        "a request under the fast path must not wait for capacity"
    );
    assert_eq!(slow.load(Ordering::SeqCst), 1);
    gate.add_permits(1);
    assert!(
        poll_until_idle(holding.as_mut()).is_some(),
        "the sized request completes when the provider answers"
    );
    assert!(
        poll_until_idle(waiting.as_mut()).is_some(),
        "the waiting request proceeds after the process pool is released"
    );
    assert_eq!(slow.load(Ordering::SeqCst), 1);
    assert_eq!(direct.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn short_prompts_with_large_attachments_are_charged() {
    install_test_logger();
    let slow = Arc::new(AtomicUsize::new(0));
    let direct = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let fetch = Arc::new(RoutedFetch {
        slow: slow.clone(),
        fast: direct.clone(),
        gate: gate.clone(),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(4 * 1024, 64 * 1024, 256 * 1024));
    let mut holder = driver.invoke(
        Arc::new(text_request(5_000)),
        connection_at(ModelProtocol::OpenaiChat, "http://slow.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holder.as_mut()).is_none(),
        "the holder takes the only provider unit"
    );
    let requests = [
        tool_request(),
        replay_request(),
        metadata_request(),
        system_request(),
        image_request(5_000),
    ];
    let mut pending = Vec::new();
    for request in requests {
        pending.push(driver.invoke(
            Arc::new(request),
            connection_at(ModelProtocol::OpenaiChat, "http://slow.test/v1"),
            CancellationToken::new(),
        ));
    }
    for future in &mut pending {
        assert!(
            poll_until_idle(future.as_mut()).is_none(),
            "a short prompt with a large schema, record, system prompt or image must be charged"
        );
    }
    let mut small = driver.invoke(
        Arc::new(text_request(10)),
        connection_at(ModelProtocol::OpenaiChat, "http://fast.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(small.as_mut()).is_some(),
        "a genuinely small prompt must still reach the provider directly"
    );
    assert_eq!(
        slow.load(Ordering::SeqCst),
        1,
        "only the holder may reach the provider before the release: charged requests must stay admitted"
    );
    gate.add_permits(6);
    assert!(poll_until_idle(holder.as_mut()).is_some());
    for future in &mut pending {
        assert!(poll_until_idle(future.as_mut()).is_some());
    }
    assert_eq!(slow.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn a_file_image_reference_charges_capacity_until_materialization() {
    install_test_logger();
    let (fetch, reply) = scripted();
    let driver = budgeted_driver(
        fetch,
        RequestBudget::new(0, 77 * 64 * 1024, 256 * 64 * 1024),
    );
    let mut holding = driver.invoke(
        Arc::new(text_request(1)),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the one-unit request holds one provider unit"
    );
    let mut unreferenced = driver.invoke(
        Arc::new(file_image_request()),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(unreferenced.as_mut()).is_none(),
        "a file image reference must hold the reference charge while the pool lacks it"
    );
    reply.send(ok_reply()).unwrap();
    assert!(poll_until_idle(holding.as_mut()).is_some());
    let outcome = poll_until_idle(unreferenced.as_mut())
        .expect("the released reference charge must let the request proceed");
    assert!(
        outcome.is_err(),
        "the request must proceed to materialization and fail there"
    );
}

#[tokio::test]
async fn a_dropped_capacity_wait_logs_and_releases_its_permits() {
    let (_guard, logs) = capture_logger();
    let (a_send, a_reply) = tokio::sync::oneshot::channel();
    let (c_send, c_reply) = tokio::sync::oneshot::channel();
    let fetch = Arc::new(QueueFetch {
        replies: Mutex::new(VecDeque::from(vec![a_reply, c_reply])),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(0, 64 * 1024, 64 * 1024));
    let mut holding = driver.invoke(
        Arc::new(text_request(1)),
        connection_at(ModelProtocol::OpenaiChat, "http://one.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the first request takes the only process slot"
    );
    let mut dropped = driver.invoke(
        Arc::new(text_request(1)),
        connection_at(ModelProtocol::OpenaiChat, "http://two.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(dropped.as_mut()).is_none(),
        "the second request takes its provider permit and waits for the process slot"
    );
    drop(dropped);
    let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(captured.contains("outcome=\"dropped\""), "{captured}");
    assert!(captured.contains("scope=\"process\""), "{captured}");
    a_send.send(ok_reply()).unwrap();
    assert!(
        poll_until_idle(holding.as_mut()).is_some(),
        "the first request completes and releases the process slot"
    );
    c_send.send(ok_reply()).unwrap();
    let mut again = driver.invoke(
        Arc::new(text_request(1)),
        connection_at(ModelProtocol::OpenaiChat, "http://two.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(again.as_mut()).is_some(),
        "the dropped request's provider permit must be released"
    );
}

#[tokio::test]
async fn a_decision_request_waits_for_capacity() {
    install_test_logger();
    let (a_send, a_reply) = tokio::sync::oneshot::channel();
    let (d_send, d_reply) = tokio::sync::oneshot::channel();
    let fetch = Arc::new(QueueFetch {
        replies: Mutex::new(VecDeque::from(vec![a_reply, d_reply])),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(64 * 1024, 128 * 1024, 512 * 1024));
    let mut holding = driver.invoke(
        Arc::new(text_request(65_537)),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(holding.as_mut()).is_none(),
        "the invoke holds the shared provider pool"
    );
    let mut decision = driver.decide(
        Arc::new(decision_request()),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(
        poll_until_idle(decision.as_mut()).is_none(),
        "the decision request must wait for the shared provider pool"
    );
    a_send.send(ok_reply()).unwrap();
    assert!(poll_until_idle(holding.as_mut()).is_some());
    d_send.send(decision_reply()).unwrap();
    let reply = match poll_until_idle(decision.as_mut())
        .expect("the decision request proceeds once the capacity is released")
    {
        Ok(reply) => reply,
        Err(error) => panic!("the decision call must complete with an answer: {error:?}"),
    };
    let answer = reply
        .answers
        .get("decision")
        .expect("the decision answers its question");
    assert_eq!(answer.choice, "allow");
    assert_eq!(
        answer
            .probabilities
            .as_ref()
            .and_then(|probabilities| probabilities.get("allow"))
            .copied(),
        Some(0.9)
    );
}

#[tokio::test]
async fn an_unguarded_callsite_registration_does_not_silence_captured_waits() {
    install_test_logger();
    let (_guard, logs) = capture_logger();
    let thread = std::thread::spawn(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (a_send, a_reply) = tokio::sync::oneshot::channel();
            let (b_send, b_reply) = tokio::sync::oneshot::channel();
            let fetch = Arc::new(QueueFetch {
                replies: Mutex::new(VecDeque::from(vec![a_reply, b_reply])),
            });
            let driver = budgeted_driver(fetch, RequestBudget::new(0, 64 * 1024, 256 * 1024));
            let mut holding = driver.invoke(
                Arc::new(text_request(1)),
                connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
                CancellationToken::new(),
            );
            poll_until_idle(holding.as_mut());
            let mut waiting = driver.invoke(
                Arc::new(text_request(1)),
                connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
                CancellationToken::new(),
            );
            poll_until_idle(waiting.as_mut());
            a_send.send(ok_reply()).unwrap();
            b_send.send(ok_reply()).unwrap();
            poll_until_idle(holding.as_mut());
            poll_until_idle(waiting.as_mut());
        });
    });
    thread.join().unwrap();
    let (a_send, a_reply) = tokio::sync::oneshot::channel();
    let (b_send, b_reply) = tokio::sync::oneshot::channel();
    let fetch = Arc::new(QueueFetch {
        replies: Mutex::new(VecDeque::from(vec![a_reply, b_reply])),
    });
    let driver = budgeted_driver(fetch, RequestBudget::new(0, 64 * 1024, 256 * 1024));
    let mut holding = driver.invoke(
        Arc::new(text_request(1)),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(poll_until_idle(holding.as_mut()).is_none());
    let mut waiting = driver.invoke(
        Arc::new(text_request(1)),
        connection_at(ModelProtocol::OpenaiChat, "http://aimux.test/v1"),
        CancellationToken::new(),
    );
    assert!(poll_until_idle(waiting.as_mut()).is_none());
    a_send.send(ok_reply()).unwrap();
    b_send.send(ok_reply()).unwrap();
    assert!(poll_until_idle(holding.as_mut()).is_some());
    assert!(poll_until_idle(waiting.as_mut()).is_some());
    let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(
        captured.contains("outcome=\"acquired\""),
        "a wait settled on this thread must be captured after an unguarded thread touched the same callsite: {captured}"
    );
}
