pub mod approval;
pub mod file_access;
pub mod session_grants;
use crate::{
    environment::{LOCAL_TARGET, RemoteEnvError, RemoteFsClient, ResolvedSessionEnv},
    file_storage::{WorkspaceResolveReply, WorkspaceResolveRequest},
    host::{CancelledFn, HostError, HostFuture, call_until_cancelled, read_until_cancelled},
    host_platform::{
        HostPlatform,
        path::{
            Access, PathFailure, canonical_prefix, resolve_bounded_path, resolve_path_failure,
            windows_path,
        },
    },
    permission::file_access::FileAccessFacts,
    permission::session_grants::{BoundGrantTarget, SessionGrants, resolve_grant_path_with_home},
    tool_registry::mcp_names::LegacyAlias,
    workspace_tools::tool_binding::ToolBinding,
    workspace_tools::{
        REQUEST_RESOURCE_ACCESS_TOOL,
        files::{local_boundary, not_sent_message, scope_failure_text},
        is_human_required_tool, resource_request,
    },
};
use dim_agent_runtime::{
    AgentError, BranchLifecycle, BranchPhase, CollaborationRole, Dispatcher, Names,
    QueryComparison, QueryFilter, QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect,
    QuerySpec, QueryValue, Registration, Registrations, SessionLifecycle, SessionScope, StateCell,
    Timeline, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    AgentEvent, ApprovalCallData, ApprovalSource, COMMAND_SEPARATORS, CommandMatch, CommandRule,
    CommandRuleDecision, EventKind, FileAccess, PermissionChangedData, PermissionPolicy,
    PermissionPreset, PermissionRisk,
    grant::{GrantKind, GrantMode},
};
use futures_util::FutureExt;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Ask { reason: String },
    Deny { reason: String },
}

const CANCELLED: &str = "Tool execution cancelled.";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionRequest {
    pub call: ApprovalCallData,
    pub risk: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdmitDecisionRequest {
    pub call: ApprovalCallData,
    pub risk: Option<String>,
    pub source: ApprovalSource,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionReply {
    pub decision: Decision,
    pub advisor_approval: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GrantEligibility {
    Eligible(BoundGrantTarget),
    Unsupported(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AdmittedTarget {
    Local(PathBuf),
    Remote {
        target: crate::environment::MountTarget,
        path: String,
    },
}

impl AdmittedTarget {
    pub(crate) fn display(&self) -> String {
        match self {
            Self::Local(path) => path.display().to_string(),
            Self::Remote { target, path } => format!("{target}:{path}"),
        }
    }
}

pub(crate) fn target_changed_reason(
    expected: Option<&AdmittedTarget>,
    current: Option<&AdmittedTarget>,
) -> Option<String> {
    let expected = expected?;
    if current == Some(expected) {
        return None;
    }
    Some(match current {
        Some(actual) => format!(
            "Approval target changed while waiting: approved {}, now resolves to {}",
            expected.display(),
            actual.display()
        ),
        None => format!(
            "Approval target changed while waiting: approved {}, target can no longer be resolved",
            expected.display()
        ),
    })
}

pub(crate) struct JudgedCall {
    pub decision: Decision,
    pub grant: GrantEligibility,
    pub target: Option<AdmittedTarget>,
}

pub(crate) struct AdmissionEvaluation {
    pub reply: DecisionReply,
    pub grant: GrantEligibility,
    pub target: Option<AdmittedTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DecisionError {
    #[error("{reason}")]
    Cancelled { reason: String },
    #[error("branch is closed")]
    Closed,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdviceRequest {
    pub source: ApprovalSource,
    pub call: ApprovalCallData,
    pub risk: Option<String>,
    pub decision: Decision,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "advice", rename_all = "lowercase")]
pub enum AdviceReply {
    None,
    Allow,
    Ask { reason: String },
    Deny { reason: String },
}

pub type AdviceFn = Arc<
    dyn Fn(AdviceRequest) -> BoxFuture<'static, std::result::Result<AdviceReply, Error>>
        + Send
        + Sync,
>;

pub(crate) struct AdvisorOutcome {
    pub reply: AdviceReply,
    pub run: AdvisorRun,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdvisorRun {
    HooksRan,
    HooksIdle,
    NotHooks,
}

type AdvisorFuture = BoxFuture<'static, std::result::Result<AdvisorOutcome, Error>>;

type AdvisorFn = Arc<dyn Fn(AdviceRequest) -> AdvisorFuture + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PermissionState {
    pub version: u64,
    pub policy: PermissionPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionUpdateError {
    #[error("permission version conflict; current version is {current}")]
    Conflict { current: u64 },
    #[error("branch is closed")]
    Closed,
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionRulesReply {
    pub rules: Vec<CommandRule>,
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PermissionRulesError {
    #[error("{message}")]
    Failed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl From<HostError> for PermissionRulesError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed { message, .. } => Self::Failed { message },
        }
    }
}

pub trait ReadCommandRules: Send + Sync + 'static {
    fn rules(&self, cancel: CancellationToken) -> HostFuture<'_, Vec<CommandRule>>;
}

pub struct PermissionRules(Arc<dyn ReadCommandRules>);

impl PermissionRules {
    pub fn new(read: Arc<dyn ReadCommandRules>) -> Self {
        Self(read)
    }

    pub fn from_settings(settings: Arc<crate::settings::Settings>, source: String) -> Self {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Document {
            #[serde(default)]
            command_rules: Vec<CommandRule>,
        }
        struct SettingsRules {
            settings: Arc<crate::settings::Settings>,
            source: String,
        }
        impl ReadCommandRules for SettingsRules {
            fn rules(&self, cancel: CancellationToken) -> HostFuture<'_, Vec<CommandRule>> {
                Box::pin(async move {
                    match crate::settings::read_private(
                        &self.settings,
                        &self.source,
                        crate::settings::SettingsScope::User,
                        &cancel,
                    )
                    .await
                    {
                        Ok(snapshot) => {
                            let document: Document = serde_json::from_value(snapshot.document)
                                .map_err(|error| HostError::failed(error.to_string()))?;
                            Ok(document.command_rules)
                        }
                        Err(crate::settings::SettingsError::Cancelled) => {
                            Err(HostError::Cancelled("command rules read cancelled".into()))
                        }
                        Err(error) => Err(HostError::failed(error.to_string())),
                    }
                })
            }
        }
        Self(Arc::new(SettingsRules { settings, source }))
    }

    pub fn empty() -> Self {
        struct Empty;
        impl ReadCommandRules for Empty {
            fn rules(&self, _: CancellationToken) -> HostFuture<'_, Vec<CommandRule>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }
        Self(Arc::new(Empty))
    }
}

impl dim_agent_runtime::PublicService for PermissionRules {}

#[rutis::service(name = "permissionRules")]
impl PermissionRules {
    pub async fn rules(
        &self,
        cancelled: CancelledFn,
    ) -> std::result::Result<PermissionRulesReply, PermissionRulesError> {
        let rules = read_until_cancelled(
            cancelled,
            || HostError::Cancelled("command rules read cancelled".into()),
            |cancel| self.0.rules(cancel),
        )
        .await
        .map_err(PermissionRulesError::from)?;
        Ok(PermissionRulesReply { rules })
    }
}

#[derive(Default)]
struct Inner {
    closed: bool,
    written: u64,
    waiters: HashMap<String, oneshot::Sender<u64>>,
}

pub struct Permission {
    timeline: Arc<Timeline>,
    state: Arc<StateCell<PermissionState>>,
    rules: Arc<PermissionRules>,
    branch_lifecycle: Arc<BranchLifecycle>,
    session_lifecycle: Arc<SessionLifecycle>,
    closed: CancellationToken,
    ctx: Ctx,
    facts: Key<FileAccessFacts>,
    grants: Option<Key<SessionGrants>>,
    platform: Key<HostPlatform>,
    binding: Key<ToolBinding>,
    environments: Key<crate::environment::SessionEnvironments>,
    session_id: String,
    cwd: PathBuf,
    interactive: bool,
    collaboration_role: CollaborationRole,
    inner: Mutex<Inner>,
    advisors: Arc<Registrations<AdvisorFn>>,
}

fn legacy_alias(binding: Option<&Arc<ToolBinding>>, name: &str) -> LegacyAlias {
    match binding {
        Some(binding) => binding.current_alias(name),
        None => LegacyAlias::None,
    }
}
#[rutis::service]
impl Permission {
    pub fn state(&self) -> PermissionState {
        self.state.get()
    }

    pub(crate) fn changes(&self) -> tokio::sync::watch::Receiver<PermissionState> {
        self.state.subscribe()
    }

    pub async fn decide(
        &self,
        request: DecisionRequest,
        cancelled: CancelledFn,
    ) -> Result<Decision, DecisionError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.judge_call(&request.call, request.risk.as_deref(), &cancel, None),
        )
        .await
    }

    pub async fn admit_decision(
        &self,
        request: AdmitDecisionRequest,
        cancelled: CancelledFn,
    ) -> Result<DecisionReply, DecisionError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.judge_admission(&request, &cancel, None),
        )
        .await
    }

    pub fn advise(
        &self,
        ctx: &Ctx,
        name: String,
        advise: impl Fn(AdviceRequest) -> BoxFuture<'static, Result<AdviceReply, Error>>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), Error> {
        let advise = Arc::new(advise);
        self.advisors
            .register(
                ctx,
                name,
                Arc::new(move |request| {
                    let advise = advise.clone();
                    Box::pin(async move {
                        Ok(AdvisorOutcome {
                            reply: advise(request).await?,
                            run: AdvisorRun::NotHooks,
                        })
                    })
                }),
            )
            .map(|_| ())
    }

    fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
            || self.branch_lifecycle.phase() >= BranchPhase::Closing
            || self.session_lifecycle.closing().now_or_never().is_some()
    }

    async fn closing(&self) {
        tokio::select! {
            _ = self.closed.cancelled() => {}
            _ = self.branch_lifecycle.closing() => {}
            _ = self.session_lifecycle.closing() => {}
        }
    }

    async fn while_open<'a, T, F>(
        &'a self,
        cancel: &'a CancellationToken,
        work: impl FnOnce(CancellationToken) -> F,
    ) -> Result<T, DecisionError>
    where
        F: std::future::Future<Output = Result<T, DecisionError>> + 'a,
    {
        if self.is_closed() {
            return Err(DecisionError::Closed);
        }
        let effective = cancel.child_token();
        let _drop = effective.clone().drop_guard();
        let result = tokio::select! {
            biased;
            _ = self.closing() => {
                effective.cancel();
                return Err(DecisionError::Closed);
            }
            result = work(effective.clone()) => result,
        };
        if self.is_closed() {
            return Err(DecisionError::Closed);
        }
        result
    }

    pub(crate) async fn judge_admission(
        &self,
        request: &AdmitDecisionRequest,
        cancel: &CancellationToken,
        pinned: Option<&LegacyAlias>,
    ) -> Result<DecisionReply, DecisionError> {
        Ok(self
            .evaluate_admission(request, cancel, pinned)
            .await?
            .reply)
    }

    pub(crate) async fn evaluate_admission(
        &self,
        request: &AdmitDecisionRequest,
        cancel: &CancellationToken,
        pinned: Option<&LegacyAlias>,
    ) -> Result<AdmissionEvaluation, DecisionError> {
        self.while_open(cancel, |effective| async move {
            let judged = self
                .judge_call_detailed(
                    &request.call,
                    request.risk.as_deref(),
                    false,
                    &effective,
                    pinned,
                )
                .await?;
            let decision = judged.decision;
            let mut grant = judged.grant;
            let mut target = judged.target;
            if let Decision::Deny { .. } = decision {
                return Ok(AdmissionEvaluation {
                    reply: DecisionReply {
                        decision,
                        advisor_approval: false,
                    },
                    grant,
                    target,
                });
            }
            let (mut allow, mut ask, mut deny) = (false, None, None);
            let mut waited = false;
            for advisor in self.advisors.all() {
                if effective.is_cancelled() {
                    return Err(DecisionError::Cancelled {
                        reason: CANCELLED.into(),
                    });
                }
                if !is_current(&self.advisors, &advisor) {
                    waited = true;
                    continue;
                }
                let request = AdviceRequest {
                    source: request.source.clone(),
                    call: request.call.clone(),
                    risk: request.risk.clone(),
                    decision: decision.clone(),
                };
                let mut pending = false;
                let advised = tokio::select! {
                    biased;
                    advised = (advisor.value)(request) => Some(advised),
                    _ = async { pending = true; withdrawn(&self.advisors, &advisor).await } => None,
                    _ = effective.cancelled() => {
                        return Err(DecisionError::Cancelled {
                            reason: CANCELLED.into(),
                        });
                    }
                };
                if effective.is_cancelled() {
                    return Err(DecisionError::Cancelled {
                        reason: CANCELLED.into(),
                    });
                }
                match advised.filter(|_| is_current(&self.advisors, &advisor)) {
                    None => waited = true,
                    Some(Err(_)) => waited |= pending,
                    Some(Ok(outcome)) => {
                        match outcome.run {
                            AdvisorRun::HooksRan => waited = true,
                            AdvisorRun::HooksIdle => {}
                            AdvisorRun::NotHooks if pending => waited = true,
                            AdvisorRun::NotHooks => {}
                        }
                        match outcome.reply {
                            AdviceReply::None => {}
                            AdviceReply::Deny { reason } => {
                                deny.get_or_insert(reason);
                            }
                            AdviceReply::Ask { reason } => {
                                ask.get_or_insert(reason);
                            }
                            AdviceReply::Allow => allow = true,
                        }
                    }
                }
            }
            let human_required = is_human_required_tool(&request.call.name);
            let advisor_approval = ask.is_some();
            let final_decision = match (deny, ask) {
                (Some(reason), _) => Decision::Deny { reason },
                (None, Some(reason)) => Decision::Ask { reason },
                (None, None) if allow && !human_required => {
                    let rejudged = self
                        .judge_call_detailed(
                            &request.call,
                            request.risk.as_deref(),
                            target.is_some(),
                            &effective,
                            pinned,
                        )
                        .await?;
                    match rejudged.decision {
                        Decision::Deny { reason } => Decision::Deny { reason },
                        _ => {
                            if let Some(reason) =
                                target_changed_reason(target.as_ref(), rejudged.target.as_ref())
                            {
                                Decision::Deny { reason }
                            } else {
                                target = rejudged.target;
                                Decision::Allow
                            }
                        }
                    }
                }
                (None, None) if waited && !allow && decision == Decision::Allow => {
                    let rejudged = self
                        .judge_call_detailed(
                            &request.call,
                            request.risk.as_deref(),
                            false,
                            &effective,
                            pinned,
                        )
                        .await?;
                    grant = rejudged.grant;
                    target = rejudged.target;
                    rejudged.decision
                }
                (None, None) => decision,
            };
            if matches!(final_decision, Decision::Ask { .. })
                && matches!(grant, GrantEligibility::Unsupported(_))
                && matches!(
                    request.call.name.as_str(),
                    "read" | "write" | "edit" | "glob" | "grep"
                )
            {
                grant = self
                    .resolve_file_grant_target(&request.call, &effective)
                    .await?;
                if target.is_none()
                    && let GrantEligibility::Eligible(bound) = &grant
                {
                    target = Some(AdmittedTarget::Local(bound.path.clone()));
                }
            }
            Ok(AdmissionEvaluation {
                reply: DecisionReply {
                    advisor_approval,
                    decision: final_decision,
                },
                grant,
                target,
            })
        })
        .await
    }

    pub(crate) async fn recheck_call(
        &self,
        call: &ApprovalCallData,
        risk: Option<&str>,
        require_target: bool,
        cancel: &CancellationToken,
        pinned: Option<&LegacyAlias>,
    ) -> Result<JudgedCall, DecisionError> {
        self.while_open(cancel, |effective| async move {
            self.judge_call_detailed(call, risk, require_target, &effective, pinned)
                .await
        })
        .await
    }

    pub(crate) async fn judge_call(
        &self,
        call: &ApprovalCallData,
        risk: Option<&str>,
        cancel: &CancellationToken,
        pinned: Option<&LegacyAlias>,
    ) -> Result<Decision, DecisionError> {
        Ok(self
            .recheck_call(call, risk, false, cancel, pinned)
            .await?
            .decision)
    }

    async fn in_managed_worktree(
        &self,
        platform: &HostPlatform,
        workspace: &std::path::Path,
        resolved: &std::path::Path,
        cancel: &CancellationToken,
    ) -> Result<bool, DecisionError> {
        if crate::host_platform::is_managed_worktree_path(platform, workspace)
            && resolved.starts_with(workspace)
        {
            return Ok(true);
        }
        let Some(facts) = self.ctx.get_at(&self.facts) else {
            return Ok(false);
        };
        let result = tokio::select! {
            result = facts.0.workspace_roots(workspace, cancel.clone()) => result,
            _ = cancel.cancelled() => {
                return Err(DecisionError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
        };
        match result {
            Ok(roots) => Ok(roots.into_iter().any(|root| {
                let root = canonical_prefix(root.clone()).unwrap_or(root);
                crate::host_platform::is_managed_worktree_path(platform, &root)
                    && resolved.starts_with(&root)
            })),
            Err(HostError::Cancelled(reason)) => Err(DecisionError::Cancelled { reason }),
            Err(_) => Ok(false),
        }
    }

    fn bound_file_grant(
        &self,
        call: &ApprovalCallData,
        remote: bool,
        workspace: &std::path::Path,
        resolved: &std::path::Path,
    ) -> GrantEligibility {
        if remote {
            return GrantEligibility::Unsupported("Path grants apply only to local approvals");
        }
        if !matches!(
            call.name.as_str(),
            "read" | "write" | "edit" | "glob" | "grep"
        ) {
            return GrantEligibility::Unsupported("grantScope is not supported for this approval");
        }
        let kind = if matches!(call.name.as_str(), "glob" | "grep") {
            GrantKind::Dir
        } else {
            GrantKind::File
        };
        let mode = if matches!(call.name.as_str(), "write" | "edit") {
            GrantMode::Write
        } else {
            GrantMode::Read
        };
        if mode == GrantMode::Write
            && self.ctx.get_at(&self.platform).is_some_and(|platform| {
                crate::host_platform::is_platform_protected_product_home_grant_write(
                    &platform, resolved,
                )
            })
        {
            return GrantEligibility::Unsupported(
                "Write grants cannot target Dim's product home directory",
            );
        }
        GrantEligibility::Eligible(BoundGrantTarget {
            workspace_root: workspace.to_path_buf(),
            path: resolved.to_path_buf(),
            kind,
            mode,
        })
    }

    async fn resolve_file_grant_target(
        &self,
        call: &ApprovalCallData,
        cancel: &CancellationToken,
    ) -> Result<GrantEligibility, DecisionError> {
        let requested_env = call.input.get("env").and_then(serde_json::Value::as_str);
        let local_cwd = if let Some(envs) = self.ctx.get_at(&self.environments) {
            match envs.get().resolve(requested_env) {
                Ok(env) if !env.target.is_local() => {
                    return Ok(GrantEligibility::Unsupported(
                        "Path grants apply only to local approvals",
                    ));
                }
                Ok(env) => PathBuf::from(env.cwd),
                Err(_) => self.cwd.clone(),
            }
        } else {
            self.cwd.clone()
        };
        let Some(raw_path) = call
            .input
            .get("path")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
        else {
            return Ok(GrantEligibility::Unsupported(
                "Approval call has no grantable path",
            ));
        };
        let effective_home = match self.ctx.get::<crate::file_storage::FileStorage>() {
            Some(storage) => Some(crate::file_storage::effective_resolution_home(&storage).await),
            None => None,
        };
        let task = tokio::task::spawn_blocking(move || {
            let workspace = canonical_prefix(local_cwd.clone()).unwrap_or(local_cwd);
            let resolved =
                resolve_grant_path_with_home(&workspace, effective_home.as_deref(), &raw_path)?;
            Ok::<_, String>((workspace, resolved))
        });
        let resolved = tokio::select! {
            result = task => match result {
                Ok(Ok(pair)) => pair,
                Ok(Err(_)) | Err(_) => {
                    return Ok(GrantEligibility::Unsupported(
                        "Approval call has no grantable path",
                    ));
                }
            },
            _ = cancel.cancelled() => {
                return Err(DecisionError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
        };
        Ok(self.bound_file_grant(call, false, &resolved.0, &resolved.1))
    }

    async fn judge_call_detailed(
        &self,
        call: &ApprovalCallData,
        risk: Option<&str>,
        require_target: bool,
        cancel: &CancellationToken,
        pinned: Option<&LegacyAlias>,
    ) -> Result<JudgedCall, DecisionError> {
        let category = PermissionRisk::of(risk);
        let write = category == PermissionRisk::WriteFilesystem;
        let resolved_env = if matches!(
            call.name.as_str(),
            "read" | "write" | "edit" | "glob" | "grep" | "exec" | "execute"
        ) && let Some(envs) = self.ctx.get_at(&self.environments)
        {
            let requested = call.input.get("env").and_then(serde_json::Value::as_str);
            match envs.get().resolve(requested) {
                Ok(env) => Some(env),
                Err(error) => {
                    return Ok(JudgedCall {
                        decision: Decision::Deny {
                            reason: error.to_string(),
                        },
                        grant: GrantEligibility::Unsupported(
                            "grantScope is not supported for this approval",
                        ),
                        target: None,
                    });
                }
            }
        } else {
            None
        };
        let remote_env = resolved_env.as_ref().filter(|env| !env.target.is_local());
        let local_cwd = resolved_env
            .as_ref()
            .filter(|env| env.target.is_local())
            .map(|env| PathBuf::from(&env.cwd));
        let needs_home =
            remote_env.is_none() && (write || category == PermissionRisk::ReadFilesystem);
        let home = if needs_home {
            let from_facts = if let Some(facts) = self.ctx.get_at(&self.facts) {
                tokio::select! {
                    result = facts.0.home(cancel.clone()) => result.ok().flatten(),
                    _ = cancel.cancelled() => {
                        return Err(DecisionError::Cancelled {
                            reason: CANCELLED.into(),
                        });
                    }
                }
            } else {
                None
            };
            match (from_facts, self.ctx.get_at(&self.platform)) {
                (Some(home), _) => Some(home),
                (None, Some(platform)) => match platform.info().await {
                    Ok(info) => Some(PathBuf::from(info.home)),
                    Err(error) => {
                        return Ok(JudgedCall {
                            decision: Decision::Deny {
                                reason: format!("Host home could not be read: {error}"),
                            },
                            grant: GrantEligibility::Unsupported(
                                "grantScope is not supported for this approval",
                            ),
                            target: None,
                        });
                    }
                },
                (None, None) => None,
            }
        } else {
            None
        };
        let read_facts = (remote_env.is_none() && category == PermissionRisk::ReadFilesystem)
            .then(|| self.ctx.get_at(&self.facts))
            .flatten();
        let path = call
            .input
            .get("path")
            .and_then(|path| path.as_str())
            .filter(|path| !path.is_empty());
        let target = if remote_env.is_some()
            || path.is_some_and(|raw| raw.starts_with(crate::host::BLOB_REF_PREFIX))
        {
            None
        } else {
            self.resolve_target(
                call,
                category,
                home,
                read_facts.is_some(),
                require_target,
                local_cwd.as_deref(),
                cancel,
            )
            .await?
        };
        let mut admitted_target = match &target {
            Some(Ok((_, resolved))) => Some(AdmittedTarget::Local(resolved.clone())),
            _ => None,
        };
        let file_grant = match (&remote_env, &target) {
            (Some(_), _)
                if matches!(
                    call.name.as_str(),
                    "read" | "write" | "edit" | "glob" | "grep"
                ) =>
            {
                GrantEligibility::Unsupported("Path grants apply only to local approvals")
            }
            (None, Some(Ok((workspace, resolved)))) => {
                self.bound_file_grant(call, false, workspace, resolved)
            }
            _ => GrantEligibility::Unsupported("grantScope is not supported for this approval"),
        };
        let command = match (category, call.input.get("command")) {
            (PermissionRisk::ExecuteProcess, Some(serde_json::Value::String(command))) => {
                Some(command.as_str())
            }
            _ => None,
        };
        let rules = match command {
            Some(_) => match self.rules.rules(crate::host::cancelled_on(cancel)).await {
                Ok(reply) => Some(Ok(reply.rules)),
                Err(PermissionRulesError::Cancelled { message }) => {
                    return Err(DecisionError::Cancelled { reason: message });
                }
                Err(PermissionRulesError::Failed { message }) => Some(Err(message)),
            },
            None => None,
        };
        let legacy = match pinned {
            Some(pinned) => pinned.clone(),
            None => legacy_alias(self.ctx.get_at(&self.binding).as_ref(), &call.name),
        };
        let dispatched = self.state.get();
        let policy = dispatched.policy;
        let access = policy.preset.file_access();
        let name = &call.name;
        let alias = legacy.spelling();
        let unique = legacy.unique();
        let matches_allow = |item: &String| {
            (item == name && !crate::tool_registry::mcp_names::is_legacy_spelling(item))
                || Some(item.as_str()) == unique
        };
        let matches_deny = |item: &String| item == name || Some(item.as_str()) == alias;
        if policy.disallowed_tools.iter().any(matches_deny) {
            return Ok(JudgedCall {
                decision: Decision::Deny {
                    reason: format!("Tool `{name}` is disallowed by the permission policy"),
                },
                grant: GrantEligibility::Unsupported(
                    "grantScope is not supported for this approval",
                ),
                target: admitted_target,
            });
        }
        if name == REQUEST_RESOURCE_ACCESS_TOOL {
            return self
                .judge_resource_access(call, local_cwd.as_deref(), cancel)
                .await;
        }
        if write
            && let decision @ Decision::Deny { .. } = decide(&policy, name, risk, &matches_allow)
        {
            return Ok(JudgedCall {
                decision,
                grant: file_grant,
                target: admitted_target,
            });
        }
        if write && access == FileAccess::ReadOnly {
            return Ok(JudgedCall {
                decision: Decision::Deny {
                    reason: "File writes are not allowed by the read-only preset".into(),
                },
                grant: file_grant,
                target: admitted_target,
            });
        }
        if write
            && access != FileAccess::Unrestricted
            && remote_env.is_none()
            && let Some(platform) = self.ctx.get_at(&self.platform)
            && let Some(Ok((workspace, resolved))) = &target
            && crate::host_platform::is_protected_product_home_path(&platform, resolved)
            && !self
                .in_managed_worktree(&platform, workspace, resolved, cancel)
                .await?
        {
            return Ok(JudgedCall {
                decision: Decision::Deny {
                    reason: format!(
                        "Writing to Dim's product home directory is not allowed: {}",
                        resolved.display()
                    ),
                },
                grant: GrantEligibility::Unsupported(
                    "Write grants cannot target Dim's product home directory",
                ),
                target: admitted_target,
            });
        }
        if write && access != FileAccess::Unrestricted {
            if let Some(remote) = remote_env {
                if access == FileAccess::WorkspaceReadWrite {
                    let Some(raw_path) = path else {
                        return Ok(JudgedCall {
                            decision: Decision::Ask {
                                reason: format!(
                                    "A file write on `{}` without a verified workspace target requires approval",
                                    remote.target
                                ),
                            },
                            grant: file_grant,
                            target: None,
                        });
                    };
                    let resolved = match self.resolve_remote_facts(remote, raw_path, cancel).await?
                    {
                        Ok(resolved) => resolved,
                        Err(decision) => {
                            return Ok(JudgedCall {
                                decision,
                                grant: file_grant,
                                target: None,
                            });
                        }
                    };
                    admitted_target = Some(AdmittedTarget::Remote {
                        target: remote.target.clone(),
                        path: resolved.path.clone(),
                    });
                    if self.state.get().version != dispatched.version {
                        return Box::pin(self.judge_call_detailed(
                            call,
                            risk,
                            require_target,
                            cancel,
                            pinned,
                        ))
                        .await;
                    }
                    if resolved.system {
                        return Ok(JudgedCall {
                            decision: Decision::Deny {
                                reason:
                                    "Writing to a system path is not allowed by the workspace-write preset"
                                        .into(),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                    if self.is_remote_owned(remote, &resolved.path, cancel).await? {
                        return Ok(JudgedCall {
                            decision: Decision::Deny {
                                reason:
                                    "Writing to a session-owned file is not allowed by the workspace-write preset"
                                        .into(),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                    return Ok(JudgedCall {
                        decision: if resolved.workspace {
                            decide(&policy, name, risk, &matches_allow)
                        } else {
                            Decision::Ask {
                                reason: format!(
                                    "Writing outside the session workspace on `{}` requires approval: {}",
                                    remote.target, resolved.path
                                ),
                            }
                        },
                        grant: file_grant,
                        target: admitted_target,
                    });
                }
            } else {
                let facts = self.ctx.get_at(&self.facts);
                if let (Some(Ok((_, target))), Some(facts)) = (&target, facts) {
                    let facts = tokio::select! {
                        result = facts.0.facts(
                            &self.session_id,
                            access,
                            target,
                            GrantMode::Write,
                            cancel.clone(),
                        ) =>
                            result,
                        _ = cancel.cancelled() => {
                            return Err(DecisionError::Cancelled {
                                reason: CANCELLED.into(),
                            });
                        }
                    };
                    let facts = match facts {
                        Ok(facts) => facts,
                        Err(HostError::Cancelled(reason)) => {
                            return Err(DecisionError::Cancelled { reason });
                        }
                        Err(error) => {
                            return Ok(JudgedCall {
                                decision: Decision::Deny {
                                    reason: format!("File access facts could not be read: {error}"),
                                },
                                grant: file_grant,
                                target: admitted_target,
                            });
                        }
                    };
                    if self.state.get().version != dispatched.version {
                        return Box::pin(self.judge_call_detailed(
                            call,
                            risk,
                            require_target,
                            cancel,
                            pinned,
                        ))
                        .await;
                    }
                    let scope = match access {
                        FileAccess::ReadOnly => "the read-only preset",
                        FileAccess::WorkspaceReadWrite => "the workspace-write preset",
                        FileAccess::Unrestricted => unreachable!("unrestricted skips the facts"),
                    };
                    if facts.system {
                        return Ok(JudgedCall {
                            decision: Decision::Deny {
                                reason: format!(
                                    "Writing to a system path is not allowed by {scope}"
                                ),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                    if facts.owned {
                        return Ok(JudgedCall {
                            decision: Decision::Deny {
                                reason: format!(
                                    "Writing to a session-owned file is not allowed by {scope}"
                                ),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                    if access == FileAccess::WorkspaceReadWrite {
                        if facts.workspace || facts.grant {
                            return Ok(JudgedCall {
                                decision: decide(&policy, name, risk, &matches_allow),
                                grant: file_grant,
                                target: admitted_target,
                            });
                        }
                        return Ok(JudgedCall {
                            decision: Decision::Ask {
                                reason: format!(
                                    "Writing outside the session workspace requires approval: {}{}",
                                    target.display(),
                                    facts
                                        .discovery_error
                                        .as_ref()
                                        .map(|error| format!(" (worktree discovery: {error})"))
                                        .unwrap_or_default()
                                ),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                } else if access == FileAccess::WorkspaceReadWrite {
                    return Ok(JudgedCall {
                        decision: match target {
                            Some(Ok((workspace, target))) if target.starts_with(&workspace) => {
                                decide(&policy, name, risk, &matches_allow)
                            }
                            Some(Ok((_, target))) => Decision::Ask {
                                reason: format!(
                                    "Writing outside the session workspace requires approval: {}",
                                    target.display()
                                ),
                            },
                            Some(Err(reason)) => Decision::Deny { reason },
                            None => Decision::Ask {
                                reason:
                                    "A file write without a verified workspace target requires approval"
                                        .into(),
                            },
                        },
                        grant: file_grant,
                        target: admitted_target,
                    });
                }
            }
        }
        if category == PermissionRisk::ReadFilesystem
            && access != FileAccess::Unrestricted
            && let Some(raw_path) = path
        {
            if let Some(remote) = remote_env {
                let resolved = match self.resolve_remote_facts(remote, raw_path, cancel).await? {
                    Ok(resolved) => resolved,
                    Err(decision) => {
                        return Ok(JudgedCall {
                            decision,
                            grant: file_grant,
                            target: None,
                        });
                    }
                };
                admitted_target = Some(AdmittedTarget::Remote {
                    target: remote.target.clone(),
                    path: resolved.path.clone(),
                });
                if self.state.get().version != dispatched.version {
                    return Box::pin(self.judge_call_detailed(
                        call,
                        risk,
                        require_target,
                        cancel,
                        pinned,
                    ))
                    .await;
                }
                if !(resolved.workspace || resolved.system)
                    && !self.is_remote_owned(remote, &resolved.path, cancel).await?
                {
                    return Ok(JudgedCall {
                        decision: Decision::Ask {
                            reason: format!(
                                "Reading outside the session workspace on `{}` requires approval: {}",
                                remote.target, resolved.path
                            ),
                        },
                        grant: file_grant,
                        target: admitted_target,
                    });
                }
            } else if let Some(facts) = &read_facts {
                if raw_path.starts_with(crate::host::BLOB_REF_PREFIX) {
                    let blob_path = std::path::Path::new(raw_path);
                    let facts = tokio::select! {
                        result = facts.0.facts(
                            &self.session_id,
                            access,
                            blob_path,
                            GrantMode::Read,
                            cancel.clone(),
                        ) =>
                            result,
                        _ = cancel.cancelled() => {
                            return Err(DecisionError::Cancelled {
                                reason: CANCELLED.into(),
                            });
                        }
                    };
                    let facts = match facts {
                        Ok(facts) => facts,
                        Err(HostError::Cancelled(reason)) => {
                            return Err(DecisionError::Cancelled { reason });
                        }
                        Err(error) => {
                            return Ok(JudgedCall {
                                decision: Decision::Deny {
                                    reason: format!("File access facts could not be read: {error}"),
                                },
                                grant: file_grant,
                                target: admitted_target,
                            });
                        }
                    };
                    if self.state.get().version != dispatched.version {
                        return Box::pin(self.judge_call_detailed(
                            call,
                            risk,
                            require_target,
                            cancel,
                            pinned,
                        ))
                        .await;
                    }
                    if !facts.owned {
                        return Ok(JudgedCall {
                            decision: Decision::Deny {
                                reason: format!(
                                    "Reading unowned blob reference is not allowed: {raw_path}"
                                ),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                } else {
                    let (workspace, target) = match &target {
                        Some(Ok((workspace, target))) => (workspace, target),
                        Some(Err(reason)) => {
                            return Ok(JudgedCall {
                                decision: Decision::Deny {
                                    reason: reason.clone(),
                                },
                                grant: file_grant,
                                target: None,
                            });
                        }
                        None => {
                            return Ok(JudgedCall {
                                decision: Decision::Deny {
                                    reason:
                                        "A file read without a resolved target cannot be allowed"
                                            .into(),
                                },
                                grant: file_grant,
                                target: None,
                            });
                        }
                    };
                    let facts = tokio::select! {
                        result = facts.0.facts(
                            &self.session_id,
                            access,
                            target,
                            GrantMode::Read,
                            cancel.clone(),
                        ) =>
                            result,
                        _ = cancel.cancelled() => {
                                return Err(DecisionError::Cancelled {
                                    reason: CANCELLED.into(),
                                });
                            }
                    };
                    let facts = match facts {
                        Ok(facts) => facts,
                        Err(HostError::Cancelled(reason)) => {
                            return Err(DecisionError::Cancelled { reason });
                        }
                        Err(error) => {
                            return Ok(JudgedCall {
                                decision: Decision::Deny {
                                    reason: format!("File access facts could not be read: {error}"),
                                },
                                grant: file_grant,
                                target: admitted_target,
                            });
                        }
                    };
                    if self.state.get().version != dispatched.version {
                        return Box::pin(self.judge_call_detailed(
                            call,
                            risk,
                            require_target,
                            cancel,
                            pinned,
                        ))
                        .await;
                    }
                    if !facts.owned
                        && !facts.grant
                        && let Some(platform) = self.ctx.get_at(&self.platform)
                        && crate::host_platform::is_protected_product_home_path(&platform, target)
                        && !self
                            .in_managed_worktree(&platform, workspace, target, cancel)
                            .await?
                    {
                        return Ok(JudgedCall {
                            decision: Decision::Ask {
                                reason: format!(
                                    "Reading Dim's product home directory requires approval: {}",
                                    target.display()
                                ),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                    if !(facts.workspace || facts.system || facts.owned || facts.grant) {
                        return Ok(JudgedCall {
                            decision: Decision::Ask {
                                reason: format!(
                                    "Reading outside the session workspace requires approval: {}{}",
                                    target.display(),
                                    facts
                                        .discovery_error
                                        .as_ref()
                                        .map(|error| format!(" (worktree discovery: {error})"))
                                        .unwrap_or_default()
                                ),
                            },
                            grant: file_grant,
                            target: admitted_target,
                        });
                    }
                }
            }
        }
        if require_target
            && admitted_target.is_none()
            && let (Some(remote), Some(raw_path)) = (remote_env, path)
            && (write || category == PermissionRisk::ReadFilesystem)
        {
            match self.resolve_remote_facts(remote, raw_path, cancel).await? {
                Ok(resolved) => {
                    admitted_target = Some(AdmittedTarget::Remote {
                        target: remote.target.clone(),
                        path: resolved.path,
                    });
                }
                Err(decision) => {
                    return Ok(JudgedCall {
                        decision,
                        grant: file_grant,
                        target: None,
                    });
                }
            }
        }
        let (Some(command), Some(rules)) = (command, rules) else {
            return Ok(JudgedCall {
                decision: decide(&policy, name, risk, &matches_allow),
                grant: file_grant,
                target: admitted_target,
            });
        };
        let rules = match rules {
            Ok(rules) => rules,
            Err(error) => {
                return Ok(JudgedCall {
                    decision: Decision::Deny {
                        reason: format!("Command rules could not be read: {error}"),
                    },
                    grant: file_grant,
                    target: admitted_target,
                });
            }
        };
        if let Some(rule) = rules.iter().find(|rule| {
            rule.decision == CommandRuleDecision::Deny
                && command
                    .split(COMMAND_SEPARATORS)
                    .any(|segment| matches(rule, segment))
        }) {
            let matching = match rule.matching {
                CommandMatch::Exact => "exact",
                CommandMatch::Prefix => "prefix",
            };
            return Ok(JudgedCall {
                decision: Decision::Deny {
                    reason: format!(
                        "Command denied by command rule `{}` ({matching})",
                        rule.command
                    ),
                },
                grant: file_grant,
                target: admitted_target,
            });
        }
        Ok(JudgedCall {
            decision: match decide(&policy, name, risk, &matches_allow) {
                Decision::Ask { .. }
                    if !command.contains(COMMAND_SEPARATORS)
                        && rules.iter().any(|rule| {
                            rule.decision == CommandRuleDecision::Allow && matches(rule, command)
                        }) =>
                {
                    Decision::Allow
                }
                decision => decision,
            },
            grant: file_grant,
            target: admitted_target,
        })
    }

    async fn is_remote_owned(
        &self,
        remote: &ResolvedSessionEnv,
        resolved_path: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, DecisionError> {
        if !crate::environment::may_be_remote_session_owned_path(resolved_path) {
            return Ok(false);
        }
        let manifest = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(DecisionError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
            manifest = crate::environment::describe_env(&self.ctx, &remote.target) => manifest,
        };
        Ok(manifest.is_some_and(|manifest| {
            crate::environment::is_remote_session_owned_path(
                &manifest.home,
                &self.session_id,
                resolved_path,
            )
        }))
    }

    async fn resolve_remote_facts(
        &self,
        remote: &ResolvedSessionEnv,
        raw_path: &str,
        cancel: &CancellationToken,
    ) -> Result<Result<WorkspaceResolveReply, Decision>, DecisionError> {
        let client = match RemoteFsClient::resolve(&self.ctx, &remote.target) {
            Ok(client) => client,
            Err(RemoteEnvError::Offline { target }) => {
                return Ok(Err(Decision::Deny {
                    reason: offline_denial(&target, remote.on_demand),
                }));
            }
            Err(RemoteEnvError::Cancelled) => {
                return Err(DecisionError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
            Err(RemoteEnvError::CallFailed { message, .. }) => {
                return Ok(Err(Decision::Deny {
                    reason: format!("File access facts could not be read: {message}"),
                }));
            }
        };
        match client
            .workspace_resolve(
                &WorkspaceResolveRequest {
                    path: raw_path.to_owned(),
                    cwd: remote.cwd.clone(),
                    workspace: remote.cwd.clone(),
                    roots: Vec::new(),
                    recognize: false,
                    boundary: None,
                },
                cancel,
            )
            .await
        {
            Ok(resolved) => Ok(Ok(resolved)),
            Err(RemoteEnvError::Cancelled) => Err(DecisionError::Cancelled {
                reason: CANCELLED.into(),
            }),
            Err(RemoteEnvError::Offline { target }) => Ok(Err(Decision::Deny {
                reason: offline_denial(&target, remote.on_demand),
            })),
            Err(RemoteEnvError::CallFailed { message, .. }) => Ok(Err(Decision::Deny {
                reason: format!("File access facts could not be read: {message}"),
            })),
        }
    }

    async fn judge_resource_access(
        &self,
        call: &ApprovalCallData,
        cwd_override: Option<&std::path::Path>,
        cancel: &CancellationToken,
    ) -> Result<JudgedCall, DecisionError> {
        let unsupported =
            GrantEligibility::Unsupported("grantScope is not supported for this approval");
        if !self.interactive || self.collaboration_role != CollaborationRole::Leader {
            return Ok(JudgedCall {
                decision: Decision::Deny {
                    reason: "request_resource_access requires a direct interactive human approval channel and is not available to non-interactive sessions or subagents.".into(),
                },
                grant: unsupported,
                target: None,
            });
        }
        let request = match resource_request::parse(&call.input) {
            Ok(request) => request,
            Err(reason) => {
                return Ok(JudgedCall {
                    decision: Decision::Deny {
                        reason: format!("Invalid request_resource_access arguments: {reason}"),
                    },
                    grant: unsupported,
                    target: None,
                });
            }
        };
        let cwd = cwd_override
            .map(std::path::Path::to_path_buf)
            .or_else(|| {
                self.ctx.get_at(&self.environments).and_then(|envs| {
                    envs.get()
                        .envs
                        .get(LOCAL_TARGET)
                        .map(|entry| PathBuf::from(&entry.cwd))
                })
            })
            .unwrap_or_else(|| self.cwd.clone());
        let raw_path = request.path.clone();
        let effective_home = match self.ctx.get::<crate::file_storage::FileStorage>() {
            Some(storage) => Some(crate::file_storage::effective_resolution_home(&storage).await),
            None => None,
        };
        let resolved_task = tokio::task::spawn_blocking(move || {
            let workspace_root = canonical_prefix(cwd.clone()).unwrap_or(cwd);
            let resolved = resolve_grant_path_with_home(
                &workspace_root,
                effective_home.as_deref(),
                &raw_path,
            )?;
            Ok::<_, String>((workspace_root, resolved))
        });
        let (workspace_root, resolved) = tokio::select! {
            result = resolved_task => match result {
                Ok(Ok(pair)) => pair,
                Ok(Err(reason)) => {
                    return Ok(JudgedCall {
                        decision: Decision::Deny { reason },
                        grant: unsupported,
                        target: None,
                    });
                }
                Err(error) => {
                    return Ok(JudgedCall {
                        decision: Decision::Deny {
                            reason: format!("Failed to resolve grant path: {error}"),
                        },
                        grant: unsupported,
                        target: None,
                    });
                }
            },
            _ = cancel.cancelled() => {
                return Err(DecisionError::Cancelled {
                    reason: CANCELLED.into(),
                });
            }
        };
        if request.mode == GrantMode::Write
            && self.ctx.get_at(&self.platform).is_some_and(|platform| {
                crate::host_platform::is_platform_protected_product_home_grant_write(
                    &platform, &resolved,
                )
            })
        {
            return Ok(JudgedCall {
                decision: Decision::Deny {
                    reason: format!(
                        "Write access to Dim's product home directory cannot be granted: {}",
                        resolved.display()
                    ),
                },
                grant: GrantEligibility::Unsupported(
                    "Write grants cannot target Dim's product home directory",
                ),
                target: None,
            });
        }
        let bound = GrantEligibility::Eligible(BoundGrantTarget {
            workspace_root,
            path: resolved.clone(),
            kind: request.kind,
            mode: request.mode,
        });
        if let Some(grants) = self.grants.as_ref().and_then(|key| self.ctx.get_at(key)) {
            let active = {
                use crate::permission::session_grants::read_grants;
                tokio::select! {
                    result = read_grants(&grants, cancel.clone()) => result,
                    _ = cancel.cancelled() => {
                        return Err(DecisionError::Cancelled {
                            reason: CANCELLED.into(),
                        });
                    }
                }
            };
            match active {
                Ok(active) => {
                    if active
                        .iter()
                        .any(|grant| grant.covers(&resolved, request.kind, request.mode))
                    {
                        return Ok(JudgedCall {
                            decision: Decision::Allow,
                            grant: bound,
                            target: None,
                        });
                    }
                }
                Err(HostError::Cancelled(reason)) => {
                    return Err(DecisionError::Cancelled { reason });
                }
                Err(error) => {
                    return Ok(JudgedCall {
                        decision: Decision::Deny {
                            reason: format!("Session grants could not be read: {error}"),
                        },
                        grant: unsupported,
                        target: None,
                    });
                }
            }
        }
        let kind_label = match request.kind {
            GrantKind::File => "file",
            GrantKind::Dir => "directory",
        };
        let mode_label = match request.mode {
            GrantMode::Read => "read",
            GrantMode::Write => "write",
        };
        Ok(JudgedCall {
            decision: Decision::Ask {
                reason: format!(
                    "Grant {mode_label} access to {kind_label} {}: {}",
                    resolved.display(),
                    request.reason.trim()
                ),
            },
            grant: bound,
            target: None,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "target resolution depends on call risk, effective home, facts presence, and recheck requirement"
    )]
    async fn resolve_target(
        &self,
        call: &ApprovalCallData,
        category: PermissionRisk,
        home: Option<PathBuf>,
        facts: bool,
        require_target: bool,
        cwd_override: Option<&std::path::Path>,
        cancel: &CancellationToken,
    ) -> Result<Option<Result<(PathBuf, PathBuf), String>>, DecisionError> {
        let path = call
            .input
            .get("path")
            .and_then(|path| path.as_str())
            .filter(|path| !path.is_empty());
        let resolvable = match category {
            PermissionRisk::WriteFilesystem => {
                path.is_some_and(|path| home.is_some() || std::path::Path::new(path).is_absolute())
            }
            PermissionRisk::ReadFilesystem => path.is_some_and(|path| {
                (facts || require_target)
                    && (home.is_some() || std::path::Path::new(path).is_absolute())
            }),
            _ => false,
        };
        let Some(path) = path.filter(|_| resolvable) else {
            return Ok(None);
        };
        if !require_target
            && category != PermissionRisk::WriteFilesystem
            && self.state.get().policy.preset.file_access() == FileAccess::Unrestricted
        {
            return Ok(None);
        }
        let (cwd, path) = (
            cwd_override
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| self.cwd.clone()),
            path.to_owned(),
        );
        let boundary = local_boundary(&self.ctx);
        let access = if category == PermissionRisk::WriteFilesystem {
            Access::Write
        } else {
            Access::Read
        };
        let search = matches!(call.name.as_str(), "grep" | "glob");
        let target = tokio::task::spawn_blocking(move || {
            let workspace = std::fs::canonicalize(&cwd).map_err(|error| {
                format!("Failed to resolve workspace {}: {error}", cwd.display())
            })?;
            let format_failure = |failure: PathFailure| match failure {
                PathFailure::Failed { path, error } | PathFailure::Cannot { path, error }
                    if search =>
                {
                    scope_failure_text(&error, &path, &cwd)
                }
                failure => failure.to_string(),
            };
            let target: Result<PathBuf, String> = match &home {
                Some(home) => resolve_path_failure(&cwd, home, boundary.as_ref(), access, &path)
                    .map_err(format_failure),
                None => match windows_path(&path) {
                    Ok(expanded) => match boundary.as_ref() {
                        Some(boundary) => resolve_bounded_path(&cwd, &expanded, boundary, access)
                            .map_err(format_failure),
                        None => canonical_prefix(expanded),
                    },
                    Err(message) => Err(message),
                },
            };
            target.map(|target| (workspace, target))
        });
        let target = tokio::select! {
            result = target => match result {
                Ok(resolved) => resolved,
                Err(error) => Err(format!("Failed to resolve the target: {error}")),
            },
            _ = cancel.cancelled() => {
                        return Err(DecisionError::Cancelled {
                            reason: CANCELLED.into(),
                        });
                    }
        };
        Ok(Some(target))
    }

    pub async fn update(
        &self,
        expected: u64,
        policy: PermissionPolicy,
    ) -> Result<u64, PermissionUpdateError> {
        let (waiter, dispatched) = oneshot::channel();
        {
            // The version check, the write and the waiter happen under one
            // lock, so two updates from the same version cannot both commit.
            let mut inner = self.inner.lock().unwrap();
            if inner.closed {
                return Err(PermissionUpdateError::Closed);
            }
            if inner.written != expected {
                return Err(PermissionUpdateError::Conflict {
                    current: inner.written,
                });
            }
            let event = self
                .timeline
                .append(EventKind::PermissionChanged(PermissionChangedData { policy }).into())
                .map_err(|error| match error {
                    AgentError::Closed(_) | AgentError::Cancelled(_) => {
                        PermissionUpdateError::Closed
                    }
                    error => PermissionUpdateError::Failed(error.to_string()),
                })?;
            inner.written = event.sequence;
            inner.waiters.insert(event.id.clone(), waiter);
        }
        dispatched.await.map_err(|_| PermissionUpdateError::Closed)
    }
    async fn rebuild(&self) -> dim_agent_runtime::Result<u64> {
        let through = self.timeline.committed();
        let state =
            PermissionState::recover(&self.timeline, through, true, self.state.get()).await?;
        self.inner.lock().unwrap().written = state.version;
        self.state.set(state);
        Ok(through)
    }
    fn consume(&self, event: &AgentEvent) {
        let EventKind::PermissionChanged(data) = &event.kind else {
            return;
        };
        let mut inner = self.inner.lock().unwrap();
        self.state.set(PermissionState {
            version: event.sequence,
            policy: data.policy.clone(),
        });
        if let Some(waiter) = inner.waiters.remove(&event.id) {
            let _ = waiter.send(event.sequence);
        }
    }
}

impl PermissionState {
    pub(crate) async fn recover(
        timeline: &Timeline,
        through: u64,
        include_publishing: bool,
        mut state: Self,
    ) -> dim_agent_runtime::Result<Self> {
        let reply = timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                from: None,
                through: Some(through),
                include_publishing,
                query: QuerySpec {
                    filter: Some(QueryFilter::Compare {
                        left: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        comparison: QueryComparison::Eq,
                        right: QueryOperand::Value {
                            value: "permission/changed".into(),
                        },
                    }),
                    select: QuerySelect::Fields {
                        fields: vec![
                            "data.policy".into(),
                            "position.branch_id".into(),
                            "position.sequence".into(),
                        ],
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
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("permission recovery selects the latest policy and position")
        };
        if let Some(row) = rows.into_iter().next() {
            let Ok(
                [
                    QueryValue::Value { value: policy },
                    QueryValue::Value {
                        value: serde_json::Value::String(branch_id),
                    },
                    QueryValue::Value {
                        value: serde_json::Value::Number(sequence),
                    },
                ],
            ) = <[_; 3]>::try_from(row.values)
            else {
                return Err(AgentError::fault(
                    "Permission",
                    "a policy change has no policy or position",
                ));
            };
            state.policy = serde_json::from_value(policy)
                .map_err(|error| AgentError::fault("Permission", error.to_string()))?;
            if branch_id == timeline.branch_id() {
                state.version = sequence
                    .as_u64()
                    .expect("policy versions are unsigned sequences");
            }
        }
        Ok(state)
    }
}

pub(crate) fn advise_hooks(
    permission: &Permission,
    ctx: &Ctx,
    name: String,
    advise: impl Fn(AdviceRequest) -> AdvisorFuture + Send + Sync + 'static,
) -> Result<(), Error> {
    permission
        .advisors
        .register(ctx, name, Arc::new(advise))
        .map(|_| ())
}

fn is_current(
    advisors: &Registrations<AdvisorFn>,
    registration: &Arc<Registration<AdvisorFn>>,
) -> bool {
    advisors
        .get(&registration.name)
        .is_some_and(|current| Arc::ptr_eq(&current, registration))
}

async fn withdrawn(
    advisors: &Registrations<AdvisorFn>,
    registration: &Arc<Registration<AdvisorFn>>,
) {
    let mut changes = advisors.changes();
    loop {
        if !is_current(advisors, registration) {
            return;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

fn matches(rule: &CommandRule, command: &str) -> bool {
    let expected: Vec<_> = rule.command.split_whitespace().collect();
    let words: Vec<_> = command.split_whitespace().collect();
    match rule.matching {
        CommandMatch::Exact => words == expected,
        CommandMatch::Prefix => words.starts_with(&expected),
    }
}

fn offline_denial(target: &crate::environment::MountTarget, on_demand: bool) -> String {
    if on_demand {
        not_sent_message(target)
    } else {
        format!("Environment `{target}` is offline")
    }
}

fn decide(
    policy: &PermissionPolicy,
    name: &str,
    risk: Option<&str>,
    matches_allow: &dyn Fn(&String) -> bool,
) -> Decision {
    if policy.allowed_tools.iter().any(matches_allow) {
        return Decision::Allow;
    }
    let risk = PermissionRisk::of(risk);
    let (preset, verdict) = match policy.preset {
        PermissionPreset::FullAccess => return Decision::Allow,
        PermissionPreset::ReadOnly => (
            "read-only",
            match risk {
                PermissionRisk::ReadFilesystem | PermissionRisk::Session => return Decision::Allow,
                _ => false,
            },
        ),
        PermissionPreset::WorkspaceWrite | PermissionPreset::AutoReview => (
            match policy.preset {
                PermissionPreset::AutoReview => "auto-review",
                _ => "workspace-write",
            },
            match risk {
                PermissionRisk::ReadFilesystem
                | PermissionRisk::WriteFilesystem
                | PermissionRisk::Session => return Decision::Allow,
                _ => true,
            },
        ),
    };
    let what = risk.describe();
    if verdict {
        Decision::Ask {
            reason: format!("Tool `{name}` requires approval for {what} under the {preset} preset"),
        }
    } else {
        Decision::Deny {
            reason: format!("Tool `{name}` is not allowed by the {preset} preset ({what})"),
        }
    }
}

pub struct PermissionPlugin {
    state: Key<StateCell<PermissionState>>,
    permission: Key<Permission>,
    config: Key<SessionScope>,
    rules: Key<PermissionRules>,
    facts: Key<FileAccessFacts>,
    grants: Option<Key<SessionGrants>>,
    identity: Key<SessionScope>,
    branch_lifecycle: Key<BranchLifecycle>,
    session_lifecycle: Key<SessionLifecycle>,
    platform: Key<HostPlatform>,
    binding: Key<ToolBinding>,
    environments: Key<crate::environment::SessionEnvironments>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
}
impl PermissionPlugin {
    pub fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            state: names.state_cell()?,
            permission: names.key()?,
            config: names.key()?,
            rules: names.key()?,
            facts: names.key()?,
            grants: names
                .registered::<SessionGrants>()
                .then(|| names.key::<SessionGrants>())
                .transpose()?,
            identity: names.key()?,
            branch_lifecycle: names.key()?,
            session_lifecycle: names.key()?,
            platform: names.key()?,
            binding: names.key()?,
            environments: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
        })
    }
}
impl DynPlugin for PermissionPlugin {
    fn name(&self) -> &str {
        "Permission"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.config.erase(),
            self.rules.erase(),
            self.identity.erase(),
            self.branch_lifecycle.erase(),
            self.session_lifecycle.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let rules = ctx.require_at(&self.rules)?;
            let identity = ctx.require_at(&self.identity)?;
            let branch_lifecycle = ctx.require_at(&self.branch_lifecycle)?;
            let session_lifecycle = ctx.require_at(&self.session_lifecycle)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let service = Arc::new(Permission {
                timeline,
                state: Arc::new(StateCell::new(PermissionState {
                    version: 0,
                    policy: config.permission_policy.clone(),
                })),
                rules,
                branch_lifecycle,
                session_lifecycle,
                closed: CancellationToken::new(),
                ctx: ctx.clone(),
                facts: self.facts.clone(),
                grants: self.grants.clone(),
                platform: self.platform.clone(),
                binding: self.binding.clone(),
                environments: self.environments.clone(),
                session_id: identity.session_id().clone(),
                cwd: PathBuf::from(&config.cwd),
                interactive: config.interactive,
                collaboration_role: config.collaboration_role,
                inner: Mutex::new(Inner::default()),
                advisors: Arc::new(Registrations::default()),
            });
            let closing = service.clone();
            ctx.effect(move || async move {
                closing.closed.cancel();
                let mut inner = closing.inner.lock().unwrap();
                inner.closed = true;
                inner.waiters.clear();
                Ok(())
            })?;
            let rebuild = service.clone();
            let live = service.clone();
            dispatcher
                .consume(
                    ctx,
                    "Permission".into(),
                    ["permission/changed"].map(String::from).to_vec(),
                    Arc::new(move || {
                        let rebuild = rebuild.clone();
                        Box::pin(async move { rebuild.rebuild().await })
                    }),
                    Arc::new(move |event| {
                        let live = live.clone();
                        Box::pin(async move {
                            live.consume(&event);
                            Ok(())
                        })
                    }),
                )
                .await?;
            ctx.provide_at(self.state.clone(), service.state.clone())?;
            ctx.provide_at(self.permission.clone(), service)?;
            Ok(Effect::Done)
        })
    }
}
