use crate::{
    host::session_broadcast::{AttentionSource, SessionBroadcast, SessionBroadcastEvent},
    host::{CancelledFn, call_until_cancelled},
    host_platform::HostPlatform,
    permission::session_grants::{BoundGrantTarget, SessionGrantStore},
    permission::{
        AdmitDecisionRequest, AdmittedTarget, Decision, DecisionError, GrantEligibility,
        Permission, PermissionState, target_changed_reason,
    },
    tool_registry::{McpBindingOwner, live::ToolLive, mcp_names::LegacyAlias},
    workspace_tools::is_human_required_tool,
};
use dim_agent_runtime::{
    AgentError, CAPABILITY_RELOADING, Dispatcher, Names, QueryComparison, QueryFilter,
    QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, StateCell,
    Timeline, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    AgentEvent, ApprovalCallData, ApprovalCancelledData, ApprovalDecision, ApprovalRequestData,
    ApprovalRespondData, ApprovalSource, ApprovalToolMeta, EventDraft, EventKind, McpToolOrigin,
    McpToolOwner, McpToolSource, PendingRequestSummary, PermissionRisk, TimelinePosition,
    grant::{GrantMode, GrantScope, SessionGrant},
};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    num::NonZeroU64,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const CANCELLED: &str = "Tool execution cancelled";
const DENIED_BY_USER: &str = "Tool execution denied by user";

fn denied_by_user_message(reason: Option<&str>) -> String {
    let Some(reason) = reason.map(str::trim).filter(|reason| !reason.is_empty()) else {
        return DENIED_BY_USER.into();
    };
    let end = reason.floor_char_boundary(ApprovalRespondData::MAX_REASON_BYTES);
    let bounded = reason[..end].trim_end();
    if bounded.is_empty() {
        return DENIED_BY_USER.into();
    }
    format!("{DENIED_BY_USER}: {bounded}")
}

const SETTLED_TOOL_META: usize = 64;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdmitRequest {
    pub call: ApprovalCallData,
    pub source: ApprovalSource,
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptRequest {
    pub call: ApprovalCallData,
    pub source: ApprovalSource,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
}

#[derive(Clone)]
pub struct ApprovalToolIdentity {
    meta: ApprovalToolMeta,
    owner: Option<McpBindingOwner>,
    pub grant: Option<SessionGrant>,
}
impl ApprovalToolIdentity {
    pub fn for_reader(&self, recipient: &str) -> ApprovalToolMeta {
        let mut meta = self.meta.clone();
        if let Some(mcp) = meta.mcp.as_mut()
            && mcp.source == McpToolSource::Temporary
        {
            mcp.owner = Some(
                self.owner
                    .as_ref()
                    .map_or(McpToolOwner::Unknown, |owner| owner.resolve(recipient)),
            );
        }
        meta
    }
    pub fn meta(&self) -> &ApprovalToolMeta {
        &self.meta
    }
}

#[derive(Clone, Default)]
pub struct ApprovalToolMetas(BTreeMap<String, ApprovalToolIdentity>);
impl ApprovalToolMetas {
    pub fn get(&self, approval_id: &str) -> Option<&ApprovalToolIdentity> {
        self.0.get(approval_id)
    }
    fn insert(&mut self, approval_id: String, identity: ApprovalToolIdentity) {
        self.0.insert(approval_id, identity);
    }
    fn remove(&mut self, approval_id: &str) {
        self.0.remove(approval_id);
    }
}

impl AdmitRequest {
    pub fn new(call: ApprovalCallData, source: ApprovalSource, risk: Option<&str>) -> Self {
        Self {
            call,
            source,
            risk: risk.map(str::to_owned),
            env: None,
        }
    }

    pub fn with_env(mut self, env: Option<String>) -> Self {
        self.env = env;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdmitError {
    #[error("{reason}")]
    Denied { reason: String },
    #[error("{reason}")]
    Cancelled { reason: String },
    #[error("branch is closed")]
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecideRequest {
    pub approval_id: String,
    pub decision: ApprovalDecision,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_scope: Option<GrantScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl DecideRequest {
    pub fn new(approval_id: impl Into<String>, decision: ApprovalDecision) -> Self {
        Self {
            approval_id: approval_id.into(),
            decision,
            delegated: false,
            grant_scope: None,
            reason: None,
        }
    }

    pub fn delegated(approval_id: impl Into<String>, decision: ApprovalDecision) -> Self {
        Self {
            approval_id: approval_id.into(),
            decision,
            delegated: true,
            grant_scope: None,
            reason: None,
        }
    }

    pub fn with_grant_scope(mut self, scope: GrantScope) -> Self {
        self.grant_scope = Some(scope);
        self
    }

    pub fn with_reason(mut self, reason: Option<String>) -> Self {
        self.reason = reason;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DecideError {
    #[error("Approval is absent or already resolved")]
    Unknown,
    #[error("Approval was cancelled")]
    Cancelled,
    #[error("Approval requires a direct human decision")]
    HumanRequired,
    #[error("{reason}")]
    InvalidGrant { reason: String },
    #[error("{reason}")]
    GrantFailed { reason: String },
    #[error("branch is closed")]
    Closed,
    #[error("{reason}")]
    Invalid { reason: String },
}

impl From<crate::permission::DecisionError> for AdmitError {
    fn from(error: crate::permission::DecisionError) -> Self {
        match error {
            crate::permission::DecisionError::Cancelled { reason } => Self::Cancelled { reason },
            crate::permission::DecisionError::Closed => Self::Closed,
        }
    }
}

struct PendingGrantCommit {
    scope: GrantScope,
    target: BoundGrantTarget,
    reply: oneshot::Sender<Result<(), DecideError>>,
}

struct ApprovalOutcome {
    decision: ApprovalDecision,
    reason: Option<String>,
    grant: Option<PendingGrantCommit>,
}

struct PendingResponse {
    waiter: oneshot::Sender<Result<(), DecideError>>,
    grant_scope: Option<GrantScope>,
}

struct Pending {
    sequence: u64,
    started_at: u64,
    request: ApprovalRequestData,
    human_required: bool,
    grant: GrantEligibility,
    cancel: CancellationToken,
    response: oneshot::Sender<Option<ApprovalOutcome>>,
    responded: bool,
}

#[derive(Default)]
struct Inner {
    closed: bool,
    pending: Vec<Pending>,
    responses: HashMap<String, PendingResponse>,
    settled: VecDeque<String>,
}

pub struct Approval {
    ctx: Ctx,
    session_id: String,
    branch_id: String,
    attention: AttentionSource,
    timeline: Arc<Timeline>,
    dispatcher: Arc<Dispatcher>,
    permission: Arc<Permission>,
    policy: Arc<StateCell<PermissionState>>,
    metas: Arc<StateCell<ApprovalToolMetas>>,
    grants: Option<Key<SessionGrantStore>>,
    platform: Option<Key<HostPlatform>>,
    live: Option<Key<ToolLive>>,
    inner: Mutex<Inner>,
}

impl Approval {
    fn set_tool_live_approval(&self, source: &ApprovalSource, waiting: bool) {
        if let ApprovalSource::Tool {
            request_id,
            call_id,
            ..
        } = source
            && let Some(live) = self.live.as_ref().and_then(|key| self.ctx.get_at(key))
        {
            live.batch_approval(&self.branch_id, request_id, call_id, waiting);
        }
    }
}
pub async fn prompt_with_recheck<F>(
    approval: &Approval,
    request: PromptRequest,
    cancelled: CancelledFn,
    recheck: F,
) -> Result<(), AdmitError>
where
    F: FnOnce() -> Option<String> + Send,
{
    let cancel = CancellationToken::new();
    let _dropped = cancel.clone().drop_guard();
    call_until_cancelled(
        cancelled,
        cancel.clone(),
        approval.prompt_inner(request, &cancel, recheck),
    )
    .await
}

#[rutis::service]
impl Approval {
    pub fn pending(&self) -> Vec<ApprovalRequestData> {
        self.inner
            .lock()
            .unwrap()
            .pending
            .iter()
            .map(|item| item.request.clone())
            .collect()
    }
    pub fn pending_summary(&self) -> PendingRequestSummary {
        let inner = self.inner.lock().unwrap();
        let published = self.timeline.sequence();
        PendingRequestSummary::from_start_times(
            inner
                .pending
                .iter()
                .filter(|request| request.sequence <= published)
                .map(|request| request.started_at),
        )
    }
    fn claimable_pending(
        inner: &Inner,
        approval_id: &str,
    ) -> std::result::Result<usize, DecideError> {
        if inner.closed {
            return Err(DecideError::Closed);
        }
        let Some(index) = inner
            .pending
            .iter()
            .position(|item| item.request.approval_id == approval_id)
        else {
            return Err(DecideError::Unknown);
        };
        if inner.pending[index].cancel.is_cancelled() {
            return Err(DecideError::Cancelled);
        }
        if inner.pending[index].responded {
            return Err(DecideError::Unknown);
        }
        Ok(index)
    }
    pub async fn decide(&self, request: DecideRequest) -> std::result::Result<(), DecideError> {
        let reason = ApprovalRespondData::normalize_reason(request.decision, request.reason)
            .map_err(|reason| DecideError::Invalid {
                reason: reason.into(),
            })?;
        let (waiter, result) = oneshot::channel();
        let id = uuid::Uuid::now_v7().to_string();
        {
            let mut inner = self.inner.lock().unwrap();
            let pending_index = Self::claimable_pending(&inner, &request.approval_id)?;
            {
                let item = &inner.pending[pending_index];
                if item.human_required && request.delegated {
                    return Err(DecideError::HumanRequired);
                }
                if request.grant_scope.is_some() {
                    if request.decision != ApprovalDecision::Allow {
                        return Err(DecideError::InvalidGrant {
                            reason: "grantScope is only valid when decision is allow".into(),
                        });
                    }
                    if request.delegated {
                        return Err(DecideError::HumanRequired);
                    }
                    if let GrantEligibility::Unsupported(reason) = &item.grant {
                        return Err(DecideError::InvalidGrant {
                            reason: (*reason).into(),
                        });
                    }
                    if self
                        .grants
                        .as_ref()
                        .and_then(|key| self.ctx.get_at(key))
                        .is_none()
                    {
                        return Err(DecideError::GrantFailed {
                            reason: "Session grants storage is unavailable".into(),
                        });
                    }
                }
            }
            inner.pending[pending_index].responded = true;
            inner.responses.insert(
                id.clone(),
                PendingResponse {
                    waiter,
                    grant_scope: request.grant_scope,
                },
            );
            let committed = self.timeline.append(
                EventDraft::from(EventKind::ApprovalRespond(ApprovalRespondData {
                    approval_id: request.approval_id,
                    decision: request.decision,
                    reason,
                }))
                .with_id(id.clone()),
            );
            if committed.is_err() {
                inner.responses.remove(&id);
                inner.pending[pending_index].responded = false;
                return Err(DecideError::Closed);
            }
        }
        result.await.unwrap_or(Err(DecideError::Closed))
    }
    pub async fn admit(
        &self,
        request: AdmitRequest,
        cancelled: CancelledFn,
    ) -> Result<(), AdmitError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.admit_inner(request, None, None, None, &cancel),
        )
        .await
        .map(|_| ())
    }

    pub async fn prompt(
        &self,
        request: PromptRequest,
        cancelled: CancelledFn,
    ) -> Result<(), AdmitError> {
        prompt_with_recheck(self, request, cancelled, || None).await
    }

    async fn prompt_inner<F>(
        &self,
        request: PromptRequest,
        cancel: &CancellationToken,
        recheck: F,
    ) -> Result<(), AdmitError>
    where
        F: FnOnce() -> Option<String> + Send,
    {
        if self.inner.lock().unwrap().closed {
            return Err(AdmitError::Closed);
        }
        if cancel.is_cancelled() {
            return Err(AdmitError::Cancelled {
                reason: CANCELLED.into(),
            });
        }
        let PromptRequest {
            call,
            source,
            reason,
            risk,
            env,
        } = request;
        let tool = ApprovalToolIdentity {
            meta: ApprovalToolMeta {
                name: call.name.clone(),
                risk: Some(PermissionRisk::of(risk.as_deref())),
                mcp: None,
            },
            owner: None,
            grant: None,
        };
        let (response, mut received) = oneshot::channel();
        let committed = {
            let mut inner = self.inner.lock().unwrap();
            if inner.closed {
                return Err(AdmitError::Closed);
            }
            let approval_id = uuid::Uuid::new_v4().to_string();
            let mut metas = self.metas.get();
            metas.insert(approval_id.clone(), tool);
            self.metas.set(metas);
            let committed = self.timeline.append(
                EventKind::ApprovalRequest(ApprovalRequestData {
                    approval_id: approval_id.clone(),
                    source,
                    call,
                    reason,
                    env,
                })
                .into(),
            );
            if let Ok(event) = &committed {
                let EventKind::ApprovalRequest(data) = &event.kind else {
                    unreachable!("an approval request keeps its kind");
                };
                inner.pending.push(Pending {
                    sequence: event.sequence,
                    started_at: event.create_at,
                    request: data.clone(),
                    human_required: false,
                    grant: GrantEligibility::Unsupported(
                        "grantScope is not supported for this approval",
                    ),
                    cancel: cancel.clone(),
                    response,
                    responded: false,
                });
            } else {
                let mut metas = self.metas.get();
                metas.remove(&approval_id);
                self.metas.set(metas);
            }
            committed
        };
        let event = match committed {
            Ok(event) => event,
            Err(error) => {
                return Err(match error {
                    AgentError::Closed(_) => AdmitError::Closed,
                    AgentError::Cancelled(_) => AdmitError::Cancelled {
                        reason: error.to_string(),
                    },
                    error => AdmitError::Denied {
                        reason: error.to_string(),
                    },
                });
            }
        };
        let EventKind::ApprovalRequest(data) = &event.kind else {
            unreachable!("an approval request keeps its kind");
        };
        self.set_tool_live_approval(&data.source, true);
        let response = async {
            tokio::select! {
                answer = &mut received => return answer,
                published = self.timeline.published(event.sequence) => {
                    if published.is_ok() {
                        self.attention.changed();
                    }
                }
            }
            received.await
        };
        tokio::pin!(response);
        let approval_id = &data.approval_id;
        let mut pending = PendingDrop {
            approval: self,
            approval_id: approval_id.clone(),
            armed: true,
        };
        let decision = tokio::select! {
            biased;
            decision = &mut response => decision,
            _ = cancel.cancelled() => {
                self.cancel_pending(approval_id);
                return Err(AdmitError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
        };
        pending.disarm();
        match decision {
            Err(_) => Err(AdmitError::Closed),
            Ok(None) => Err(AdmitError::Cancelled {
                reason: CANCELLED.into(),
            }),
            Ok(Some(ApprovalOutcome {
                decision: ApprovalDecision::Deny,
                reason,
                grant,
            })) => {
                if let Some(commit) = grant {
                    let _ = commit.reply.send(Err(DecideError::InvalidGrant {
                        reason: "grantScope is only valid when decision is allow".into(),
                    }));
                }
                Err(AdmitError::Denied {
                    reason: denied_by_user_message(reason.as_deref()),
                })
            }
            Ok(Some(ApprovalOutcome {
                decision: ApprovalDecision::Allow,
                grant,
                ..
            })) => {
                if let Some(commit) = grant {
                    let _ = commit.reply.send(Err(DecideError::InvalidGrant {
                        reason: "grantScope is not supported for this approval".into(),
                    }));
                }
                if cancel.is_cancelled() {
                    self.cancelled(approval_id, CANCELLED);
                    Err(AdmitError::Cancelled {
                        reason: CANCELLED.into(),
                    })
                } else if let Some(reason) = recheck() {
                    self.cancelled(approval_id, &reason);
                    Err(AdmitError::Denied { reason })
                } else {
                    self.set_tool_live_approval(&data.source, false);
                    Ok(())
                }
            }
        }
    }

    pub(crate) async fn admit_pinned(
        &self,
        request: AdmitRequest,
        mcp_origin: Option<McpToolOrigin>,
        mcp_owner: Option<McpBindingOwner>,
        pinned_legacy: LegacyAlias,
        cancel: &CancellationToken,
    ) -> Result<Option<AdmittedTarget>, AdmitError> {
        self.admit_inner(request, mcp_origin, mcp_owner, Some(pinned_legacy), cancel)
            .await
    }

    pub(crate) async fn verify_target(
        &self,
        call: &ApprovalCallData,
        risk: Option<&str>,
        expected: &AdmittedTarget,
        pinned: &LegacyAlias,
        cancel: &CancellationToken,
    ) -> Result<(), AdmitError> {
        let judged = self
            .permission
            .recheck_call(call, risk, true, cancel, Some(pinned))
            .await?;
        if let Decision::Deny { reason } = judged.decision {
            return Err(AdmitError::Denied { reason });
        }
        if let Some(reason) = target_changed_reason(Some(expected), judged.target.as_ref()) {
            return Err(AdmitError::Denied { reason });
        }
        Ok(())
    }

    async fn admit_inner(
        &self,
        request: AdmitRequest,
        mcp_origin: Option<McpToolOrigin>,
        mcp_owner: Option<McpBindingOwner>,
        pinned: Option<LegacyAlias>,
        cancel: &CancellationToken,
    ) -> Result<Option<AdmittedTarget>, AdmitError> {
        if self.inner.lock().unwrap().closed {
            return Err(AdmitError::Closed);
        }
        let AdmitRequest {
            call,
            source,
            risk,
            env,
        } = request;
        let risk = risk.as_deref();
        let mut policies = self.policy.subscribe();
        let evaluation = self
            .permission
            .evaluate_admission(
                &AdmitDecisionRequest {
                    call: call.clone(),
                    risk: risk.map(str::to_owned),
                    source: source.clone(),
                },
                cancel,
                pinned.as_ref(),
            )
            .await?;
        let admission = evaluation.reply;
        let bound_grant = evaluation.grant;
        let admitted_target = evaluation.target;
        let reason = match admission.decision {
            Decision::Allow if cancel.is_cancelled() => {
                return Err(AdmitError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
            Decision::Allow => return Ok(admitted_target),
            Decision::Deny { reason } => return Err(AdmitError::Denied { reason }),
            Decision::Ask { reason } => reason,
        };
        if cancel.is_cancelled() {
            return Err(AdmitError::Cancelled {
                reason: CANCELLED.into(),
            });
        }
        let checked = call.clone();
        let human_required = is_human_required_tool(&call.name);
        let tool = ApprovalToolIdentity {
            meta: ApprovalToolMeta {
                name: call.name.clone(),
                risk: Some(PermissionRisk::of(risk)),
                mcp: mcp_origin,
            },
            owner: mcp_owner,
            grant: match &bound_grant {
                GrantEligibility::Eligible(target) if target.path.to_str().is_some() => {
                    Some(SessionGrant {
                        path: target.path.clone(),
                        kind: target.kind,
                        mode: target.mode,
                    })
                }
                GrantEligibility::Eligible(_) | GrantEligibility::Unsupported(_) => None,
            },
        };
        let (response, mut received) = oneshot::channel();
        let committed = {
            // Holding the lock across the write keeps the request and its
            // pending entry together: a response or close sees both or neither.
            let mut inner = self.inner.lock().unwrap();
            if inner.closed {
                return Err(AdmitError::Closed);
            }
            // The tool identity is in place before the request can publish,
            // so a projection of the request always finds it.
            let approval_id = uuid::Uuid::new_v4().to_string();
            let mut metas = self.metas.get();
            metas.insert(approval_id.clone(), tool);
            self.metas.set(metas);
            let committed = self.timeline.append(
                EventKind::ApprovalRequest(ApprovalRequestData {
                    approval_id: approval_id.clone(),
                    source,
                    call,
                    reason,
                    env,
                })
                .into(),
            );
            if let Ok(event) = &committed {
                let EventKind::ApprovalRequest(data) = &event.kind else {
                    unreachable!("an approval request keeps its kind");
                };
                inner.pending.push(Pending {
                    sequence: event.sequence,
                    started_at: event.create_at,
                    request: data.clone(),
                    human_required,
                    grant: bound_grant,
                    cancel: cancel.clone(),
                    response,
                    responded: false,
                });
            } else {
                let mut metas = self.metas.get();
                metas.remove(&approval_id);
                self.metas.set(metas);
            }
            committed
        };
        let event = match committed {
            Ok(event) => event,
            Err(error) => {
                return Err(match error {
                    AgentError::Closed(_) => AdmitError::Closed,
                    AgentError::Cancelled(_) => AdmitError::Cancelled {
                        reason: error.to_string(),
                    },
                    error => AdmitError::Denied {
                        reason: error.to_string(),
                    },
                });
            }
        };
        let EventKind::ApprovalRequest(data) = &event.kind else {
            unreachable!("an approval request keeps its kind");
        };
        self.set_tool_live_approval(&data.source, true);
        let response = async {
            tokio::select! {
                answer = &mut received => return answer,
                published = self.timeline.published(event.sequence) => {
                    if published.is_ok() {
                        self.attention.changed();
                    }
                }
            }
            received.await
        };
        tokio::pin!(response);
        let approval_id = &data.approval_id;
        let mut pending = PendingDrop {
            approval: self,
            approval_id: approval_id.clone(),
            armed: true,
        };
        let mut recheck = false;
        let decision = loop {
            tokio::select! {
                biased;
                decision = &mut response => break decision,
                _ = cancel.cancelled() => {
                    self.cancel_pending(approval_id);
                    return Err(AdmitError::Cancelled { reason: CANCELLED.into() });
                }
                decision = async {
                    if !recheck {
                        policies.changed().await.map_err(|_| AdmitError::Closed)?;
                    }
                    let through = self.timeline.committed();
                    self.dispatcher
                        .reached(through)
                        .await
                        .map_err(|fault| AdmitError::Denied {
                            reason: AgentError::from(fault).to_string(),
                        })?;
                    self.permission
                        .recheck_call(
                            &checked,
                            risk,
                            admitted_target.is_some(),
                            cancel,
                            pinned.as_ref(),
                        )
                        .await
                        .map(|judged| (through, judged))
                        .map_err(AdmitError::from)
                } => {
                    recheck = false;
                    let (through, judged) = decision?;
                    let changed = target_changed_reason(
                        admitted_target.as_ref(),
                        judged.target.as_ref(),
                    );
                    let result = match judged.decision {
                        _ if cancel.is_cancelled() => Err(AdmitError::Cancelled {
                            reason: CANCELLED.into(),
                        }),
                        Decision::Deny { reason } => Err(AdmitError::Denied { reason }),
                        _ if let Some(reason) = changed => Err(AdmitError::Denied { reason }),
                        Decision::Allow if !admission.advisor_approval && !human_required => Ok(()),
                        Decision::Allow | Decision::Ask { .. } => continue,
                    };
                    let reason = match &result {
                        Ok(()) => "Approval no longer required by the permission policy".into(),
                        Err(error) => error.to_string(),
                    };
                    let mut deferred = false;
                    let committed = {
                        // Settle and write under one lock, and only at the
                        // position the decision was judged at: any event
                        // written since, published or not, defers it.
                        let mut inner = self.inner.lock().unwrap();
                        if let Some(fault) = self.dispatcher.dispatch().failure {
                            Err(fault.into())
                        } else if !inner
                            .pending
                            .iter()
                            .any(|item| &item.request.approval_id == approval_id)
                        {
                            deferred = true;
                            Ok(None)
                        } else {
                            match self.timeline.append_at(
                                through,
                                vec![EventKind::ApprovalCancelled(ApprovalCancelledData {
                                    approval_id: approval_id.clone(),
                                    reason,
                                }).into()],
                            ) {
                                Ok(Some(mut events)) => {
                                    settle(&mut inner, &self.metas, approval_id);
                                    Ok(events.pop())
                                }
                                Ok(None) => {
                                    deferred = true;
                                    Ok(None)
                                }
                                Err(error) => Err(error),
                            }
                        }
                    };
                    if deferred {
                        recheck = true;
                        continue;
                    }
                    self.attention.changed();
                    let terminal = committed
                        .map_err(|error| AdmitError::Denied { reason: error.to_string() })?
                        .expect("a written cancellation");
                    pending.disarm();
                    tokio::select! {
                        _ = cancel.cancelled() =>
                            return Err(AdmitError::Cancelled { reason: CANCELLED.into() }),
                        settled = self.timeline.published(terminal.sequence) => {
                            if let Err(fault) = settled {
                                let error = self
                                    .timeline
                                    .failure()
                                    .map(AgentError::from)
                                    .or_else(|| {
                                        self.dispatcher.dispatch().failure.map(AgentError::from)
                                    })
                                    .unwrap_or_else(|| AgentError::from(fault));
                                return Err(AdmitError::Denied {
                                    reason: error.to_string(),
                                });
                            }
                        }
                    }
                    if result.is_ok() {
                        let verified = self
                            .permission
                            .recheck_call(
                                &checked,
                                risk,
                                admitted_target.is_some(),
                                cancel,
                                pinned.as_ref(),
                            )
                            .await?;
                        if let Decision::Deny { reason } | Decision::Ask { reason } =
                            verified.decision
                        {
                            return Err(AdmitError::Denied { reason });
                        }
                        if let Some(reason) = target_changed_reason(
                            admitted_target.as_ref(),
                            verified.target.as_ref(),
                        ) {
                            return Err(AdmitError::Denied { reason });
                        }
                    }
                    if cancel.is_cancelled() {
                        return Err(AdmitError::Cancelled { reason: CANCELLED.into() });
                    }
                    if result.is_ok() {
                        self.set_tool_live_approval(&data.source, false);
                    }
                    return result.map(|()| admitted_target);
                }
            }
        };
        pending.disarm();
        match decision {
            Err(_) => Err(AdmitError::Closed),
            Ok(None) => Err(AdmitError::Cancelled {
                reason: CANCELLED.into(),
            }),
            Ok(Some(ApprovalOutcome {
                decision: ApprovalDecision::Deny,
                reason,
                grant,
            })) => {
                if let Some(commit) = grant {
                    let _ = commit.reply.send(Err(DecideError::InvalidGrant {
                        reason: "grantScope is only valid when decision is allow".into(),
                    }));
                }
                Err(AdmitError::Denied {
                    reason: denied_by_user_message(reason.as_deref()),
                })
            }
            Ok(Some(ApprovalOutcome {
                decision: ApprovalDecision::Allow,
                grant,
                ..
            })) => {
                match self
                    .permission
                    .recheck_call(
                        &checked,
                        risk,
                        admitted_target.is_some(),
                        cancel,
                        pinned.as_ref(),
                    )
                    .await
                {
                    Ok(judged) if matches!(judged.decision, Decision::Deny { .. }) => {
                        let Decision::Deny { reason } = judged.decision else {
                            unreachable!("matched deny decision");
                        };
                        if let Some(commit) = grant {
                            let _ = commit.reply.send(Err(DecideError::Cancelled));
                        }
                        self.cancelled(approval_id, &reason);
                        Err(AdmitError::Denied { reason })
                    }
                    Ok(_) if cancel.is_cancelled() => {
                        if let Some(commit) = grant {
                            let _ = commit.reply.send(Err(DecideError::Cancelled));
                        }
                        self.cancelled(approval_id, CANCELLED);
                        Err(AdmitError::Cancelled {
                            reason: CANCELLED.into(),
                        })
                    }
                    Ok(judged) => {
                        if let Some(reason) =
                            target_changed_reason(admitted_target.as_ref(), judged.target.as_ref())
                        {
                            if let Some(commit) = grant {
                                let _ = commit.reply.send(Err(DecideError::Cancelled));
                            }
                            self.cancelled(approval_id, &reason);
                            return Err(AdmitError::Denied { reason });
                        }
                        if let Some(commit) = grant {
                            match self.persist_bound_grant(commit.scope, commit.target).await {
                                Ok(()) => {
                                    let _ = commit.reply.send(Ok(()));
                                }
                                Err(error) => {
                                    let reason = error.to_string();
                                    let _ = commit.reply.send(Err(error));
                                    self.cancelled(approval_id, &reason);
                                    return Err(AdmitError::Denied { reason });
                                }
                            }
                        }
                        if cancel.is_cancelled() {
                            self.cancelled(approval_id, CANCELLED);
                            return Err(AdmitError::Cancelled {
                                reason: CANCELLED.into(),
                            });
                        }
                        self.set_tool_live_approval(&data.source, false);
                        Ok(admitted_target)
                    }
                    Err(DecisionError::Closed) => {
                        if let Some(commit) = grant {
                            let _ = commit.reply.send(Err(DecideError::Closed));
                        }
                        self.cancelled(approval_id, CAPABILITY_RELOADING);
                        Err(AdmitError::Closed)
                    }
                    Err(error) => {
                        if let Some(commit) = grant {
                            let _ = commit.reply.send(Err(DecideError::Cancelled));
                        }
                        self.cancelled(approval_id, CANCELLED);
                        Err(error.into())
                    }
                }
            }
        }
    }

    async fn persist_bound_grant(
        &self,
        scope: GrantScope,
        target: BoundGrantTarget,
    ) -> Result<(), DecideError> {
        if target.mode == GrantMode::Write
            && let Some(platform) = self.platform.as_ref().and_then(|key| self.ctx.get_at(key))
            && crate::host_platform::is_platform_protected_product_home_grant_write(
                &platform,
                &target.path,
            )
        {
            return Err(DecideError::InvalidGrant {
                reason: "Write grants cannot target Dim's product home directory".into(),
            });
        }
        let Some(grants) = self.grants.as_ref().and_then(|key| self.ctx.get_at(key)) else {
            return Err(DecideError::GrantFailed {
                reason: "Session grants storage is unavailable".into(),
            });
        };
        grants
            .persist_grant(scope, target)
            .await
            .map_err(|error| DecideError::GrantFailed {
                reason: error.to_string(),
            })
    }
    async fn rebuild(&self) -> dim_agent_runtime::Result<u64> {
        let through = self.timeline.committed();
        let mut cancelled_ids = HashSet::new();
        let mut request = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::Compare {
                            left: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            comparison: QueryComparison::Eq,
                            right: QueryOperand::Value {
                                value: "approval/request".into(),
                            },
                        },
                        QueryFilter::Not {
                            condition: Box::new(QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        QueryFilter::In {
                                            value: QueryOperand::Field {
                                                path: "kind".into(),
                                            },
                                            values: vec![
                                                "approval/respond".into(),
                                                "approval/cancelled".into(),
                                            ],
                                        },
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "data.approval_id".into(),
                                            },
                                            comparison: QueryComparison::Eq,
                                            right: QueryOperand::Outer {
                                                path: "data.approval_id".into(),
                                            },
                                        },
                                    ],
                                }),
                            }),
                        },
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["data.approval_id".into()],
                },
                group_by: Vec::new(),
                pick: None,
                order_by: Vec::new(),
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(256).expect("a page contains identities"),
                after: None,
            }),
        };
        loop {
            let reply = self.timeline.query(request.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("approval recovery selects identity fields")
            };
            for row in rows {
                let Some(QueryValue::Value {
                    value: serde_json::Value::String(approval_id),
                }) = row.values.into_iter().next()
                else {
                    return Err(AgentError::fault(
                        "Approval",
                        "an approval request has no approval identity",
                    ));
                };
                cancelled_ids.insert(approval_id.clone());
                self.timeline.append(
                    EventKind::ApprovalCancelled(ApprovalCancelledData {
                        approval_id,
                        reason: "Approval cancelled: execution did not survive recovery".into(),
                    })
                    .into(),
                )?;
            }
            let Some(next) = reply.next else {
                break;
            };
            request
                .page
                .as_mut()
                .expect("identity queries are paged")
                .after = Some(next);
        }
        for approval_id in self
            .unsettled_open_tool_approvals(through, &cancelled_ids)
            .await?
        {
            self.timeline.append(
                EventKind::ApprovalCancelled(ApprovalCancelledData {
                    approval_id,
                    reason: "Approval cancelled: execution did not survive recovery".into(),
                })
                .into(),
            )?;
        }
        Ok(through)
    }
    async fn unsettled_open_tool_approvals(
        &self,
        through: u64,
        already_cancelled: &HashSet<String>,
    ) -> dim_agent_runtime::Result<Vec<String>> {
        let mut batches = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::Compare {
                            left: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            comparison: QueryComparison::Eq,
                            right: QueryOperand::Value {
                                value: "step/tool-call".into(),
                            },
                        },
                        QueryFilter::Not {
                            condition: Box::new(QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "kind".into(),
                                            },
                                            comparison: QueryComparison::Eq,
                                            right: QueryOperand::Value {
                                                value: "step/tool-result".into(),
                                            },
                                        },
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "data.call_event_id".into(),
                                            },
                                            comparison: QueryComparison::Eq,
                                            right: QueryOperand::Outer { path: "id".into() },
                                        },
                                    ],
                                }),
                            }),
                        },
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec![
                        "position.sequence".into(),
                        "data.request_id".into(),
                        "data.calls[].id".into(),
                    ],
                },
                group_by: Vec::new(),
                pick: None,
                order_by: Vec::new(),
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(256).expect("a page contains operations"),
                after: None,
            }),
        };
        let mut open_calls: HashSet<(String, String)> = HashSet::new();
        let mut min_seq: Option<u64> = None;
        loop {
            let reply = self.timeline.query(batches.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("open tool batch query selects fields")
            };
            for row in rows {
                let Ok(
                    [
                        QueryValue::Value { value: sequence },
                        QueryValue::Value {
                            value: serde_json::Value::String(request_id),
                        },
                        QueryValue::Elements { values: calls },
                    ],
                ) = <[_; 3]>::try_from(row.values)
                else {
                    return Err(AgentError::fault(
                        "Approval",
                        "an open tool batch has invalid operation identities",
                    ));
                };
                let Some(sequence) = sequence.as_u64() else {
                    return Err(AgentError::fault(
                        "Approval",
                        "an open tool batch has an invalid sequence",
                    ));
                };
                min_seq = Some(min_seq.map_or(sequence, |current| current.min(sequence)));
                for call in calls {
                    let QueryValue::Value {
                        value: serde_json::Value::String(call_id),
                    } = call
                    else {
                        return Err(AgentError::fault(
                            "Approval",
                            "an open tool call has no identity",
                        ));
                    };
                    open_calls.insert((request_id.clone(), call_id));
                }
            }
            let Some(next) = reply.next else {
                break;
            };
            batches
                .page
                .as_mut()
                .expect("open tool batch queries are paged")
                .after = Some(next);
        }
        let Some(min_seq) = min_seq else {
            return Ok(Vec::new());
        };
        let boundary = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through: Some(min_seq),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["turn/start".into(), "turn/end".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["position.sequence".into()],
                    },
                    group_by: Vec::new(),
                    pick: Some(QueryPick::Last),
                    order_by: Vec::new(),
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = boundary.result else {
            unreachable!("turn boundary query selects sequence")
        };
        let from = match rows.into_iter().next() {
            Some(row) => {
                let Some(QueryValue::Value { value }) = row.values.into_iter().next() else {
                    return Err(AgentError::fault(
                        "Approval",
                        "a turn boundary has no sequence",
                    ));
                };
                let Some(sequence) = value.as_u64() else {
                    return Err(AgentError::fault(
                        "Approval",
                        "a turn boundary has an invalid sequence",
                    ));
                };
                Some(TimelinePosition {
                    branch_id: self.branch_id.clone(),
                    sequence,
                })
            }
            None => None,
        };
        let mut events = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from,
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec![
                        "turn/start".into(),
                        "turn/end".into(),
                        "stop/interrupt".into(),
                        "approval/request".into(),
                        "approval/respond".into(),
                        "approval/cancelled".into(),
                    ],
                }),
                select: QuerySelect::Events,
                group_by: Vec::new(),
                pick: None,
                order_by: Vec::new(),
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(256).expect("a page contains events"),
                after: None,
            }),
        };
        let mut turn_interrupted = false;
        let mut pending_order = Vec::new();
        let mut pending = HashSet::new();
        let mut responded = HashSet::new();
        loop {
            let reply = self.timeline.query(events.clone()).await?;
            let QueryOutput::Events { events: rows } = reply.result else {
                unreachable!("open approval scan selects events")
            };
            for row in rows {
                match &row.event.kind {
                    EventKind::TurnStart(_) | EventKind::TurnEnd(_) => {
                        turn_interrupted = false;
                    }
                    EventKind::StopInterrupt(_) => {
                        turn_interrupted = true;
                    }
                    EventKind::ApprovalRequest(data) => {
                        if let ApprovalSource::Tool {
                            request_id,
                            call_id,
                            ..
                        } = &data.source
                            && open_calls.contains(&(request_id.clone(), call_id.clone()))
                            && !already_cancelled.contains(&data.approval_id)
                            && pending.insert(data.approval_id.clone())
                        {
                            pending_order.push(data.approval_id.clone());
                        }
                    }
                    EventKind::ApprovalRespond(data) => {
                        if pending.contains(&data.approval_id)
                            && responded.insert(data.approval_id.clone())
                            && data.decision == ApprovalDecision::Allow
                            && !turn_interrupted
                        {
                            pending.remove(&data.approval_id);
                        }
                    }
                    EventKind::ApprovalCancelled(data) => {
                        pending.remove(&data.approval_id);
                    }
                    _ => {}
                }
            }
            let Some(next) = reply.next else {
                break;
            };
            events
                .page
                .as_mut()
                .expect("open approval scan is paged")
                .after = Some(next);
        }
        Ok(pending_order
            .into_iter()
            .filter(|approval_id| pending.contains(approval_id))
            .collect())
    }
    fn consume(&self, event: &AgentEvent) {
        let EventKind::ApprovalRespond(data) = &event.kind else {
            return;
        };
        let mut inner = self.inner.lock().unwrap();
        let mut pending_response = inner.responses.remove(&event.id);
        let mut cancelled = false;
        let mut changed = true;
        let mut accepted = false;
        let mut outcome_tx: Option<(
            oneshot::Sender<Option<ApprovalOutcome>>,
            Option<PendingGrantCommit>,
        )> = None;
        let reply_now = match settle(&mut inner, &self.metas, &data.approval_id) {
            Some(item) if item.cancel.is_cancelled() || item.response.is_closed() => {
                let _ = item.response.send(None);
                cancelled = true;
                Some(Err(DecideError::Cancelled))
            }
            Some(item) => {
                let requested_scope = pending_response.as_ref().and_then(|resp| resp.grant_scope);
                match (requested_scope, data.decision, item.grant) {
                    (Some(scope), ApprovalDecision::Allow, GrantEligibility::Eligible(target)) => {
                        accepted = true;
                        if let Some(resp) = pending_response.take() {
                            outcome_tx = Some((
                                item.response,
                                Some(PendingGrantCommit {
                                    scope,
                                    target,
                                    reply: resp.waiter,
                                }),
                            ));
                            None
                        } else {
                            outcome_tx = Some((item.response, None));
                            Some(Ok(()))
                        }
                    }
                    (Some(_), ApprovalDecision::Deny, _) => {
                        accepted = true;
                        outcome_tx = Some((item.response, None));
                        Some(Err(DecideError::InvalidGrant {
                            reason: "grantScope is only valid when decision is allow".into(),
                        }))
                    }
                    (Some(_), ApprovalDecision::Allow, GrantEligibility::Unsupported(reason)) => {
                        let _ = item.response.send(None);
                        cancelled = true;
                        Some(Err(DecideError::InvalidGrant {
                            reason: reason.into(),
                        }))
                    }
                    (None, _, _) => {
                        accepted = true;
                        outcome_tx = Some((item.response, None));
                        Some(Ok(()))
                    }
                }
            }
            None => {
                changed = false;
                Some(Err(DecideError::Unknown))
            }
        };
        drop(inner);
        if accepted {
            let _ = self.ctx.emit(SessionBroadcast::new(
                &self.session_id,
                SessionBroadcastEvent::ApprovalResolved {
                    branch_id: self.branch_id.clone(),
                    data: data.clone(),
                },
            ));
        }
        if let Some((response, grant)) = outcome_tx
            && let Err(Some(ApprovalOutcome {
                grant: Some(commit),
                ..
            })) = response.send(Some(ApprovalOutcome {
                decision: data.decision,
                reason: data.reason.clone(),
                grant,
            }))
        {
            let _ = commit.reply.send(Err(DecideError::Cancelled));
            cancelled = true;
        }
        if let (Some(resp), Some(result)) = (pending_response, reply_now) {
            let _ = resp.waiter.send(result);
        }
        if changed {
            self.attention.changed();
        }
        if cancelled {
            self.cancelled(&data.approval_id, CANCELLED);
        }
    }
    fn cancel_pending(&self, approval_id: &str) {
        let pending = settle(&mut self.inner.lock().unwrap(), &self.metas, approval_id);
        if let Some(request) = pending {
            if request.sequence <= self.timeline.sequence() {
                self.attention.changed();
            }
            self.cancelled(approval_id, CANCELLED);
        }
    }
    fn cancelled(&self, approval_id: &str, reason: &str) {
        let _ = self.timeline.append(
            EventKind::ApprovalCancelled(ApprovalCancelledData {
                approval_id: approval_id.to_owned(),
                reason: reason.to_owned(),
            })
            .into(),
        );
    }
    fn close(&self) {
        let pending: Vec<_> = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            inner.responses.clear();
            inner.settled.clear();
            self.metas.set(ApprovalToolMetas::default());
            std::mem::take(&mut inner.pending)
        };
        let published = self.timeline.sequence();
        if pending.iter().any(|request| request.sequence <= published) {
            self.attention.changed();
        }
        for item in pending {
            self.cancelled(&item.request.approval_id, CAPABILITY_RELOADING);
        }
    }
}

struct PendingDrop<'a> {
    approval: &'a Approval,
    approval_id: String,
    armed: bool,
}
impl PendingDrop<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}
impl Drop for PendingDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.approval.cancel_pending(&self.approval_id);
        }
    }
}

fn settle(
    inner: &mut Inner,
    identities: &StateCell<ApprovalToolMetas>,
    approval_id: &str,
) -> Option<Pending> {
    let index = inner
        .pending
        .iter()
        .position(|item| item.request.approval_id == approval_id)?;
    let pending = inner.pending.remove(index);
    inner.settled.push_back(approval_id.to_owned());
    let mut evicted = Vec::new();
    while inner.settled.len() > SETTLED_TOOL_META {
        if let Some(settled) = inner.settled.pop_front() {
            evicted.push(settled);
        }
    }
    if !evicted.is_empty() {
        let mut metas = identities.get();
        for approval_id in evicted {
            metas.remove(&approval_id);
        }
        identities.set(metas);
    }
    Some(pending)
}

pub struct ApprovalPlugin {
    identity: Key<dim_agent_runtime::BranchLifecycle>,
    approval: Key<Approval>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    permission: Key<Permission>,
    policy: Key<StateCell<PermissionState>>,
    metas: Key<StateCell<ApprovalToolMetas>>,
    grants: Option<Key<SessionGrantStore>>,
    platform: Option<Key<HostPlatform>>,
    live: Option<Key<ToolLive>>,
}
impl ApprovalPlugin {
    pub fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            approval: names.key()?,
            identity: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            permission: names.key()?,
            policy: names.state_cell()?,
            metas: names.state_cell()?,
            grants: names
                .registered::<SessionGrantStore>()
                .then(|| names.key::<SessionGrantStore>())
                .transpose()?,
            platform: names
                .registered::<HostPlatform>()
                .then(|| names.key::<HostPlatform>())
                .transpose()?,
            live: names
                .registered::<ToolLive>()
                .then(|| names.key::<ToolLive>())
                .transpose()?,
        })
    }
}
impl DynPlugin for ApprovalPlugin {
    fn name(&self) -> &str {
        "Approval"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.identity.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.permission.erase(),
            self.policy.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let permission = ctx.require_at(&self.permission)?;
            let policy = ctx.require_at(&self.policy)?;
            let metas = Arc::new(StateCell::new(ApprovalToolMetas::default()));
            let identity = ctx.require_at(&self.identity)?.identity();
            let service = Arc::new(Approval {
                ctx: ctx.clone(),
                attention: AttentionSource::new(ctx, &identity.session_id),
                session_id: identity.session_id,
                branch_id: identity.branch_id,
                timeline,
                dispatcher: dispatcher.clone(),
                permission,
                policy,
                metas,
                grants: self.grants.clone(),
                platform: self.platform.clone(),
                live: self.live.clone(),
                inner: Mutex::new(Inner::default()),
            });
            let closing = service.clone();
            ctx.effect(move || async move {
                closing.close();
                Ok(())
            })?;
            let rebuild = service.clone();
            let live = service.clone();
            dispatcher
                .consume(
                    ctx,
                    "Approval".into(),
                    ["approval/respond"].map(String::from).to_vec(),
                    Arc::new(move || {
                        let rebuild = rebuild.clone();
                        Box::pin(async move { rebuild.rebuild().await })
                    }),
                    Arc::new(move |event| {
                        live.consume(&event);
                        Box::pin(async { Ok(()) })
                    }),
                )
                .await?;
            ctx.provide_at(self.metas.clone(), service.metas.clone())?;
            ctx.provide_at(self.approval.clone(), service)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_request_serde_preserves_backward_compatibility() {
        let without = serde_json::json!({
            "approvalId": "a1",
            "decision": "deny"
        });
        let decoded: DecideRequest = serde_json::from_value(without.clone()).unwrap();
        assert_eq!(decoded, DecideRequest::new("a1", ApprovalDecision::Deny));
        assert_eq!(serde_json::to_value(&decoded).unwrap(), without);

        let with_null: DecideRequest = serde_json::from_value(serde_json::json!({
            "approvalId": "a1",
            "decision": "deny",
            "reason": null
        }))
        .unwrap();
        assert_eq!(with_null.reason, None);

        let with_reason = serde_json::json!({
            "approvalId": "a2",
            "decision": "deny",
            "reason": "use pnpm instead"
        });
        let decoded: DecideRequest = serde_json::from_value(with_reason.clone()).unwrap();
        assert_eq!(
            decoded,
            DecideRequest::new("a2", ApprovalDecision::Deny)
                .with_reason(Some("use pnpm instead".into()))
        );
        assert_eq!(serde_json::to_value(&decoded).unwrap(), with_reason);
    }

    #[test]
    fn denied_by_user_message_preserves_verbatim_default_and_caps_utf8_reason() {
        assert_eq!(denied_by_user_message(None), DENIED_BY_USER);
        assert_eq!(denied_by_user_message(Some("")), DENIED_BY_USER);
        assert_eq!(denied_by_user_message(Some("  \n\t ")), DENIED_BY_USER);
        assert_eq!(
            denied_by_user_message(Some("  use `pnpm` instead  ")),
            "Tool execution denied by user: use `pnpm` instead"
        );

        let long_utf8 = "禁".repeat(ApprovalRespondData::MAX_REASON_BYTES);
        let message = denied_by_user_message(Some(&long_utf8));
        let prefix = "Tool execution denied by user: ";
        assert!(message.starts_with(prefix), "{message}");
        let body = &message[prefix.len()..];
        assert!(!body.is_empty());
        assert!(body.len() <= ApprovalRespondData::MAX_REASON_BYTES);
        assert!(body.chars().all(|ch| ch == '禁'));
    }
}
