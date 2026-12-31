use crate::ModalityAdapterService;
use crate::adapter::{
    AdapterError, AdapterErrorCode, RealtimeConnection, RealtimeEnd, RealtimeEvent, RealtimeFrame,
    RealtimeTransport,
};
use crate::engine::{Shared, invalid_input, not_found, resolve_task_model, unavailable};
use crate::{catalog_category, evaluate, unknown_operation};
use dim_agent_capabilities::host::{ModalityConnection, ModalityConnectionHost, ModalityTarget};
use dim_agent_capabilities::methods::{Caller, RpcError};
use dim_agent_types::ModelId;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_SESSIONS: usize = 4;
pub const DEFAULT_FRAME_BYTES: usize = 1024 * 1024;
pub const DEFAULT_IDLE: Duration = Duration::from_secs(600);
const EVENT_BUFFER: usize = 16;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RealtimeLimits {
    pub sessions: usize,
    pub frame_bytes: usize,
    pub idle: Duration,
}
impl Default for RealtimeLimits {
    fn default() -> Self {
        Self {
            sessions: DEFAULT_SESSIONS,
            frame_bytes: DEFAULT_FRAME_BYTES,
            idle: DEFAULT_IDLE,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeOpen {
    pub operation: String,
    #[serde(default)]
    pub model: Option<ModelId>,
    #[serde(default = "empty_object")]
    pub params: Value,
}
fn empty_object() -> Value {
    json!({})
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeSend {
    pub connection_id: String,
    pub frame: RealtimeFrame,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeClose {
    pub connection_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeOpenedReply {
    pub connection_id: String,
    pub transport: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<RealtimeConnection>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Closed,
    Disconnected,
    Provider,
    Expired,
    Idle,
    Unloaded,
    Error,
}
impl End {
    fn reason(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Disconnected => "disconnected",
            Self::Provider => "provider",
            Self::Expired => "expired",
            Self::Idle => "idle",
            Self::Unloaded => "unloaded",
            Self::Error => "error",
        }
    }
    fn reported(self) -> bool {
        self != Self::Disconnected
    }
}

struct Session {
    id: String,
    owner: String,
    channel: String,
    adapter: Arc<ModalityAdapterService>,
    activity: Notify,
    cancel: CancellationToken,
    finished: CancellationToken,
}

pub(crate) struct Realtime {
    shared: Arc<Shared>,
    limits: RealtimeLimits,
    slots: Arc<Semaphore>,
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    stop: CancellationToken,
}

impl Realtime {
    pub(crate) fn new(shared: Arc<Shared>, limits: RealtimeLimits) -> Self {
        Self {
            shared,
            limits,
            slots: Arc::new(Semaphore::new(limits.sessions)),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            stop: CancellationToken::new(),
        }
    }

    pub(crate) async fn open(
        self: &Arc<Self>,
        request: RealtimeOpen,
        caller: Caller,
        cancel: &CancellationToken,
    ) -> Result<RealtimeOpenedReply, RpcError> {
        if self.stop.is_cancelled() {
            return Err(RpcError::reloading());
        }
        let owner = caller.id().to_owned();
        let category =
            catalog_category("realtime").expect("the realtime category is in the catalog");
        let row = category
            .rows
            .iter()
            .find(|row| row.operation == request.operation)
            .ok_or_else(|| {
                unknown_operation(format!("Unknown realtime operation {}", request.operation))
            })?;
        if !request.params.is_object() {
            return Err(invalid_input("params must be an object"));
        }
        let permit = self.slots.clone().try_acquire_owned().map_err(|_| {
            RpcError::app(
                -32000,
                "realtime_limit",
                format!(
                    "At most {} realtime sessions run at once",
                    self.limits.sessions
                ),
            )
        })?;
        let (_, evaluation) = evaluate(
            &self.shared.settings,
            &self.shared.model,
            &self.shared.ctx,
            self.shared.ocr_helper.as_deref(),
            cancel,
            crate::OcrLookup::Skip,
        )
        .await?;
        let model = resolve_task_model(&evaluation, category.name, row, request.model.as_ref())?;
        let Ok(spec) = evaluation.operation_spec(&model, category.name, row.operation) else {
            return Err(unavailable(format!(
                "No available adapter serves {} for this model",
                row.id(category.name)
            )));
        };
        crate::engine::check_spec_params(&spec, &request.params, &row.id(category.name))?;
        let Some(adapter) = evaluation.adapter(&model.provider_id) else {
            return Err(unavailable(format!(
                "No available adapter serves {}",
                row.id(category.name)
            )));
        };
        let connection = self.connection(&model, row, cancel).await?;
        if connection.realtime.is_none() {
            return Err(unavailable("The model declares no realtime transport"));
        }
        let cancel_session = CancellationToken::new();
        let (events_tx, events_rx) = mpsc::channel(EVENT_BUFFER);
        let opened = tokio::select! {
            result = adapter.0.realtime_open(
                connection,
                request.params,
                events_tx,
                cancel_session.child_token(),
            ) =>
            {
                match result {
                    Ok(opened) => opened,
                    Err(error) => {
                        cancel_session.cancel();
                        return Err(adapter_error(error));
                    }
                }
            }
            _ = cancel.cancelled() => {
                cancel_session.cancel();
                return Err(RpcError::interrupted());
            }
        };
        let id = format!("rc_{}", uuid::Uuid::new_v4());
        let expires = opens_until(&opened.connection, &self.shared);
        let session = Arc::new(Session {
            id: id.clone(),
            owner,
            channel: opened.channel_id,
            adapter,
            activity: Notify::new(),
            cancel: cancel_session,
            finished: CancellationToken::new(),
        });
        self.sessions
            .lock()
            .unwrap()
            .insert(id.clone(), session.clone());
        self.spawn(session, events_rx, permit, caller, expires);
        Ok(RealtimeOpenedReply {
            connection_id: id,
            transport: opened.transport.as_str(),
            connection: opened.connection,
        })
    }

    pub(crate) async fn send(
        &self,
        request: RealtimeSend,
        caller: &Caller,
        cancel: &CancellationToken,
    ) -> Result<Value, RpcError> {
        let session = self.owned(&request.connection_id, caller)?;
        let bytes = request.frame.bytes().map_err(adapter_error)?;
        if bytes.len() > self.limits.frame_bytes {
            return Err(invalid_input(format!(
                "A realtime frame is at most {} bytes",
                self.limits.frame_bytes
            )));
        }
        session.activity.notify_one();
        let send_cancel = cancel.child_token();
        tokio::select! {
            result = session
                .adapter
                .0
                .realtime_send(&session.channel, request.frame, send_cancel) =>
            {
                result.map_err(adapter_error)?;
                Ok(json!({}))
            }
            _ = cancel.cancelled() => Err(RpcError::interrupted()),
        }
    }

    pub(crate) fn close(&self, request: RealtimeClose, caller: &Caller) -> Result<Value, RpcError> {
        let session = self.owned(&request.connection_id, caller)?;
        self.sessions.lock().unwrap().remove(&request.connection_id);
        session.cancel.cancel();
        Ok(json!({}))
    }

    fn owned(&self, connection_id: &str, caller: &Caller) -> Result<Arc<Session>, RpcError> {
        let session = self.sessions.lock().unwrap().get(connection_id).cloned();
        match session {
            Some(session) if session.owner == caller.id() => Ok(session),
            _ => Err(not_found(format!(
                "No realtime session {connection_id} on this connection"
            ))),
        }
    }

    async fn connection(
        &self,
        model: &ModelId,
        row: &crate::OperationRow,
        cancel: &CancellationToken,
    ) -> Result<ModalityConnection, RpcError> {
        let Some(host) = self.shared.ctx.get::<ModalityConnectionHost>() else {
            return Err(unavailable(
                "Provider does not serve a non-conversational connection",
            ));
        };
        host.0
            .resolve_for_modality(
                ModalityTarget {
                    target: model.clone(),
                    operation: row.id("realtime"),
                },
                cancel.child_token(),
            )
            .await
            .map_err(crate::host_error)
    }

    fn spawn(
        self: &Arc<Self>,
        session: Arc<Session>,
        events: mpsc::Receiver<RealtimeEvent>,
        permit: OwnedSemaphorePermit,
        caller: Caller,
        expires: Option<tokio::time::Instant>,
    ) {
        let realtime = self.clone();
        tokio::spawn(supervise(
            realtime, session, events, permit, caller, expires,
        ));
    }

    pub(crate) async fn shutdown(&self) {
        self.stop.cancel();
        let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        let deadline = tokio::time::Instant::now() + CLOSE_TIMEOUT + SHUTDOWN_GRACE;
        for session in &sessions {
            let _ = tokio::time::timeout_at(deadline, session.finished.cancelled()).await;
        }
    }
}

impl RealtimeTransport {
    fn as_str(self) -> &'static str {
        match self {
            Self::Relay => "relay",
            Self::Direct => "direct",
        }
    }
}

fn opens_until(
    connection: &Option<RealtimeConnection>,
    shared: &Shared,
) -> Option<tokio::time::Instant> {
    let text = connection.as_ref()?.expires_at.as_deref()?;
    let at = text.parse::<Timestamp>().ok()?;
    let delta = at.duration_since(shared.clock.now());
    let delta = Duration::try_from(delta).unwrap_or_default();
    Some(tokio::time::Instant::now() + delta)
}

fn adapter_error(error: AdapterError) -> RpcError {
    match error.code {
        AdapterErrorCode::InvalidInput => invalid_input(error.message),
        AdapterErrorCode::Unavailable => unavailable(error.message),
        AdapterErrorCode::ProviderError => RpcError::app(-32000, "provider_error", error.message),
    }
}

async fn supervise(
    realtime: Arc<Realtime>,
    session: Arc<Session>,
    mut events: mpsc::Receiver<RealtimeEvent>,
    permit: OwnedSemaphorePermit,
    caller: Caller,
    expires: Option<tokio::time::Instant>,
) {
    let limits = realtime.limits;
    let mut idle_at = tokio::time::Instant::now() + limits.idle;
    let end = loop {
        tokio::select! {
            _ = caller.closed() => break End::Disconnected,
            _ = realtime.stop.cancelled() => break End::Unloaded,
            _ = session.cancel.cancelled() => break End::Closed,
            _ = session.activity.notified() => {
                idle_at = tokio::time::Instant::now() + limits.idle;
            }
            _ = expiry(expires) => break End::Expired,
            event = events.recv() => {
                match event {
                    Some(RealtimeEvent::Event(event)) => {
                        idle_at = tokio::time::Instant::now() + limits.idle;
                        if caller
                            .notify("modality.realtime.event", event_params(&session.id, event))
                            .is_err()
                        {
                            break End::Disconnected;
                        }
                    }
                    Some(RealtimeEvent::Ended(RealtimeEnd::Provider)) => break End::Provider,
                    Some(RealtimeEvent::Ended(RealtimeEnd::Error(message))) => {
                        tracing::warn!(session = %session.id, %message, "realtime session failed");
                        break End::Error;
                    }
                    None => break End::Error,
                }
            }
            _ = tokio::time::sleep_until(idle_at) => break End::Idle,
        }
    };
    {
        let mut sessions = realtime.sessions.lock().unwrap();
        if sessions
            .get(&session.id)
            .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            sessions.remove(&session.id);
        }
    }
    let _ = tokio::time::timeout(
        CLOSE_TIMEOUT,
        session.adapter.0.realtime_close(&session.channel),
    )
    .await;
    if end.reported() {
        let mut params = Map::new();
        params.insert("connectionId".into(), json!(session.id));
        params.insert("reason".into(), json!(end.reason()));
        let _ = caller.notify("modality.realtime.ended", params);
    }
    drop(permit);
    session.finished.cancel();
}

async fn expiry(expires: Option<tokio::time::Instant>) {
    match expires {
        Some(expires) => tokio::time::sleep_until(expires).await,
        None => std::future::pending().await,
    }
}

fn event_params(connection_id: &str, event: Value) -> Map<String, Value> {
    let mut params = Map::new();
    params.insert("connectionId".into(), json!(connection_id));
    params.insert("event".into(), event);
    params
}
