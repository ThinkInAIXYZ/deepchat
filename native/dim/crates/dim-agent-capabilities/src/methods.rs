use dim_agent_runtime::{AgentError, Names, Registrations};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, InstanceId, Key, TypeKey};
use rutis::{Ctx, Error};
use rutis_bridge::session::Error as BridgeError;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    sync::{Arc, Mutex, Weak},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Debug, Clone, Serialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<ErrorData>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorData {
    pub app_error: String,
    #[serde(flatten)]
    pub details: BTreeMap<String, Value>,
    #[serde(flatten)]
    pub daemon_busy: Option<Box<DaemonBusy>>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonBusy {
    pub connections: usize,
    pub attached_sessions: usize,
    pub running: usize,
}
impl RpcError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::app(-32602, "invalid_params", message)
    }
    pub fn app(code: i32, app_error: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(ErrorData {
                app_error: app_error.into(),
                details: BTreeMap::new(),
                daemon_busy: None,
            }),
        }
    }
    pub fn daemon_busy(connections: usize, attached_sessions: usize, running: usize) -> Self {
        Self {
            code: -32000,
            message: "The App Server is in use".into(),
            data: Some(ErrorData {
                app_error: "daemon_busy".into(),
                details: BTreeMap::new(),
                daemon_busy: Some(Box::new(DaemonBusy {
                    connections,
                    attached_sessions,
                    running,
                })),
            }),
        }
    }
    pub fn wire(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
    pub fn reloading() -> Self {
        Self::app(
            -32000,
            "service_reloading",
            "Server service is reloading; retry",
        )
    }
    pub fn unknown_method() -> Self {
        Self::app(-32601, "unknown_method", "Unknown method")
    }
    pub fn interrupted() -> Self {
        Self::app(
            -32000,
            "operation_interrupted",
            "Service reloaded; the operation may already have committed. Read the current state before retrying",
        )
    }
    pub fn is_closed(&self) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| data.app_error == "session_closed")
    }
    pub fn closed() -> Self {
        Self::app(
            -32000,
            "session_closed",
            "Session is closed or does not exist",
        )
    }
    pub fn service(code: &str, message: impl Into<String>) -> Self {
        let wire = match code {
            "invalid_params" => -32602,
            "unknown_method" => -32601,
            _ => -32000,
        };
        Self::app(wire, code, message)
    }
    fn agent(variant: &str, message: String) -> Self {
        match variant {
            "InvalidInput" | "UnknownBranch" => Self::app(-32000, "session_invalid_input", message),
            "Closed" => Self::app(-32000, "session_closed", message),
            "Build" => Self::app(
                -32000,
                "session_build_failed",
                "Session initialization failed",
            ),
            "Reloading" => Self::reloading(),
            "PublicationUnknown" => Self::app(-32000, "publication_unknown", message),
            "AmbiguousSubmission" => Self::app(
                -32000,
                "submission_ambiguous",
                "Submission identity belongs to multiple inputs",
            ),
            "BranchEnded" => Self::app(-32000, "branch_ended", message),
            "InputBlocked" => Self::app(-32000, "input_blocked", message),
            _ => Self::wire(-32603, "Session operation failed"),
        }
    }
}
impl From<dim_agent_runtime::RouteError> for RpcError {
    fn from(error: dim_agent_runtime::RouteError) -> Self {
        RpcError::from(AgentError::from(error))
    }
}

impl From<crate::host::InputFileError> for RpcError {
    fn from(error: crate::host::InputFileError) -> Self {
        match error {
            crate::host::InputFileError::Missing {
                file_id,
                image: true,
            } => Self::wire(-32603, format!("Session image file is missing: {file_id}")),
            crate::host::InputFileError::Missing {
                file_id,
                image: false,
            } => Self::wire(-32603, format!("Session file is missing: {file_id}")),
            crate::host::InputFileError::Storage(message) => {
                Self::from(AgentError::Storage(message))
            }
            crate::host::InputFileError::Invalid(message) => {
                Self::from(AgentError::InvalidInput(message))
            }
            crate::host::InputFileError::Cancelled(message) => {
                Self::from(AgentError::Cancelled(message))
            }
        }
    }
}

impl From<AgentError> for RpcError {
    fn from(error: AgentError) -> Self {
        Self::from_agent(error, false)
    }
}

impl RpcError {
    pub fn from_session_read(error: AgentError) -> Self {
        Self::from_agent(error, true)
    }

    pub fn for_failed_read(self) -> Self {
        if self.code == -32603 && self.data.is_none() {
            Self::session_read_failed()
        } else {
            self
        }
    }

    fn session_read_failed() -> Self {
        Self::service("session_read_failed", "Session read failed")
    }

    fn from_agent(error: AgentError, read: bool) -> Self {
        let error = match &error {
            AgentError::Framework(kind) => match kind.as_ref() {
                rutis::host::ErrorKind::PluginFailed(source) => source
                    .downcast_ref::<AgentError>()
                    .cloned()
                    .unwrap_or(error),
                _ => error,
            },
            _ => error,
        };
        if let AgentError::BranchRefused { refusal, message } = &error {
            return Self::service(refusal.code(), message.clone());
        }
        let variant = match &error {
            AgentError::StorageBusy(_) | AgentError::Cancelled(_) if read => {
                return Self::service("session_busy", "Session read temporarily unavailable");
            }
            AgentError::Storage(_)
            | AgentError::Framework(_)
            | AgentError::Fault { .. }
            | AgentError::Multiple(_)
                if read =>
            {
                return Self::session_read_failed();
            }
            AgentError::InvalidInput(_) => "InvalidInput",
            AgentError::InUse(_) => "InvalidInput",
            AgentError::UnknownBranch(_) => "UnknownBranch",
            AgentError::Closed(_) => "Closed",
            AgentError::Build(_) => "Build",
            AgentError::Reloading(_) => "Reloading",
            AgentError::PublicationUnknown(_) => "PublicationUnknown",
            AgentError::AmbiguousSubmission(_) => "AmbiguousSubmission",
            AgentError::BranchEnded(_) => "BranchEnded",
            AgentError::InputBlocked(_) => "InputBlocked",
            _ => "",
        };
        Self::agent(variant, error.to_string())
    }
}

pub fn params<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|_| RpcError::invalid("Invalid request parameters"))
}

pub fn reply(value: impl Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(value)
        .map_err(|_| RpcError::wire(-32603, "Method reply serialization failed"))
}

pub fn valid_name(name: &str) -> bool {
    name.len() <= 128
        && name.split('.').all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

pub fn within(name: &str, namespace: &str) -> bool {
    name == namespace
        || name
            .strip_prefix(namespace)
            .is_some_and(|suffix| suffix.starts_with('.'))
}

#[derive(Clone)]
pub struct MethodCall {
    pub method: String,
    pub params: Value,
    pub origin: Origin,
}

#[derive(Clone, Default)]
pub struct Origin {
    pub caller: Option<Caller>,
}

pub type Handler = Arc<
    dyn Fn(MethodCall, CancellationToken, Progress) -> BoxFuture<'static, Result<Value, RpcError>>
        + Send
        + Sync,
>;

type Sink = Box<dyn Fn(Value) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyError {
    Undeclared,
    Gone,
    TooLarge,
}
impl NotifyError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Undeclared => "undeclared",
            Self::Gone => "gone",
            Self::TooLarge => "too_large",
        }
    }
}
impl std::fmt::Display for NotifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

pub trait CallerConnection: Send + Sync + 'static {
    fn id(&self) -> &str;
    fn features(&self) -> &[String] {
        &[]
    }
    fn is_closed(&self) -> bool;
    fn notify(
        &self,
        method: &str,
        params: serde_json::Map<String, Value>,
    ) -> Result<(), NotifyError>;
    fn closed(&self) -> BoxFuture<'static, ()>;
    fn is_released(&self) -> bool {
        true
    }
    fn released(&self) -> BoxFuture<'static, ()> {
        Box::pin(std::future::ready(()))
    }
}

#[derive(Clone)]
pub struct Caller(Arc<CallerInner>);

struct CallerInner {
    connection: Arc<dyn CallerConnection>,
    provider: Weak<MethodProvider>,
    notifying: CancellationToken,
    call: Option<String>,
}
impl Caller {
    pub fn id(&self) -> &str {
        self.0.connection.id()
    }
    pub fn offers(&self, feature: &str) -> bool {
        self.0
            .connection
            .features()
            .iter()
            .any(|offered| offered == feature)
    }
    pub(crate) fn call_id(&self) -> Option<&str> {
        self.0.call.as_deref()
    }
    pub fn notify(
        &self,
        method: &str,
        params: serde_json::Map<String, Value>,
    ) -> Result<(), NotifyError> {
        if self.0.notifying.is_cancelled() {
            return Err(NotifyError::Gone);
        }
        let Some(provider) = self.0.provider.upgrade() else {
            return Err(NotifyError::Gone);
        };
        if !provider.declares(method) {
            return Err(NotifyError::Undeclared);
        }
        self.0.connection.notify(method, params)
    }
    pub fn is_closed(&self) -> bool {
        self.0.connection.is_closed()
    }
    pub fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        self.0.connection.closed()
    }
    pub fn is_released(&self) -> bool {
        self.0.connection.is_released()
    }
    pub fn released(&self) -> impl Future<Output = ()> + Send + 'static {
        self.0.connection.released()
    }
}

#[derive(Clone)]
pub struct CallSite {
    pub connection: Arc<dyn CallerConnection>,
    pub direct: Arc<dyn CallerConnection>,
    pub callers: Arc<Callers>,
    pub closed: CancellationToken,
}

struct ConnectionEntry {
    connection: Arc<dyn CallerConnection>,
    calls: HashMap<String, Weak<dyn CallerConnection>>,
}

#[derive(Default)]
struct CallerIndex {
    providers: HashMap<InstanceId, Vec<Weak<MethodProvider>>>,
    entries: HashMap<(InstanceId, String), ConnectionEntry>,
}

#[derive(Default)]
pub struct Callers(Mutex<CallerIndex>);

pub struct CallRegistration {
    callers: Arc<Callers>,
    instance: InstanceId,
    connection: String,
    call: String,
}
impl CallRegistration {
    pub fn finish(self) {
        let Self {
            callers,
            instance,
            connection,
            call,
        } = self;
        let mut index = callers.0.lock().expect("caller index");
        if let Some(entry) = index.entries.get_mut(&(instance, connection)) {
            entry.calls.remove(&call);
        }
    }
}

impl Callers {
    pub fn record(
        self: &Arc<Self>,
        instance: InstanceId,
        connection: &Arc<dyn CallerConnection>,
        direct: Arc<dyn CallerConnection>,
        call: &str,
        provider: &Arc<MethodProvider>,
        closed: &CancellationToken,
    ) -> CallRegistration {
        let connection_id = connection.id().to_owned();
        let mut index = self.0.lock().expect("caller index");
        let weak = Arc::downgrade(provider);
        let providers = index.providers.entry(instance).or_default();
        providers.retain(|existing| existing.strong_count() > 0);
        if !providers.iter().any(|existing| existing.ptr_eq(&weak)) {
            providers.push(weak);
        }
        if !closed.is_cancelled() {
            let entry = index
                .entries
                .entry((instance, connection_id.clone()))
                .or_insert_with(|| ConnectionEntry {
                    connection: direct.clone(),
                    calls: HashMap::new(),
                });
            entry.connection = direct;
            entry
                .calls
                .insert(call.to_owned(), Arc::downgrade(connection));
        }
        CallRegistration {
            callers: self.clone(),
            instance,
            connection: connection_id,
            call: call.to_owned(),
        }
    }
    pub fn notify(
        &self,
        instance: InstanceId,
        connection: &str,
        call: &str,
        method: &str,
        params: serde_json::Map<String, Value>,
    ) -> Result<(), NotifyError> {
        let target = {
            let index = self.0.lock().expect("caller index");
            let Some(providers) = index.providers.get(&instance) else {
                return Err(NotifyError::Gone);
            };
            let mut live = false;
            let mut declared = false;
            for provider in providers {
                if let Some(provider) = provider.upgrade() {
                    live = true;
                    if provider.declares(method) {
                        declared = true;
                        break;
                    }
                }
            }
            if !live {
                return Err(NotifyError::Gone);
            }
            if !declared {
                return Err(NotifyError::Undeclared);
            }
            let Some(entry) = index.entries.get(&(instance, connection.to_owned())) else {
                return Err(NotifyError::Gone);
            };
            match entry.calls.get(call).and_then(Weak::upgrade) {
                Some(sink) => sink,
                None => entry.connection.clone(),
            }
        };
        target.notify(method, params)
    }
    pub fn closed(&self, instance: InstanceId, connection: &str) -> Option<BoxFuture<'static, ()>> {
        let index = self.0.lock().expect("caller index");
        index
            .entries
            .get(&(instance, connection.to_owned()))
            .map(|entry| entry.connection.closed())
    }
    pub fn clear(&self) {
        *self.0.lock().expect("caller index") = CallerIndex::default();
    }
    pub fn close_connection(&self, connection: &str) {
        self.0
            .lock()
            .expect("caller index")
            .entries
            .retain(|(_, id), _| id != connection);
    }
    pub fn forget_instance(&self, instance: InstanceId) {
        let mut index = self.0.lock().expect("caller index");
        index.providers.remove(&instance);
        index.entries.retain(|(owner, _), _| *owner != instance);
    }
    #[cfg(test)]
    fn count(&self) -> usize {
        self.0.lock().expect("caller index").entries.len()
    }
}

#[derive(Clone)]
pub struct Progress(Arc<Mutex<Option<Sink>>>);
impl Progress {
    pub fn send(&self, data: Value) {
        if let Some(sink) = &*self.0.lock().unwrap() {
            sink(data);
        }
    }
    fn close(&self) {
        self.0.lock().unwrap().take();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interruption {
    Report,
    Drain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MethodListed {
    pub name: String,
    pub mutating: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MethodCallOrigin {
    pub connection_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForeignMethodCall {
    pub call_id: String,
    pub method: String,
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<MethodCallOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum MethodRegistrationError {
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    Reserved { message: String },
    #[error("{message}")]
    Duplicate { namespace: String, message: String },
    #[error("{message}")]
    Closed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MethodDecl {
    pub name: String,
    pub mutating: bool,
    pub interruption: Interruption,
    pub progress: bool,
    #[serde(default)]
    pub notifications: Vec<String>,
}
impl MethodDecl {
    pub fn new(name: &str, mutating: bool, interruption: Interruption) -> Self {
        Self {
            name: name.into(),
            mutating,
            interruption,
            progress: false,
            notifications: Vec::new(),
        }
    }
}

pub struct MethodProvider {
    declarations: Vec<MethodDecl>,
    handler: Handler,
    notifications: HashSet<String>,
    instance: InstanceId,
    foreign: bool,
    index: Mutex<Option<Arc<Callers>>>,
    gate: Mutex<()>,
    stopping: CancellationToken,
    notifying: CancellationToken,
    calls: TaskTracker,
}

impl MethodProvider {
    pub fn new(
        ctx: &Ctx,
        namespace: &str,
        declarations: Vec<MethodDecl>,
        handler: Handler,
        foreign: bool,
    ) -> Result<Arc<Self>, Error> {
        let mut unique = HashSet::new();
        let mut notifications = HashSet::new();
        if !valid_name(namespace)
            || declarations.is_empty()
            || declarations.iter().any(|decl| {
                !valid_name(&decl.name)
                    || !within(&decl.name, namespace)
                    || !unique.insert(&decl.name)
            })
            || declarations.iter().any(|decl| {
                decl.notifications.iter().any(|name| {
                    !valid_name(name)
                        || !within(name, namespace)
                        || unique.contains(name)
                        || !notifications.insert(name.clone())
                })
            })
        {
            return Err(rutis::Error::from(ErrorKind::PluginFailed(
                format!("invalid methods for namespace {namespace}").into(),
            )));
        }
        let provider = Arc::new(Self {
            declarations,
            handler,
            notifications,
            instance: ctx.instance(),
            foreign,
            index: Mutex::new(None),
            gate: Mutex::new(()),
            stopping: ctx.cancellation_token().child_token(),
            notifying: CancellationToken::new(),
            calls: TaskTracker::new(),
        });
        let owner = provider.clone();
        ctx.effect(move || async move {
            {
                let _guard = owner.gate.lock().unwrap();
                owner.stopping.cancel();
                owner.notifying.cancel();
                owner.calls.close();
            }
            owner.calls.wait().await;
            if let Some(index) = owner.index.lock().unwrap().take() {
                index.forget_instance(owner.instance);
            }
            Ok(())
        })?;
        Ok(provider)
    }

    pub fn declarations(&self) -> &[MethodDecl] {
        &self.declarations
    }

    pub fn declares(&self, method: &str) -> bool {
        self.notifications.contains(method)
    }

    pub fn accept(
        self: &Arc<Self>,
        method: String,
        params: Value,
        site: Option<CallSite>,
        entry_stopping: CancellationToken,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Accepted, RpcError> {
        let decl = self
            .declarations
            .iter()
            .find(|decl| decl.name == method)
            .ok_or_else(RpcError::unknown_method)?;
        let interruption = decl.interruption;
        let progress = Progress(Arc::new(Mutex::new(
            decl.progress.then(|| Box::new(progress) as Sink),
        )));
        let _guard = self.gate.lock().unwrap();
        if self.stopping.is_cancelled() {
            return Err(RpcError::reloading());
        }
        let mut registration = None;
        let caller = site.map(|site| {
            let call = self.foreign.then(|| uuid::Uuid::new_v4().to_string());
            let caller = Caller(Arc::new(CallerInner {
                connection: site.connection.clone(),
                provider: Arc::downgrade(self),
                notifying: self.notifying.clone(),
                call: call.clone(),
            }));
            if let Some(call) = call {
                *self.index.lock().unwrap() = Some(site.callers.clone());
                registration = Some(site.callers.record(
                    self.instance,
                    &site.connection,
                    site.direct,
                    &call,
                    self,
                    &site.closed,
                ));
            }
            caller
        });
        let call = MethodCall {
            method,
            params,
            origin: Origin { caller },
        };
        let (send, reply) = tokio::sync::oneshot::channel();
        let (settle, settled) = tokio::sync::oneshot::channel::<()>();
        let (handler, stopping, cancel) = (
            self.handler.clone(),
            self.stopping.clone(),
            CancellationToken::new(),
        );
        self.calls.spawn(async move {
            let _settle = settle;
            let operation = handler(call, cancel.clone(), progress.clone());
            tokio::pin!(operation);
            let unloading = async {
                tokio::select! {
                    _ = entry_stopping.cancelled() => {},
                    _ = stopping.cancelled() => {},
                }
            };
            let result = tokio::select! {
                biased;
                _ = unloading => None,
                result = &mut operation => Some(result),
            };
            let result = match result {
                Some(result) => result,
                None => {
                    cancel.cancel();
                    if interruption == Interruption::Report {
                        progress.close();
                        let _ = send.send(Err(RpcError::interrupted()));
                        let _ = operation.await;
                        return;
                    }
                    operation.await
                }
            };
            progress.close();
            let _ = send.send(result);
        });
        Ok(Accepted {
            reply,
            settled,
            registration,
        })
    }
}

pub struct Accepted {
    pub reply: tokio::sync::oneshot::Receiver<Result<Value, RpcError>>,
    pub settled: tokio::sync::oneshot::Receiver<()>,
    pub registration: Option<CallRegistration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DirectReply {
    Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ForeignMethodReply {
    Value {
        kind: DirectReply,
        #[serde(default)]
        value: Value,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ForeignCallError {
    #[error("{message}")]
    Remote {
        name: String,
        remote_code: String,
        message: String,
    },
    #[error("{message}")]
    Binding { message: String },
}

impl From<rutis::host::CallError> for ForeignCallError {
    fn from(error: rutis::host::CallError) -> Self {
        if let Some(raw) = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<BridgeError>())
            && let BridgeError::Remote { name, message, .. } = raw
            && let Some(remote_code) = raw.code()
        {
            return Self::Remote {
                name: name.clone(),
                remote_code: remote_code.to_owned(),
                message: message.clone(),
            };
        }
        Self::Binding {
            message: error.to_string(),
        }
    }
}

pub type ForeignCallback = Arc<
    dyn Fn(
            ForeignMethodCall,
        ) -> BoxFuture<'static, std::result::Result<ForeignMethodReply, ForeignCallError>>
        + Send
        + Sync,
>;

struct ActiveMethodCall {
    cancel: CancellationToken,
    done: CancellationToken,
    progress: Progress,
}

#[derive(Default)]
struct ActiveMethodCalls {
    entries: Mutex<HashMap<String, ActiveMethodCall>>,
}

struct ActiveMethodCallGuard {
    active: Arc<ActiveMethodCalls>,
    call_id: String,
    done: CancellationToken,
}

impl Drop for ActiveMethodCallGuard {
    fn drop(&mut self) {
        self.active
            .entries
            .lock()
            .expect("active method calls")
            .remove(&self.call_id);
        self.done.cancel();
    }
}

impl ActiveMethodCalls {
    fn begin(
        self: &Arc<Self>,
        call_id: String,
        cancel: CancellationToken,
        progress: Progress,
    ) -> ActiveMethodCallGuard {
        let done = CancellationToken::new();
        self.entries.lock().expect("active method calls").insert(
            call_id.clone(),
            ActiveMethodCall {
                cancel,
                done: done.clone(),
                progress,
            },
        );
        ActiveMethodCallGuard {
            active: self.clone(),
            call_id,
            done,
        }
    }

    fn cancel_pair(&self, call_id: &str) -> Option<(CancellationToken, CancellationToken)> {
        self.entries
            .lock()
            .expect("active method calls")
            .get(call_id)
            .map(|entry| (entry.cancel.clone(), entry.done.clone()))
    }

    fn send_progress(&self, call_id: &str, data: Value) {
        let progress = self
            .entries
            .lock()
            .expect("active method calls")
            .get(call_id)
            .map(|entry| entry.progress.clone());
        if let Some(progress) = progress {
            progress.send(data);
        }
    }
}

fn foreign_callback_handler(active: Arc<ActiveMethodCalls>, call: ForeignCallback) -> Handler {
    Arc::new(
        move |MethodCall {
                  method,
                  params,
                  origin,
              }: MethodCall,
              cancel,
              progress| {
            let active = active.clone();
            let call = call.clone();
            Box::pin(async move {
                let interrupted = cancel.clone();
                let call_id = origin
                    .caller
                    .as_ref()
                    .and_then(Caller::call_id)
                    .map(str::to_owned)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let _guard = active.begin(call_id.clone(), cancel, progress);
                let request = ForeignMethodCall {
                    call_id,
                    method,
                    params,
                    origin: origin.caller.as_ref().map(|caller| MethodCallOrigin {
                        connection_id: caller.id().to_owned(),
                    }),
                };
                match call(request).await {
                    Ok(ForeignMethodReply::Value {
                        kind: DirectReply::Value,
                        value,
                    }) => Ok(value),
                    Ok(ForeignMethodReply::Error { code, message }) => {
                        Err(RpcError::service(&code, message))
                    }
                    Err(ForeignCallError::Remote {
                        name,
                        remote_code,
                        message,
                    }) => Err(if name == "AgentError" {
                        RpcError::agent(&remote_code, message)
                    } else {
                        RpcError::service(&remote_code, message)
                    }),
                    Err(ForeignCallError::Binding { message }) => {
                        if interrupted.is_cancelled() {
                            return Err(RpcError::interrupted());
                        }
                        tracing::warn!(%message, "foreign method failed");
                        Err(RpcError::wire(-32603, "Method binding failed"))
                    }
                }
            })
        },
    )
}

pub type Check = Arc<
    dyn Fn(&str, &[MethodDecl]) -> std::result::Result<(), MethodRegistrationError> + Send + Sync,
>;

struct Entry {
    provider: Arc<MethodProvider>,
}

enum Owner {
    Active(Arc<MethodProvider>),
    Left { row: Option<String> },
    None,
}

pub struct MethodTable {
    entries: Arc<Registrations<Entry>>,
    left: Arc<Mutex<HashMap<String, Option<String>>>>,
    active: Arc<ActiveMethodCalls>,
    check: Check,
}

impl MethodTable {
    pub fn new(check: Check) -> Self {
        Self {
            entries: Arc::default(),
            left: Arc::default(),
            active: Arc::default(),
            check,
        }
    }

    pub fn register(
        &self,
        ctx: &Ctx,
        namespace: &str,
        declarations: Vec<MethodDecl>,
        handler: Handler,
    ) -> std::result::Result<(), MethodRegistrationError> {
        self.register_with(ctx, namespace, declarations, handler, false)
    }

    pub fn register_foreign(
        &self,
        ctx: &Ctx,
        namespace: &str,
        declarations: Vec<MethodDecl>,
        call: ForeignCallback,
    ) -> std::result::Result<(), MethodRegistrationError> {
        self.register_with(
            ctx,
            namespace,
            declarations,
            foreign_callback_handler(self.active.clone(), call),
            true,
        )
    }

    pub async fn cancelled(&self, call_id: &str) -> bool {
        let Some((cancel, done)) = self.active.cancel_pair(call_id) else {
            return false;
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => true,
            _ = done.cancelled() => false,
        }
    }

    pub fn progress(&self, call_id: &str, data: Value) {
        self.active.send_progress(call_id, data);
    }

    fn register_with(
        &self,
        ctx: &Ctx,
        namespace: &str,
        declarations: Vec<MethodDecl>,
        handler: Handler,
        foreign: bool,
    ) -> std::result::Result<(), MethodRegistrationError> {
        (self.check)(namespace, &declarations)?;
        let row = ctx.row();
        let provider = MethodProvider::new(ctx, namespace, declarations, handler, foreign)
            .map_err(|error| match error.kind() {
                Some(ErrorKind::PluginFailed(_)) => MethodRegistrationError::Invalid {
                    message: error.to_string(),
                },
                _ => MethodRegistrationError::Closed {
                    message: error.to_string(),
                },
            })?;
        self.entries
            .register(ctx, namespace, Entry { provider })
            .map_err(|error| match error.kind() {
                Some(ErrorKind::PluginFailed(_)) => MethodRegistrationError::Duplicate {
                    namespace: namespace.to_owned(),
                    message: error.to_string(),
                },
                _ => MethodRegistrationError::Closed {
                    message: error.to_string(),
                },
            })?;
        self.left.lock().unwrap().remove(namespace);
        let (left, namespace) = (Arc::downgrade(&self.left), namespace.to_owned());
        ctx.effect(move || async move {
            if let Some(left) = left.upgrade() {
                left.lock().unwrap().insert(namespace, row);
            }
            Ok(())
        })
        .map_err(|error| MethodRegistrationError::Closed {
            message: error.to_string(),
        })?;
        Ok(())
    }

    pub fn call(
        &self,
        name: String,
        params: Value,
        site: Option<CallSite>,
        entry_stopping: CancellationToken,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Accepted, RpcError> {
        self.call_with_withdrawn(name, params, site, entry_stopping, progress, |_| {
            Err(RpcError::unknown_method())
        })
    }

    pub fn call_with_withdrawn(
        &self,
        name: String,
        params: Value,
        site: Option<CallSite>,
        entry_stopping: CancellationToken,
        progress: impl Fn(Value) + Send + Sync + 'static,
        withdrawn: impl Fn(Option<&str>) -> Result<RpcError, RpcError>,
    ) -> Result<Accepted, RpcError> {
        let provider = match self.owner(&name) {
            Owner::Active(provider) => provider,
            Owner::Left { row } => {
                let fallback = withdrawn(row.as_deref())?;
                match self.owner(&name) {
                    Owner::Active(provider) => provider,
                    _ => return Err(fallback),
                }
            }
            Owner::None => return Err(RpcError::unknown_method()),
        };
        provider.accept(name, params, site, entry_stopping, progress)
    }

    fn owner(&self, name: &str) -> Owner {
        if !valid_name(name) {
            return Owner::None;
        }
        let registered = self
            .entries
            .all()
            .into_iter()
            .filter(|entry| within(name, &entry.name))
            .max_by_key(|entry| entry.name.len());
        let left = self
            .left
            .lock()
            .unwrap()
            .iter()
            .filter(|(namespace, _)| within(name, namespace))
            .max_by_key(|(namespace, _)| namespace.len())
            .map(|(namespace, row)| (namespace.clone(), row.clone()));
        match (registered, left) {
            (Some(entry), Some((namespace, _))) if namespace.len() <= entry.name.len() => {
                Owner::Active(entry.value.provider.clone())
            }
            (Some(entry), None) => Owner::Active(entry.value.provider.clone()),
            (_, Some((_, row))) => Owner::Left { row },
            (None, None) => Owner::None,
        }
    }

    pub fn holds(&self, name: &str) -> bool {
        !matches!(self.owner(name), Owner::None)
    }

    pub fn listed(&self) -> Vec<MethodDecl> {
        let entries = self.entries.all();
        let mut methods: Vec<MethodDecl> = entries
            .iter()
            .flat_map(|entry| {
                entry
                    .value
                    .provider
                    .declarations()
                    .iter()
                    .filter(|decl| {
                        entries
                            .iter()
                            .filter(|other| within(&decl.name, &other.name))
                            .max_by_key(|other| other.name.len())
                            .is_some_and(|owner| owner.name == entry.name)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect();
        methods.sort_by(|a, b| a.name.cmp(&b.name));
        methods
    }

    pub fn listed_summary(&self) -> Vec<MethodListed> {
        self.listed()
            .into_iter()
            .map(|decl| MethodListed {
                name: decl.name,
                mutating: decl.mutating,
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReservedMethod {
    pub name: String,
    pub mutating: bool,
    #[serde(default)]
    pub notifications: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReservedMethodsRequest {
    pub namespace: String,
    #[serde(default)]
    pub declarations: Vec<ReservedMethod>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ReservedMethodsError {
    #[error("{message}")]
    Reserved { message: String },
}

pub struct ReservedMethods(Check);

impl ReservedMethods {
    pub fn new(check: Check) -> Self {
        Self(check)
    }
}

#[rutis::service]
impl ReservedMethods {
    pub fn check(
        &self,
        request: ReservedMethodsRequest,
    ) -> std::result::Result<(), ReservedMethodsError> {
        let declarations: Vec<MethodDecl> = request
            .declarations
            .into_iter()
            .map(|declaration| {
                let mut method =
                    MethodDecl::new(&declaration.name, declaration.mutating, Interruption::Drain);
                method.notifications = declaration.notifications;
                method
            })
            .collect();
        (self.0)(&request.namespace, &declarations).map_err(|error| {
            ReservedMethodsError::Reserved {
                message: error.to_string(),
            }
        })
    }
}

pub struct SessionMethods {
    table: Arc<MethodTable>,
    closing: CancellationToken,
}

impl SessionMethods {
    pub fn register_handler(
        methods: &Self,
        ctx: &Ctx,
        namespace: &str,
        declarations: Vec<MethodDecl>,
        handler: Handler,
    ) -> Result<(), Error> {
        if methods.closing.is_cancelled() {
            return Err(MethodRegistrationError::Closed {
                message: "Session methods are closed".into(),
            }
            .into());
        }
        methods
            .table
            .register(ctx, namespace, declarations, handler)
            .map_err(Error::from)
    }

    pub fn call(
        methods: &Self,
        name: String,
        params: Value,
        site: Option<CallSite>,
        entry_stopping: CancellationToken,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Accepted, RpcError> {
        if methods.closing.is_cancelled() {
            return Err(RpcError::reloading());
        }
        methods
            .table
            .call(name, params, site, entry_stopping, progress)
    }

    pub fn call_with_withdrawn(
        methods: &Self,
        name: String,
        params: Value,
        site: Option<CallSite>,
        entry_stopping: CancellationToken,
        progress: impl Fn(Value) + Send + Sync + 'static,
        withdrawn: impl Fn(Option<&str>) -> Result<RpcError, RpcError>,
    ) -> Result<Accepted, RpcError> {
        if methods.closing.is_cancelled() {
            return Err(RpcError::reloading());
        }
        methods
            .table
            .call_with_withdrawn(name, params, site, entry_stopping, progress, withdrawn)
    }
}

#[rutis::service]
impl SessionMethods {
    pub fn register(
        &self,
        ctx: &Ctx,
        namespace: String,
        declarations: Vec<MethodDecl>,
        call: impl Fn(
            ForeignMethodCall,
        )
            -> BoxFuture<'static, std::result::Result<ForeignMethodReply, ForeignCallError>>
        + Send
        + Sync
        + 'static,
    ) -> std::result::Result<(), MethodRegistrationError> {
        if self.closing.is_cancelled() {
            return Err(MethodRegistrationError::Closed {
                message: "Session methods are closed".into(),
            });
        }
        self.table
            .register_foreign(ctx, &namespace, declarations, Arc::new(call))
    }

    pub async fn cancelled(&self, call_id: String) -> bool {
        self.table.cancelled(&call_id).await
    }

    pub fn progress(&self, call_id: String, data: Value) {
        self.table.progress(&call_id, data);
    }

    pub fn holds(&self, name: &str) -> bool {
        self.table.holds(name)
    }

    pub fn listed(&self) -> Vec<MethodListed> {
        self.table.listed_summary()
    }
}

pub type WithdrawnLookup = Arc<dyn Fn(Option<&str>) -> Result<RpcError, RpcError> + Send + Sync>;

pub struct ManagementMethods {
    table: Arc<MethodTable>,
    closing: CancellationToken,
    withdrawn: Option<WithdrawnLookup>,
}

impl ManagementMethods {
    pub fn new(
        table: Arc<MethodTable>,
        closing: CancellationToken,
        withdrawn: Option<WithdrawnLookup>,
    ) -> Self {
        Self {
            table,
            closing,
            withdrawn,
        }
    }

    pub fn register_handler(
        methods: &Self,
        ctx: &Ctx,
        namespace: &str,
        declarations: Vec<MethodDecl>,
        handler: Handler,
    ) -> Result<(), Error> {
        if methods.closing.is_cancelled() {
            return Err(MethodRegistrationError::Closed {
                message: "Management methods are closed".into(),
            }
            .into());
        }
        methods
            .table
            .register(ctx, namespace, declarations, handler)
            .map_err(Error::from)
    }

    pub fn call(
        methods: &Self,
        method: String,
        params: Value,
        site: Option<CallSite>,
        entry_stopping: CancellationToken,
        progress: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Accepted, RpcError> {
        if methods.closing.is_cancelled() {
            return Err(RpcError::reloading());
        }
        let withdrawn = &methods.withdrawn;
        methods
            .table
            .call_with_withdrawn(method, params, site, entry_stopping, progress, |row| {
                match withdrawn {
                    Some(lookup) => lookup(row),
                    None => Err(RpcError::unknown_method()),
                }
            })
    }
}

pub fn is_mutating(methods: &ManagementMethods, name: &str) -> bool {
    methods
        .table
        .listed_summary()
        .into_iter()
        .any(|decl| decl.name == name && decl.mutating)
}

#[rutis::service]
impl ManagementMethods {
    pub fn register(
        &self,
        ctx: &Ctx,
        namespace: String,
        declarations: Vec<MethodDecl>,
        call: impl Fn(
            ForeignMethodCall,
        )
            -> BoxFuture<'static, std::result::Result<ForeignMethodReply, ForeignCallError>>
        + Send
        + Sync
        + 'static,
    ) -> std::result::Result<(), MethodRegistrationError> {
        if self.closing.is_cancelled() {
            return Err(MethodRegistrationError::Closed {
                message: "Management methods are closed".into(),
            });
        }
        self.table
            .register_foreign(ctx, &namespace, declarations, Arc::new(call))
    }

    pub async fn cancelled(&self, call_id: String) -> bool {
        self.table.cancelled(&call_id).await
    }

    pub fn progress(&self, call_id: String, data: Value) {
        self.table.progress(&call_id, data);
    }

    pub fn holds(&self, name: &str) -> bool {
        self.table.holds(name)
    }

    pub fn listed(&self) -> Vec<MethodListed> {
        self.table.listed_summary()
    }
}

pub struct SessionMethodsPlugin {
    table: Key<SessionMethods>,
    reserved: Option<Key<ReservedMethods>>,
}
impl SessionMethodsPlugin {
    pub fn part(names: &Names<'_>) -> Result<Box<dyn DynPlugin>, Error> {
        Ok(Box::new(Self {
            table: names.key()?,
            reserved: names
                .registered::<ReservedMethods>()
                .then(|| names.key::<ReservedMethods>())
                .transpose()?,
        }))
    }
}
impl DynPlugin for SessionMethodsPlugin {
    fn name(&self) -> &str {
        "SessionMethods"
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.reserved.iter().map(Key::erase).collect()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let check: Check = match &self.reserved {
                Some(reserved) => {
                    let reserved = ctx.require_at(reserved)?;
                    Arc::new(move |namespace, declarations| {
                        reserved
                            .check(ReservedMethodsRequest {
                                namespace: namespace.to_owned(),
                                declarations: declarations
                                    .iter()
                                    .map(|decl| ReservedMethod {
                                        name: decl.name.clone(),
                                        mutating: decl.mutating,
                                        notifications: decl.notifications.clone(),
                                    })
                                    .collect(),
                            })
                            .map_err(|error| MethodRegistrationError::Reserved {
                                message: error.to_string(),
                            })
                    })
                }
                None => Arc::new(|_, _| Ok(())),
            };
            let table = Arc::new(MethodTable::new(check));
            ctx.provide_at(
                self.table.clone(),
                Arc::new(SessionMethods {
                    table,
                    closing: ctx.cancellation_token(),
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Channel {
        id: &'static str,
        tag: &'static str,
        writes: Arc<Mutex<Vec<String>>>,
    }
    impl CallerConnection for Channel {
        fn id(&self) -> &str {
            self.id
        }
        fn notify(
            &self,
            method: &str,
            _: serde_json::Map<String, Value>,
        ) -> Result<(), NotifyError> {
            self.writes
                .lock()
                .unwrap()
                .push(format!("{}:{method}", self.tag));
            Ok(())
        }
        fn closed(&self) -> BoxFuture<'static, ()> {
            Box::pin(std::future::pending())
        }
        fn is_closed(&self) -> bool {
            false
        }
    }
    fn channel(
        id: &'static str,
        tag: &'static str,
        writes: &Arc<Mutex<Vec<String>>>,
    ) -> Arc<dyn CallerConnection> {
        Arc::new(Channel {
            id,
            tag,
            writes: writes.clone(),
        })
    }
    fn provider(
        ctx: &Ctx,
        namespace: &str,
        method: &str,
        notification: &str,
    ) -> Arc<MethodProvider> {
        let mut declaration = MethodDecl::new(method, false, Interruption::Drain);
        declaration.notifications = vec![notification.to_owned()];
        MethodProvider::new(
            ctx,
            namespace,
            vec![declaration],
            Arc::new(|_, _, _| Box::pin(async { Ok(serde_json::json!({})) })),
            true,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn the_index_forgets_finished_calls_closed_connections_and_unloaded_rows() {
        let first = Ctx::root().unwrap();
        let second = Ctx::root().unwrap();
        let first_provider = provider(&first, "notes", "notes.read", "notes.changed");
        let second_provider = provider(&second, "notes", "notes.read", "notes.changed");
        let callers = Arc::new(Callers::default());
        let writes = Arc::new(Mutex::new(Vec::new()));
        let sink = channel("first", "held", &writes);
        let registration = callers.record(
            first.instance(),
            &sink,
            channel("first", "direct", &writes),
            "call-1",
            &first_provider,
            &CancellationToken::new(),
        );
        assert_eq!(callers.count(), 1);
        callers
            .notify(
                first.instance(),
                "first",
                "call-1",
                "notes.changed",
                Default::default(),
            )
            .unwrap();
        callers
            .notify(
                first.instance(),
                "first",
                "finished",
                "notes.changed",
                Default::default(),
            )
            .unwrap();
        assert_eq!(
            *writes.lock().unwrap(),
            ["held:notes.changed", "direct:notes.changed"]
        );
        assert_eq!(
            callers.notify(
                first.instance(),
                "absent",
                "call-1",
                "notes.changed",
                Default::default()
            ),
            Err(NotifyError::Gone)
        );
        assert_eq!(
            callers.notify(
                first.instance(),
                "first",
                "call-1",
                "notes.other",
                Default::default()
            ),
            Err(NotifyError::Undeclared)
        );
        registration.finish();
        callers
            .notify(
                first.instance(),
                "first",
                "call-1",
                "notes.changed",
                Default::default(),
            )
            .unwrap();
        assert_eq!(
            writes.lock().unwrap().last().unwrap(),
            "direct:notes.changed"
        );
        let other = channel("second", "held", &writes);
        callers.record(
            second.instance(),
            &other,
            channel("second", "direct", &writes),
            "call-2",
            &second_provider,
            &CancellationToken::new(),
        );
        assert_eq!(callers.count(), 2);
        callers.close_connection("first");
        assert_eq!(callers.count(), 1);
        assert_eq!(
            callers.notify(
                first.instance(),
                "first",
                "call-1",
                "notes.changed",
                Default::default()
            ),
            Err(NotifyError::Gone)
        );
        assert_eq!(
            callers.notify(
                first.instance(),
                "first",
                "call-1",
                "notes.other",
                Default::default()
            ),
            Err(NotifyError::Undeclared)
        );
        callers.forget_instance(second.instance());
        assert_eq!(callers.count(), 0);
        assert_eq!(
            callers.notify(
                second.instance(),
                "second",
                "call-2",
                "notes.other",
                Default::default()
            ),
            Err(NotifyError::Gone)
        );
        first.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_call_recorded_after_its_connection_closed_leaves_no_entry() {
        let root = Ctx::root().unwrap();
        let generation = provider(&root, "notes", "notes.read", "notes.changed");
        let callers = Arc::new(Callers::default());
        let writes = Arc::new(Mutex::new(Vec::new()));
        let closed = CancellationToken::new();
        closed.cancel();
        callers.record(
            root.instance(),
            &channel("first", "held", &writes),
            channel("first", "direct", &writes),
            "call-1",
            &generation,
            &closed,
        );
        assert_eq!(callers.count(), 0);
        assert_eq!(
            callers.notify(
                root.instance(),
                "first",
                "call-1",
                "notes.other",
                Default::default()
            ),
            Err(NotifyError::Undeclared)
        );
        assert!(writes.lock().unwrap().is_empty());
        root.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_row_with_multiple_namespaces_retains_all_declared_notifications() {
        let root = Ctx::root().unwrap();
        let alpha = provider(&root, "alpha", "alpha.read", "alpha.changed");
        let beta = provider(&root, "beta", "beta.read", "beta.changed");
        let callers = Arc::new(Callers::default());
        let writes = Arc::new(Mutex::new(Vec::new()));
        let sink = channel("conn", "held", &writes);
        let direct = channel("conn", "direct", &writes);
        let open = CancellationToken::new();
        let _first = callers.record(
            root.instance(),
            &sink,
            direct.clone(),
            "call-1",
            &alpha,
            &open,
        );
        let _second = callers.record(root.instance(), &sink, direct, "call-2", &beta, &open);
        callers
            .notify(
                root.instance(),
                "conn",
                "call-1",
                "alpha.changed",
                Default::default(),
            )
            .unwrap();
        callers
            .notify(
                root.instance(),
                "conn",
                "call-2",
                "beta.changed",
                Default::default(),
            )
            .unwrap();
        assert_eq!(
            callers.notify(
                root.instance(),
                "conn",
                "call-1",
                "alpha.other",
                Default::default()
            ),
            Err(NotifyError::Undeclared)
        );
        assert_eq!(
            *writes.lock().unwrap(),
            ["held:alpha.changed", "held:beta.changed"]
        );
        root.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn caller_notify_stays_open_for_later_unload_effects_until_provider_teardown() {
        let root = Ctx::root().unwrap();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::new(Mutex::new(None::<Caller>));
        let capture = captured.clone();
        let provider_cell = Arc::new(Mutex::new(None::<Arc<MethodProvider>>));
        let provider_out = provider_cell.clone();
        let accept_in_effect = Arc::new(Mutex::new(None::<Result<(), String>>));
        let accept_out = accept_in_effect.clone();

        struct ResetPlugin {
            capture: Arc<Mutex<Option<Caller>>>,
            provider_out: Arc<Mutex<Option<Arc<MethodProvider>>>>,
            accept_out: Arc<Mutex<Option<Result<(), String>>>>,
        }
        impl rutis::Plugin for ResetPlugin {
            type Deps = ();
            fn name(&self) -> &str {
                "reset-notify-test"
            }
            async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
                let capture = self.capture.clone();
                let provider = MethodProvider::new(
                    ctx,
                    "notes",
                    vec![MethodDecl {
                        name: "notes.subscribe".into(),
                        mutating: false,
                        interruption: Interruption::Drain,
                        progress: false,
                        notifications: vec!["notes.changed".into()],
                    }],
                    Arc::new(move |call, _, _| {
                        *capture.lock().unwrap() = call.origin.caller;
                        Box::pin(async { Ok(serde_json::json!({})) })
                    }),
                    false,
                )?;
                *self.provider_out.lock().unwrap() = Some(provider.clone());
                let capture = self.capture.clone();
                let accept_out = self.accept_out.clone();
                ctx.effect(move || async move {
                    let probe = provider
                        .accept(
                            "notes.subscribe".into(),
                            serde_json::json!({}),
                            None,
                            CancellationToken::new(),
                            |_| {},
                        )
                        .map(|_| ())
                        .map_err(|error| error.code.to_string());
                    *accept_out.lock().unwrap() = Some(probe);
                    let caller = capture.lock().unwrap().clone().expect("captured caller");
                    caller
                        .notify("notes.changed", Default::default())
                        .expect("later unload effect delivers reset notification");
                    Ok(())
                })?;
                Ok(())
            }
        }

        let view = root.plugin(ResetPlugin {
            capture,
            provider_out,
            accept_out,
        });
        (&view).await.unwrap();
        let provider = provider_cell.lock().unwrap().take().unwrap();
        let callers = Arc::new(Callers::default());
        let site = CallSite {
            connection: channel("conn", "direct", &writes),
            direct: channel("conn", "direct", &writes),
            callers,
            closed: CancellationToken::new(),
        };
        let accepted = provider
            .accept(
                "notes.subscribe".into(),
                serde_json::json!({}),
                Some(site),
                CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        accepted.reply.await.unwrap().unwrap();
        let caller = captured.lock().unwrap().clone().expect("caller captured");

        view.shutdown().await.unwrap();

        assert_eq!(
            *writes.lock().unwrap(),
            ["direct:notes.changed"],
            "reset notification sent during later effect before MethodProvider teardown"
        );
        assert!(
            accept_in_effect
                .lock()
                .unwrap()
                .as_ref()
                .expect("accept probed")
                .is_err(),
            "new calls are already rejected during unload"
        );
        assert_eq!(
            caller.notify("notes.changed", Default::default()),
            Err(NotifyError::Gone),
            "post-teardown notifications return Gone"
        );
        root.shutdown().await.unwrap();
    }
}
