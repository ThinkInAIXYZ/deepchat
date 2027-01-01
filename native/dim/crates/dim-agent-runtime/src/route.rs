use crate::*;
use rutis::Ctx;
use rutis::host::CtxHost;
use rutis_bridge::session::{
    Error as BridgeError, HostDispatch, Value as BridgeValue, decode_value, host_key_in, settle,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Weak};

pub type Routed<T> = std::result::Result<T, RouteError>;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
pub enum RouteError {
    #[error("no live Session {0}")]
    NoSession(String),
    #[error("Session {0} is closing")]
    SessionClosing(String),
    #[error("Agents is reloading: {0}")]
    SessionReloading(String),
    #[error("Session {session} is unavailable: {reason}")]
    SessionUnavailable { session: String, reason: String },
    #[error("no line {line} in Session {session}")]
    NoLine { session: String, line: String },
    #[error("line {line} of Session {session} has ended")]
    LineEnded { session: String, line: String },
    #[error("{service} is not provided there")]
    NoService { service: String },
    #[error("{service} is not a routable data face")]
    NotDataFace { service: String },
    #[error("{service}.{method} is not a routable operation")]
    MethodNotRoutable { service: String, method: String },
    #[error("{service} is not a {group} service")]
    WrongScope { service: String, group: String },
    #[error("{message}")]
    Owner {
        name: String,
        code: Option<String>,
        message: String,
        data: Option<Box<serde_json::Value>>,
        reloading: bool,
    },
}

impl RouteError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoSession(_) => "no_session",
            Self::SessionClosing(_) => "session_closing",
            Self::SessionReloading(_) => "session_reloading",
            Self::SessionUnavailable { .. } => "session_unavailable",
            Self::NoLine { .. } => "no_line",
            Self::LineEnded { .. } => "line_ended",
            Self::NoService { .. } => "no_service",
            Self::NotDataFace { .. } => "not_data_face",
            Self::MethodNotRoutable { .. } => "method_not_routable",
            Self::WrongScope { .. } => "wrong_scope",
            Self::Owner { .. } => "owner",
        }
    }
}

pub fn line_owner<T: ?Sized + Send + Sync + 'static>(
    scope: &SessionScope,
    line_id: &str,
) -> Routed<Arc<T>> {
    let line = scope.line_context(line_id)?;
    line.public::<T>().map_err(owner)
}

impl From<RouteError> for crate::AgentError {
    fn from(error: RouteError) -> Self {
        match error {
            RouteError::LineEnded { line, .. } => crate::AgentError::BranchEnded(line),
            RouteError::NoLine { line, .. } => crate::AgentError::UnknownBranch(line),
            RouteError::NoSession(session) | RouteError::SessionClosing(session) => {
                crate::AgentError::Closed(session)
            }
            RouteError::SessionReloading(reason) => crate::AgentError::Reloading(reason),
            RouteError::SessionUnavailable { session, reason } => {
                crate::AgentError::Closed(format!("{session} is unavailable: {reason}"))
            }
            RouteError::Owner {
                name,
                code: Some(code),
                message,
                ..
            } => match code.as_str() {
                "InvalidInput" | "invalid_input" => crate::AgentError::InvalidInput(message),
                "Closed" | "closed" => crate::AgentError::Closed(message),
                "UnknownBranch" => crate::AgentError::UnknownBranch(message),
                "BranchEnded" => crate::AgentError::BranchEnded(message),
                "InputBlocked" => crate::AgentError::InputBlocked(message),
                "PublicationUnknown" => crate::AgentError::PublicationUnknown(message),
                "StorageBusy" | "storage_busy" => crate::AgentError::StorageBusy(message),
                "Cancelled" | "cancelled" => crate::AgentError::Cancelled(message),
                "Reloading" | "reloading" => crate::AgentError::Reloading(message),
                "AmbiguousSubmission" => crate::AgentError::AmbiguousSubmission(message),
                _ => crate::AgentError::fault(name, message),
            },
            RouteError::Owner { name, message, .. } => crate::AgentError::fault(name, message),
            error @ (RouteError::NoService { .. }
            | RouteError::NotDataFace { .. }
            | RouteError::MethodNotRoutable { .. }
            | RouteError::WrongScope { .. }) => {
                crate::AgentError::fault("route", error.to_string())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LineCall {
    pub line_id: String,
    pub service: String,
    pub method: String,
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
}

impl LineCall {
    pub fn new(
        line_id: impl Into<String>,
        service: impl Into<String>,
        method: impl Into<String>,
        args: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            line_id: line_id.into(),
            service: service.into(),
            method: method.into(),
            args,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCall {
    pub service: String,
    pub method: String,
    #[serde(default)]
    pub args: Vec<serde_json::Value>,
}

impl SessionCall {
    pub fn new(
        service: impl Into<String>,
        method: impl Into<String>,
        args: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            service: service.into(),
            method: method.into(),
            args,
        }
    }
}

const RELOADING: &str = "Reloading";

pub const LIFECYCLE_METHODS: [(&str, &str); 30] = [
    ("agentLoop", "observe"),
    ("approval", "admit"),
    ("approval", "prompt"),
    ("dispatcher", "consume"),
    ("dispatcher", "listen"),
    ("guideEntries", "observe"),
    ("guideEntries", "register"),
    ("hookSources", "read"),
    ("modelProvider", "observe"),
    ("permission", "admitDecision"),
    ("permission", "advise"),
    ("permission", "decide"),
    ("permissionRules", "rules"),
    ("promptSources", "load"),
    ("promptSources", "register"),
    ("questions", "askInteractive"),
    ("sessionGrants", "read"),
    ("timelineStore", "commits"),
    ("timelineTree", "create"),
    ("timelineTree", "resolveExisting"),
    ("toolHost", "execute"),
    ("toolHost", "resolveWrite"),
    ("toolRegistry", "adopt"),
    ("toolRegistry", "claim"),
    ("toolRegistry", "register"),
    ("toolRegistry", "resolveWrite"),
    ("toolRegistry", "run"),
    ("toolSourcesView", "observe"),
    ("uiResources", "publishFile"),
    ("uiResources", "withdraw"),
];

const NOT_CALLABLE: [&str; 1] = ["sessionScope"];

const LIFECYCLE_SERVICES: [&str; 2] = ["sessionLifecycle", "branchLifecycle"];

const REGISTRATION_POINTS: [&str; 2] = ["sessionMethods", "submitChecks"];

pub struct SessionScope {
    session: Weak<crate::assembly::SessionAssembly>,
    session_id: String,
    instance: rutis::host::InstanceId,
}

impl Drop for SessionScope {
    fn drop(&mut self) {
        crate::scope::unregister_session_scope(self.instance);
    }
}

pub fn line_selection(scope: &SessionScope, line_id: &str) -> LineSelection {
    let Some(session) = scope.session.upgrade() else {
        return LineSelection::Closing;
    };
    if session.loaded().is_err() {
        return LineSelection::Closing;
    }
    if session.closing.is_cancelled() {
        return LineSelection::Closing;
    }
    match session.line(line_id) {
        Some(_) => LineSelection::Live,
        None => match session.published_result(line_id) {
            Ok(_) | Err(crate::AgentError::BranchEnded(_)) => LineSelection::Ended,
            Err(_) => LineSelection::Absent,
        },
    }
}

impl SessionScope {
    pub(crate) fn new(
        session: &Arc<crate::assembly::SessionAssembly>,
        instance: rutis::host::InstanceId,
    ) -> Self {
        Self {
            session: Arc::downgrade(session),
            session_id: session.id.clone(),
            instance,
        }
    }

    fn live(&self) -> Routed<Arc<crate::assembly::SessionAssembly>> {
        let closing = || RouteError::SessionClosing(self.session_id.clone());
        let session = self.session.upgrade().ok_or_else(closing)?;
        if session.closing.is_cancelled() {
            return Err(closing());
        }
        Ok(session)
    }

    fn held_line(&self, line_id: &str) -> Routed<Arc<BranchRuntime>> {
        let session = self
            .session
            .upgrade()
            .ok_or_else(|| RouteError::SessionClosing(self.session_id.clone()))?;
        if session.loaded().is_err() {
            return Err(RouteError::SessionClosing(self.session_id.clone()));
        }
        session
            .published_result(line_id)
            .map_err(|error| unselectable(&self.session_id, line_id, error))
    }

    fn line_context(&self, line_id: &str) -> Routed<Arc<BranchRuntime>> {
        let session = self.live()?;
        let line = session.line(line_id);
        match self.live() {
            Ok(_) => {}
            Err(closing) => return Err(closing),
        }
        line.map(Ok).unwrap_or_else(|| {
            Err(match session.published_result(line_id) {
                Ok(_) => RouteError::LineEnded {
                    session: self.session_id.clone(),
                    line: line_id.to_owned(),
                },
                Err(error) => unselectable(&self.session_id, line_id, error),
            })
        })
    }
}

fn unselectable(session_id: &str, line: &str, error: crate::AgentError) -> RouteError {
    match error {
        crate::AgentError::BranchEnded(_) => RouteError::LineEnded {
            session: session_id.to_owned(),
            line: line.to_owned(),
        },
        _ => RouteError::NoLine {
            session: session_id.to_owned(),
            line: line.to_owned(),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSelection {
    Live,
    Ended,
    Absent,
    Closing,
}

/// ```compile_fail
/// use dim_agent_runtime::Session;
/// fn read(session: &Session) {
///     let _ = session.routed();
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{routed_scope, Session};
/// fn read(session: &Session) {
///     let _ = routed_scope(session);
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::RoutedSession;
/// fn build() {
///     let _ = RoutedSession::new(todo!(), todo!());
/// }
/// ```
#[derive(Clone)]
pub struct RoutedSession {
    session: Session,
    scope: Arc<SessionScope>,
}

impl RoutedSession {
    pub(crate) fn new(session: Session, scope: Arc<SessionScope>) -> Self {
        Self { session, scope }
    }
    pub fn selection(&self, line_id: &str) -> LineSelection {
        line_selection(&self.scope, line_id)
    }
    pub fn session(&self) -> &Session {
        &self.session
    }
    pub fn scope(&self) -> &Arc<SessionScope> {
        &self.scope
    }
    pub fn line(&self, line_id: &str) -> Routed<Line> {
        self.scope.held_line(line_id).map(Line)
    }
}

#[derive(Clone)]
pub struct Line(Arc<crate::BranchRuntime>);

impl Line {
    pub(crate) fn of(branch: Arc<crate::BranchRuntime>) -> Self {
        Self(branch)
    }
    pub fn get<S: Clone + Send + Sync + 'static>(&self) -> Option<S> {
        self.0.state_cell::<S>().map(|cell| cell.get())
    }
    pub fn on<S: Clone + Send + Sync + 'static>(&self) -> Option<tokio::sync::watch::Receiver<S>> {
        self.0.state_cell::<S>().map(|cell| cell.subscribe())
    }
    pub fn service<T: ?Sized + crate::PublicService>(&self) -> crate::Result<Arc<T>> {
        self.0.public::<T>()
    }
    pub fn context(&self) -> crate::TimelineContext {
        self.0.face()
    }
    pub fn id(&self) -> &str {
        self.0.id()
    }
    #[cfg(feature = "testing")]
    pub fn close(&self) -> BoxFuture<'static, crate::Result<()>> {
        self.0.close()
    }
    pub fn sequence(&self) -> u64 {
        self.0.timeline().sequence()
    }
    pub async fn query(
        &self,
        query: crate::TimelineQuery,
    ) -> crate::Result<crate::TimelineQueryReply> {
        self.0.timeline().query(query).await
    }
    pub async fn wait_turn_stopped(&self, turn_id: &str, interrupt: u64) -> crate::Result<u64> {
        self.0.await_settled(interrupt, Some(turn_id)).await
    }
    pub async fn batch_end(&self, sequence: u64) -> crate::Result<()> {
        self.0.timeline().batch_end(sequence).await
    }
    #[cfg(feature = "testing")]
    pub(crate) fn dispatch_watch(
        &self,
    ) -> tokio::sync::watch::Receiver<crate::core::DispatchState> {
        self.0.dispatch_watch()
    }
    pub fn timeline(&self) -> &Timeline {
        self.0.timeline()
    }
    pub fn is_closing(&self) -> bool {
        self.0.is_closing()
    }
    pub fn ended(&self) -> bool {
        self.0.ended()
    }
    pub fn append_if_active(&self, kind: dim_agent_types::EventKind) -> crate::Result<Option<u64>> {
        match self
            .timeline()
            .append_batch_registered(vec![kind.into()], |_| self.0.admit_input())
        {
            Ok(events) => Ok(Some(events[0].sequence)),
            Err(AgentError::BranchEnded(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
    pub fn watch(&self) -> tokio::sync::watch::Receiver<()> {
        self.0.watch()
    }
    pub fn dispatch(&self) -> crate::core::DispatchSnapshot {
        self.0.dispatch()
    }
    pub async fn reached(&self, sequence: u64) -> std::result::Result<(), crate::SessionFault> {
        self.0.reached(sequence).await
    }
    pub fn publication(&self) -> Publication {
        Publication(self.0.timeline().clone())
    }
    pub fn diagnostics(&self) -> rutis::host::diagnostics::RuntimeDiagnostics {
        self.0.diagnostics()
    }
}

#[rutis::service]
impl SessionScope {
    pub fn session_id(&self) -> String {
        self.session_id.clone()
    }
    pub fn phase(&self) -> crate::SessionPhase {
        self.session
            .upgrade()
            .map_or(crate::SessionPhase::Closed, |session| {
                session.activity.phase()
            })
    }

    pub fn report_fault(&self, fault: crate::SessionFault) {
        if let Some(session) = self.session.upgrade() {
            session.activity.faults().report(fault.into());
        }
    }

    pub fn failure(&self) -> Option<crate::SessionFault> {
        self.session
            .upgrade()
            .and_then(|session| session.activity.faults().failure())
            .map(crate::SessionFault::from)
    }

    pub async fn keep<F>(
        &self,
        caller: &Ctx,
        work: F,
    ) -> std::result::Result<serde_json::Value, crate::AgentError>
    where
        F: FnOnce()
            -> BoxFuture<'static, std::result::Result<serde_json::Value, crate::AgentError>>,
    {
        let session = self
            .session
            .upgrade()
            .ok_or_else(|| crate::AgentError::Closed(self.session_id.clone()))?;
        let hold = session
            .activity
            .take_hold()
            .ok_or_else(|| crate::AgentError::Closed(self.session_id.clone()))?;
        let caller_cancel = caller.cancellation_token();
        if caller_cancel.is_cancelled() {
            drop(hold);
            return Err(crate::AgentError::Cancelled("caller row unloaded".into()));
        }
        let outcome = tokio::select! {
            biased;
            _ = caller_cancel.cancelled() => {
                Err(crate::AgentError::Cancelled("caller row unloaded".into()))
            }
            result = work() => result,
        };
        drop(hold);
        outcome
    }
    pub fn describe(&self) -> Routed<crate::config::SessionDescription> {
        let session = self
            .session
            .upgrade()
            .ok_or_else(|| RouteError::SessionClosing(self.session_id.clone()))?;
        Ok(crate::config::SessionDescription {
            session_id: session.id.clone(),
            restored: session.restored,
            config: session.config.clone(),
            agent: session.assembly.config.clone(),
        })
    }

    pub async fn call(&self, call: SessionCall) -> Routed<Option<serde_json::Value>> {
        let session = self.live()?;
        let (catalog, faces) = session.reach();
        face(catalog, faces, &call.service, &call.method, SESSION_GROUP)?;
        let loaded = session.loaded().map_err(|error| {
            if session.closing.is_cancelled() {
                RouteError::SessionClosing(self.session_id.clone())
            } else {
                owner(error)
            }
        })?;
        call_face(
            &loaded.ctx,
            loaded.scope.instance,
            &call.service,
            &call.method,
            &call.args,
        )
        .await
    }

    pub async fn line_call(&self, call: LineCall) -> Routed<Option<serde_json::Value>> {
        let line = self.line_context(&call.line_id)?;
        face(
            line.catalog(),
            line.faces(),
            &call.service,
            &call.method,
            BRANCH_GROUP,
        )?;
        call_face(
            line.ctx(),
            line.scope_instance(),
            &call.service,
            &call.method,
            &call.args,
        )
        .await
    }
}

pub fn resolves(
    catalog: &names::ServiceCatalog,
    faces: &Faces,
    service: &str,
    group: &str,
) -> bool {
    face(catalog, faces, service, "", group).is_ok()
}

pub(crate) fn face(
    catalog: &names::ServiceCatalog,
    faces: &Faces,
    service: &str,
    method: &str,
    group: &str,
) -> Routed<()> {
    if LIFECYCLE_METHODS
        .iter()
        .any(|(refused_service, refused_method)| {
            *refused_service == service && *refused_method == method
        })
    {
        return Err(RouteError::MethodNotRoutable {
            service: service.into(),
            method: method.into(),
        });
    }
    if !catalog.is_shared(service) {
        return Err(RouteError::NotDataFace {
            service: service.into(),
        });
    }
    if REGISTRATION_POINTS.contains(&service)
        || LIFECYCLE_SERVICES.contains(&service)
        || (group == SESSION_GROUP && NOT_CALLABLE.contains(&service))
        || faces.reason(service).is_some()
    {
        return Err(RouteError::NotDataFace {
            service: service.into(),
        });
    }
    names::named_in_group(catalog, service, group).map_err(|_| RouteError::WrongScope {
        service: service.into(),
        group: group.into(),
    })
}

pub(crate) async fn call_face(
    ctx: &Ctx,
    instance: rutis::host::InstanceId,
    service: &str,
    method: &str,
    args: &[serde_json::Value],
) -> Routed<Option<serde_json::Value>> {
    let dispatch = ctx
        .get_at::<dyn HostDispatch>(&host_key_in(service, instance))
        .ok_or_else(|| RouteError::NoService {
            service: service.into(),
        })?;
    let args = BridgeValue::List(
        args.iter()
            .map(|arg| BridgeValue::Data(arg.clone()))
            .collect(),
    );
    let reply = dispatch.invoke(method, args).map_err(owner)?;
    let value = settle(reply).await.map_err(owner)?;
    reply_value(value)
}

pub(crate) fn read_face(
    ctx: &Ctx,
    instance: rutis::host::InstanceId,
    service: &str,
    method: &str,
    args: Vec<serde_json::Value>,
) -> std::result::Result<Option<serde_json::Value>, crate::AgentError> {
    let dispatch = ctx
        .get_at::<dyn HostDispatch>(&host_key_in(service, instance))
        .ok_or_else(|| crate::AgentError::Reloading(service.into()))?;
    let value = dispatch
        .invoke(
            method,
            BridgeValue::List(args.into_iter().map(BridgeValue::Data).collect()),
        )
        .map_err(|error| match error.code() {
            Some(rutis_bridge::session::code::UNAVAILABLE) => {
                crate::AgentError::Reloading(service.into())
            }
            _ => crate::AgentError::fault(service, error.to_string()),
        })?;
    match value {
        BridgeValue::Undefined => Ok(None),
        value => decode_value::<serde_json::Value>(value)
            .map(Some)
            .map_err(|error| crate::AgentError::fault(service, error.to_string())),
    }
}

pub(crate) fn observe_loop(
    ctx: &Ctx,
    instance: rutis::host::InstanceId,
    cancel: tokio_util::sync::CancellationToken,
    tx: tokio::sync::watch::Sender<Option<crate::LoopSnapshot>>,
) -> Option<rutis::host::BoxFuture<'static, ()>> {
    let dispatch = ctx.get_at::<dyn HostDispatch>(&host_key_in("agentLoop", instance))?;
    let listener = BridgeValue::callback(move |args| {
        if let Ok(mut list) = args.list()
            && let Some(first) = list.drain(..).next()
            && let Ok(snapshot) = decode_value::<crate::LoopSnapshot>(first)
        {
            tx.send_if_modified(|current| {
                if current.as_ref() != Some(&snapshot) {
                    *current = Some(snapshot);
                    true
                } else {
                    false
                }
            });
        }
        Ok(BridgeValue::Undefined)
    });
    let cancelled = BridgeValue::callback(move |_| {
        let cancel = cancel.clone();
        Ok(BridgeValue::future(async move {
            cancel.cancelled().await;
            Ok(BridgeValue::Undefined)
        }))
    });
    let reply = dispatch
        .invoke("observe", BridgeValue::List(vec![listener, cancelled]))
        .ok()?;
    Some(Box::pin(async move {
        let _ = settle(reply).await;
    }))
}

fn reply_value(value: BridgeValue) -> Routed<Option<serde_json::Value>> {
    if matches!(value, BridgeValue::Undefined) {
        return Ok(None);
    }
    decode_value::<serde_json::Value>(value)
        .map(Some)
        .map_err(owner)
}

pub(crate) fn owner(error: impl Into<Failure>) -> RouteError {
    let failure = error.into();
    RouteError::Owner {
        name: failure.name,
        code: failure.code,
        message: failure.message,
        data: failure.data,
        reloading: failure.reloading,
    }
}

pub(crate) struct Failure {
    name: String,
    code: Option<String>,
    message: String,
    data: Option<Box<serde_json::Value>>,
    reloading: bool,
}

impl From<AgentError> for Failure {
    fn from(error: AgentError) -> Self {
        Self {
            name: "AgentError".into(),
            code: Some(agent_code(&error).to_owned()),
            reloading: matches!(error, AgentError::Reloading(_)),
            message: error.to_string(),
            data: None,
        }
    }
}

fn agent_code(error: &AgentError) -> &'static str {
    match error {
        AgentError::InvalidInput(_) => "InvalidInput",
        AgentError::InUse(_) => "InUse",
        AgentError::Closed(_) => "Closed",
        AgentError::UnknownBranch(_) => "UnknownBranch",
        AgentError::BranchEnded(_) => "BranchEnded",
        AgentError::InputBlocked(_) => "InputBlocked",
        AgentError::BranchRefused { .. } => "BranchRefused",
        AgentError::Storage(_) => "Storage",
        AgentError::StorageBusy(_) => "StorageBusy",
        AgentError::PublicationUnknown(_) => "PublicationUnknown",
        AgentError::Build(_) => "Build",
        AgentError::Cancelled(_) => "Cancelled",
        AgentError::Reloading(_) => "Reloading",
        AgentError::AmbiguousSubmission(_) => "AmbiguousSubmission",
        AgentError::PartialSubmission(_) => "PartialSubmission",
        AgentError::Fault { .. } => "Fault",
        AgentError::Framework { .. } => "Framework",
        AgentError::Multiple(_) => "Multiple",
    }
}

impl From<BridgeError> for Failure {
    fn from(error: BridgeError) -> Self {
        match error {
            error @ (BridgeError::Remote { .. } | BridgeError::Binding { .. }) => {
                let reloading = matches!(error.code(), Some(RELOADING | "reloading"));
                let code = error.code().map(str::to_owned);
                let data = error.data().map(Box::new);
                let name = match &error {
                    BridgeError::Remote { name, .. } => name.clone(),
                    BridgeError::Binding { code, .. } => code.unwrap_or("BindingError").into(),
                    other => other.to_string(),
                };
                match error {
                    BridgeError::Remote { message, .. } | BridgeError::Binding { message, .. } => {
                        Self {
                            code,
                            reloading,
                            data,
                            name,
                            message,
                        }
                    }
                    other => Self {
                        code,
                        reloading,
                        data,
                        name,
                        message: other.to_string(),
                    },
                }
            }
            other => Self {
                name: "BridgeError".into(),
                code: None,
                message: other.to_string(),
                data: None,
                reloading: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_void_reply_is_undefined_and_a_null_reply_is_a_value() {
        assert_eq!(reply_value(BridgeValue::Undefined).unwrap(), None);
        assert_eq!(
            reply_value(serde_json::Value::Null.into()).unwrap(),
            Some(serde_json::Value::Null)
        );
    }

    #[test]
    fn an_owner_failure_keeps_its_code() {
        let remote = |code: &str| BridgeError::Remote {
            name: "AgentError".into(),
            message: format!("{code}: absent"),
            graph: Some(serde_json::json!({
                "root": {"type": "reference", "value": 0},
                "nodes": [{"type": "error", "name": "AgentError", "code": code, "message": "absent"}],
            })),
        };
        let routed = owner(remote("UnknownBranch"));
        let RouteError::Owner {
            code, reloading, ..
        } = &routed
        else {
            panic!("the owner's failure crosses as Owner: {routed:?}");
        };
        assert_eq!(code.as_deref(), Some("UnknownBranch"), "{routed:?}");
        assert!(!reloading, "{routed:?}");
        assert_eq!(
            agent_code(&AgentError::UnknownBranch("absent".into())),
            "UnknownBranch"
        );
    }

    #[test]
    fn an_owner_failure_is_retryable_only_when_its_code_says_reloading() {
        let reloading = owner(AgentError::Reloading("timeline".into()));
        assert!(
            matches!(
                reloading,
                RouteError::Owner {
                    reloading: true,
                    ..
                }
            ),
            "{reloading:?}"
        );
        let permanent = owner(BridgeError::Binding {
            code: Some("not_reloadable"),
            message: "a permanent failure whose name mentions reload".into(),
            data: None,
        });
        assert!(
            matches!(
                permanent,
                RouteError::Owner {
                    reloading: false,
                    ..
                }
            ),
            "{permanent:?}"
        );
        let remote = |code: &str, message: &str| BridgeError::Remote {
            name: "AgentError".into(),
            message: message.into(),
            graph: Some(serde_json::json!({
                "root": {"type": "reference", "value": 0},
                "nodes": [{"type": "error", "name": "AgentError", "code": code, "message": message}],
            })),
        };
        let reloading = owner(remote(RELOADING, "timeline is reloading"));
        assert!(
            matches!(
                reloading,
                RouteError::Owner {
                    reloading: true,
                    ..
                }
            ),
            "{reloading:?}"
        );
        let snake_reloading = owner(remote("reloading", "loop is reloading"));
        assert!(
            matches!(
                snake_reloading,
                RouteError::Owner {
                    reloading: true,
                    ..
                }
            ),
            "{snake_reloading:?}"
        );
        assert!(matches!(
            AgentError::from(snake_reloading),
            AgentError::Reloading(_)
        ));
        assert!(matches!(
            AgentError::from(owner(remote("closed", "branch is closed"))),
            AgentError::Closed(_)
        ));
        assert!(matches!(
            AgentError::from(owner(remote("invalid_input", "duplicate target"))),
            AgentError::InvalidInput(_)
        ));
        assert!(matches!(
            AgentError::from(owner(remote("cancelled", "cancelled"))),
            AgentError::Cancelled(_)
        ));
        assert!(matches!(
            AgentError::from(owner(remote("storage_busy", "busy"))),
            AgentError::StorageBusy(_)
        ));
        let permanent = owner(remote(
            "not_reloadable",
            "a permanent failure whose name mentions reload",
        ));
        assert!(
            matches!(
                permanent,
                RouteError::Owner {
                    reloading: false,
                    ..
                }
            ),
            "{permanent:?}"
        );
    }
}
