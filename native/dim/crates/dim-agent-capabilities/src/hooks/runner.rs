use crate::{
    agent_loop::branch_input::append_own,
    agent_loop::input_queue::{CheckCancelled, SubmitCheckReply, SubmitCheckRequest, SubmitChecks},
    context::block::{element, raw},
    hooks::{
        CallbackHookEvent, HookCallbackCancelled, HookCallbackDecision, HookCallbackEvent,
        HookCallbackReply, HookCallbackToolResponse, HookEvent, HookExecution, HookHandler,
        HookSourceId, HookSources, HookSourcesSnapshot, HookTruncationEvent, OnFailure,
        document::callback_handlers, handlers,
    },
    host::HostError,
    host_platform::{
        HostInfo, HostPlatform, HostPlatformError, Os, OutputLimits, SpawnWithStdinReply,
        SpawnWithStdinRequest, SpawnWithStdinStatus,
    },
    permission::approval::{Approval, DecideRequest},
    permission::{AdviceReply, AdviceRequest, AdvisorOutcome, AdvisorRun, Decision, Permission},
    tool_registry::ToolRegistry,
    workspace_tools::tool_binding::ToolBinding,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_runtime::{
    AgentError, BranchLifecycle, CollaborationRole, Dispatcher, Names, QueryComparison,
    QueryFilter, QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec,
    QueryValue, SessionConfig, SessionScope, Timeline, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    AgentEvent, ApprovalDecision, ApprovalRequestData, ApprovalSource, ContentBlock, EventKind,
    InputBlock, InputMessageData, InputMode, JsonObject, PermissionPreset, PromptReference,
    ROOT_BRANCH_ID, TimelinePosition, ToolCall, ToolDefinition, ToolResultData, TurnOutcome,
    UserInput,
};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    num::NonZeroU64,
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const STDOUT_LIMIT_BYTES: usize = 64 * 1024;
const STDERR_LIMIT_BYTES: usize = 2 * 1024;
const CONTEXT_LIMIT_BYTES: usize = 16 * 1024;
const STOP_FOLLOW_UP_LIMIT: u32 = 3;
const FOLLOW_UP_TAG: &str = "hooks:stop-follow-up:";
const SESSION_START_KEY: &str = "hooks:session-start/";
const MANAGED_ENV: [&str; 7] = [
    "DIM_PROJECT_DIR",
    "DIM_HOOK_EVENT",
    "DIM_SESSION_ID",
    "DIMCODE_HOME",
    "DIM_PLUGIN_ROOT",
    "CLAUDE_PLUGIN_ROOT",
    "GROK_PLUGIN_ROOT",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookResult {
    Success { stdout: String },
    Callback(HookCallbackReply),
    Retired,
    Blocked { reason: String },
    Failed { reason: String, stderr: String },
}
#[derive(Clone, Debug)]
pub struct HookRun {
    pub result: HookResult,
    pub on_failure: OnFailure,
    pub source: HookSourceId,
    pub callback_lifetime: Option<CancellationToken>,
}
impl HookRun {
    fn is_retired(&self) -> bool {
        matches!(self.result, HookResult::Retired)
            || self
                .callback_lifetime
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
    }
}

#[derive(Clone, Default)]
struct EventFields {
    branch: String,
    source: Option<String>,
    tool_name: Option<String>,
    tool_input: Option<JsonObject>,
    tool_use_id: Option<String>,
    turn_id: Option<String>,
    risk: Option<String>,
    permission_decision: Option<String>,
    tool_response: Option<HookCallbackToolResponse>,
    stop_hook_active: Option<bool>,
}
impl EventFields {
    fn for_branch(branch: &str) -> Self {
        Self {
            branch: branch.to_owned(),
            ..Self::default()
        }
    }
}

type PendingRun = Pin<Box<dyn Future<Output = (usize, HookResult)> + Send>>;

pub struct HooksRuntime {
    sources: Arc<HookSources>,
    platform: Arc<HostPlatform>,
    host: HostInfo,
    config: Arc<SessionConfig>,
    session_id: String,
    cancel: CancellationToken,
    tasks: TaskTracker,
}

impl HooksRuntime {
    async fn snapshot(&self) -> Option<HookSourcesSnapshot> {
        match super::read_hook_sources(&self.sources, Path::new(&self.config.cwd), &self.cancel)
            .await
        {
            Ok(snapshot) => Some(snapshot),
            Err(error) => {
                tracing::warn!(%error, "hook sources could not be read");
                None
            }
        }
    }

    fn matching(
        &self,
        snapshot: &HookSourcesSnapshot,
        event: HookEvent,
        name: Option<&str>,
        aliases: &[String],
    ) -> Vec<HookHandler> {
        let mut matched = handlers(snapshot, event, name, aliases);
        let callbacks = super::hook_source_callbacks(&self.sources);
        if !callbacks.is_empty() {
            matched.extend(callback_handlers(
                snapshot, &callbacks, event, name, aliases,
            ));
        }
        matched
    }

    async fn still_in_effect(
        &self,
        event: HookEvent,
        tool: &str,
        aliases: &[String],
        answered: &[HookHandler],
    ) -> bool {
        self.snapshot().await.is_some_and(|snapshot| {
            let current = self.matching(&snapshot, event, Some(tool), aliases);
            answered.iter().any(|handler| current.contains(handler))
        })
    }

    fn permission_mode_name(&self) -> &'static str {
        match self.config.permission_policy.preset {
            PermissionPreset::ReadOnly => "read-only",
            PermissionPreset::WorkspaceWrite => "workspace-write",
            PermissionPreset::AutoReview => "auto-review",
            PermissionPreset::FullAccess => "full-access",
        }
    }

    fn collaboration_role_name(&self) -> &'static str {
        match self.config.collaboration_role {
            CollaborationRole::Leader => "leader",
            CollaborationRole::Member => "member",
        }
    }

    fn payload(&self, event: HookEvent, branch: &str) -> JsonObject {
        json!({
            "hook_event_name": event.name(),
            "session_id": self.session_id,
            "cwd": self.config.cwd,
            "permission_mode": self.permission_mode_name(),
            "branch_id": branch,
            "collaboration_role": self.collaboration_role_name(),
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    fn callback_event(
        &self,
        event: CallbackHookEvent,
        source: &HookSourceId,
        fields: &EventFields,
    ) -> HookCallbackEvent {
        HookCallbackEvent {
            event,
            session_id: self.session_id.clone(),
            cwd: self.config.cwd.clone(),
            permission_mode: self.permission_mode_name().to_owned(),
            branch_id: fields.branch.clone(),
            collaboration_role: self.collaboration_role_name().to_owned(),
            dim_source: source.to_string(),
            source: fields.source.clone(),
            tool_name: fields.tool_name.clone(),
            tool_input: fields.tool_input.clone(),
            tool_use_id: fields.tool_use_id.clone(),
            turn_id: fields.turn_id.clone(),
            risk: fields.risk.clone(),
            permission_decision: fields.permission_decision.clone(),
            tool_response: fields.tool_response.clone(),
            stop_hook_active: fields.stop_hook_active,
        }
    }

    fn contribution_of(&self, event: HookEvent, run: &HookRun) -> Option<String> {
        let sources = &self.sources;
        contribution_of(
            event,
            run,
            Some(&|truncation| super::record_hook_truncation(sources, truncation)),
        )
    }

    async fn run(
        self: &Arc<Self>,
        handlers: &[HookHandler],
        payload: &JsonObject,
        fields: &EventFields,
        cancel: &CancellationToken,
    ) -> Vec<HookRun> {
        let mut waiting = Vec::new();
        for handler in handlers {
            let mut stdin_fields = payload.clone();
            stdin_fields.insert(
                "dim_source".into(),
                Value::String(handler.source.to_string()),
            );
            let stdin = serde_json::to_vec(&Value::Object(stdin_fields)).unwrap_or_default();
            if handler.asynchronous {
                self.spawn_async(handler.clone(), stdin, fields.clone(), cancel.clone());
                continue;
            }
            let handler = handler.clone();
            let fields = fields.clone();
            waiting.push(async move {
                let callback_lifetime = handler.callback_lifetime().cloned();
                HookRun {
                    result: self.run_one(&handler, stdin, &fields, cancel, None).await,
                    on_failure: handler.on_failure,
                    source: handler.source,
                    callback_lifetime,
                }
            });
        }
        futures_util::future::join_all(waiting).await
    }

    fn spawn_async(
        self: &Arc<Self>,
        handler: HookHandler,
        stdin: Vec<u8>,
        fields: EventFields,
        cancel: CancellationToken,
    ) {
        let owner = self.clone();
        let generation = self.cancel.clone();
        self.tasks.spawn(async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = generation.cancelled() => {}
                _ = owner.run_one(&handler, stdin, &fields, &generation, None) => {}
            }
        });
    }

    async fn submit_check(
        self: &Arc<Self>,
        request: &SubmitCheckRequest,
        cancel: &CancellationToken,
    ) -> Result<SubmitCheckReply, HostError> {
        let interrupted = || HostError::Cancelled("the entry's call was interrupted".into());
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        let Some(snapshot) = self.snapshot().await else {
            return Ok(SubmitCheckReply::Proceed {
                blocks: Vec::new(),
                warnings: Vec::new(),
            });
        };
        let matching = handlers(&snapshot, HookEvent::UserPromptSubmit, None, &[]);
        if matching.is_empty() {
            return Ok(SubmitCheckReply::Proceed {
                blocks: Vec::new(),
                warnings: Vec::new(),
            });
        }
        let mut payload = self.payload(HookEvent::UserPromptSubmit, &request.branch_id);
        payload.insert(
            "prompt".into(),
            Value::String(prompt_text(request.user.as_ref())),
        );
        payload.insert("mode".into(), Value::String(mode_name(request.mode).into()));
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        let decisions = self
            .run_prompt_handlers(
                &matching,
                &request.branch_id,
                &payload,
                cancel,
                Some(&self.cancel),
            )
            .await;
        if cancel.is_cancelled() {
            return Err(interrupted());
        }
        let mut blocks = Vec::new();
        let mut warnings = Vec::new();
        for decision in decisions {
            match decision {
                PromptDecision::Blocked { message } => {
                    return Ok(SubmitCheckReply::Block { message });
                }
                PromptDecision::Context(context) => blocks.push(element(
                    "dim-hooks",
                    &[("kind", "prompt-submit")],
                    &escaped(&[context]),
                )),
                PromptDecision::Unfinished(warning) => warnings.push(warning),
                PromptDecision::None => {}
            }
        }
        Ok(SubmitCheckReply::Proceed { blocks, warnings })
    }

    async fn run_ordered<T>(
        self: &Arc<Self>,
        handlers: &[HookHandler],
        payload: &JsonObject,
        fields: &EventFields,
        cancel: &CancellationToken,
        unload: Option<&CancellationToken>,
        decide: impl Fn(&HookHandler, &HookRun) -> (bool, T),
    ) -> Vec<T> {
        let mut running: Vec<HookHandler> = Vec::new();
        let mut tokens: Vec<CancellationToken> = Vec::new();
        let mut pending: Vec<PendingRun> = Vec::new();
        for handler in handlers {
            let mut stdin_fields = payload.clone();
            stdin_fields.insert(
                "dim_source".into(),
                Value::String(handler.source.to_string()),
            );
            let stdin = serde_json::to_vec(&Value::Object(stdin_fields)).unwrap_or_default();
            if handler.asynchronous {
                self.spawn_async(handler.clone(), stdin, fields.clone(), cancel.clone());
                continue;
            }
            let position = running.len();
            let token = cancel.child_token();
            tokens.push(token.clone());
            let owner = self.clone();
            let owned = handler.clone();
            let future_handler = owned.clone();
            let gate = unload.cloned();
            let fields = fields.clone();
            pending.push(Box::pin(async move {
                let result = owner
                    .run_one(&future_handler, stdin, &fields, &token, gate.as_ref())
                    .await;
                (position, result)
            }));
            running.push(owned);
        }
        let mut slots: Vec<Option<HookRun>> = (0..running.len()).map(|_| None).collect();
        let mut decisions = Vec::new();
        let mut stopped = None;
        for next in 0..running.len() {
            while slots[next].is_none() {
                let Some((position, result)) = next_run(&mut pending, unload).await else {
                    for (position, slot) in slots.iter_mut().enumerate().skip(next) {
                        if slot.is_none() {
                            *slot = Some(unloaded_run(&running[position]));
                        }
                    }
                    break;
                };
                slots[position] = Some(HookRun {
                    result,
                    on_failure: running[position].on_failure,
                    source: running[position].source.clone(),
                    callback_lifetime: running[position].callback_lifetime().cloned(),
                });
            }
            let run = slots[next].take().expect("the slot was just filled");
            let (stops, decision) = decide(&running[next], &run);
            decisions.push(decision);
            if stops {
                stopped = Some(next);
                break;
            }
        }
        if let Some(stopped) = stopped {
            for token in tokens.iter().skip(stopped + 1) {
                token.cancel();
            }
            pending.clear();
        }
        decisions
    }

    async fn run_prompt_handlers(
        self: &Arc<Self>,
        handlers: &[HookHandler],
        branch: &str,
        payload: &JsonObject,
        cancel: &CancellationToken,
        unload: Option<&CancellationToken>,
    ) -> Vec<PromptDecision> {
        let fields = EventFields::for_branch(branch);
        self.run_ordered(
            handlers,
            payload,
            &fields,
            cancel,
            unload,
            |handler, run| {
                let decision = prompt_decision(handler, run);
                let stops = matches!(decision, PromptDecision::Blocked { .. });
                (stops, decision)
            },
        )
        .await
    }

    async fn run_one(
        &self,
        handler: &HookHandler,
        stdin: Vec<u8>,
        fields: &EventFields,
        cancel: &CancellationToken,
        gate: Option<&CancellationToken>,
    ) -> HookResult {
        let started = Instant::now();
        if gate.is_some_and(|gate| gate.is_cancelled()) {
            return unloaded_run(handler).result;
        }
        if let HookExecution::Callback {
            lifetime, callback, ..
        } = &handler.execution
        {
            if lifetime.is_cancelled() {
                return HookResult::Retired;
            }
            let event = match handler.event {
                HookEvent::PreToolUse => CallbackHookEvent::PreToolUse,
                HookEvent::PostToolUse => CallbackHookEvent::PostToolUse,
                HookEvent::SessionStart => CallbackHookEvent::SessionStart,
                HookEvent::Stop => CallbackHookEvent::Stop,
                _ => {
                    let result = failed("callback hook event unsupported", &[]);
                    self.report(handler, &result, started.elapsed());
                    return result;
                }
            };
            let callback_event = self.callback_event(event, &handler.source, fields);
            let call_cancel = CancellationToken::new();
            let _cancel_guard = call_cancel.clone().drop_guard();
            let future = (callback)(
                callback_event,
                HookCallbackCancelled::new(call_cancel.clone()),
            );
            let timeout = tokio::time::sleep(handler.timeout);
            tokio::pin!(future);
            tokio::pin!(timeout);
            let result = tokio::select! {
                biased;
                _ = lifetime.cancelled() => {
                    call_cancel.cancel();
                    return HookResult::Retired;
                }
                _ = async {
                    match gate {
                        Some(gate) => gate.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    call_cancel.cancel();
                    return unloaded_run(handler).result;
                }
                _ = cancel.cancelled() => {
                    call_cancel.cancel();
                    failed("cancelled", &[])
                }
                _ = &mut timeout => {
                    call_cancel.cancel();
                    if lifetime.is_cancelled() {
                        return HookResult::Retired;
                    }
                    failed(timeout_reason(handler.timeout), &[])
                }
                reply = &mut future => {
                    if lifetime.is_cancelled() {
                        return HookResult::Retired;
                    }
                    match reply {
                        Ok(reply) => HookResult::Callback(reply),
                        Err(HostError::Cancelled(_))
                            if gate.is_some_and(CancellationToken::is_cancelled) =>
                        {
                            return unloaded_run(handler).result;
                        }
                        Err(HostError::Cancelled(_)) => failed("cancelled", &[]),
                        Err(error) => failed(error.to_string(), &[]),
                    }
                }
            };
            self.report(handler, &result, started.elapsed());
            #[cfg(feature = "testing")]
            super::testing::settle(Path::new(&self.config.cwd), &handler.source, &result);
            return result;
        }
        let Some(command) = handler.command(self.host.os == Os::Windows) else {
            let result = failed("hook command missing", &[]);
            self.report(handler, &result, started.elapsed());
            return result;
        };
        let env = match self.environment(handler) {
            Ok(env) => env,
            Err(reason) => {
                let result = failed(reason, &[]);
                self.report(handler, &result, started.elapsed());
                return result;
            }
        };
        let request = SpawnWithStdinRequest {
            command: command.into(),
            program: None,
            args: Vec::new(),
            cwd: self.config.cwd.clone(),
            env,
            remove_env_prefixes: Vec::new(),
            stdin: Some(STANDARD.encode(stdin)),
            timeout_ms: handler.timeout.as_millis() as u64,
            limits: OutputLimits {
                stdout: STDOUT_LIMIT_BYTES,
                stderr: STDERR_LIMIT_BYTES,
            },
        };
        let reply = match self
            .platform
            .spawn_with_stdin(request, cancelled_by(cancel, gate))
            .await
        {
            Ok(reply) => reply,
            Err(HostPlatformError::Cancelled) if gate.is_some_and(|gate| gate.is_cancelled()) => {
                return unloaded_run(handler).result;
            }
            Err(HostPlatformError::Cancelled) => return failed("cancelled", &[]),
            Err(error) => {
                let result = failed(error.to_string(), &[]);
                self.report(handler, &result, started.elapsed());
                return result;
            }
        };
        let stdout = STANDARD.decode(&reply.stdout).unwrap_or_default();
        let stderr = STANDARD.decode(&reply.stderr).unwrap_or_default();
        let result = match reply.status {
            SpawnWithStdinStatus::Exited => {
                if reply.stdout_truncated {
                    failed("stdout exceeded 64 KiB", &stderr)
                } else if reply.exit_code == Some(2) {
                    exit_two(handler.event, &stderr)
                } else if reply.exit_code == Some(0) {
                    HookResult::Success {
                        stdout: String::from_utf8_lossy_owned(stdout),
                    }
                } else {
                    failed(format!("exited with {}", exit_text(&reply)), &stderr)
                }
            }
            SpawnWithStdinStatus::Signaled => {
                failed(format!("exited with {}", exit_text(&reply)), &stderr)
            }
            SpawnWithStdinStatus::Cancelled if gate.is_some_and(|gate| gate.is_cancelled()) => {
                unloaded_run(handler).result
            }
            SpawnWithStdinStatus::Cancelled => failed("cancelled", &[]),
            SpawnWithStdinStatus::TimedOut => failed(
                format!("timed out after {}s", handler.timeout.as_secs()),
                &[],
            ),
        };
        self.report(handler, &result, started.elapsed());
        #[cfg(feature = "testing")]
        super::testing::settle(Path::new(&self.config.cwd), &handler.source, &result);
        result
    }

    fn report(&self, handler: &HookHandler, result: &HookResult, duration: Duration) {
        let HookResult::Failed { reason, stderr } = result else {
            return;
        };
        let message = match handler.execution {
            HookExecution::Command { .. } => "hook command failed",
            HookExecution::Callback { .. } => "hook callback failed",
        };
        tracing::warn!(
            source = %handler.source,
            event = handler.event.name(),
            reason = %reason,
            stderr = %stderr,
            duration_ms = duration.as_millis() as u64,
            "{message}"
        );
    }

    fn environment(
        &self,
        handler: &HookHandler,
    ) -> Result<std::collections::BTreeMap<String, Option<String>>, String> {
        let mut env: std::collections::BTreeMap<_, _> = MANAGED_ENV
            .into_iter()
            .map(|key| (key.to_owned(), None))
            .collect();
        let home = match super::hook_sources_home(&self.sources) {
            Some(home) => Some(
                home.to_str()
                    .ok_or_else(|| "DIMCODE_HOME is not UTF-8".to_owned())?
                    .to_owned(),
            ),
            None => None,
        };
        let plugin_root = match handler.plugin_root() {
            Some(root) => Some(
                root.to_str()
                    .ok_or_else(|| "DIM_PLUGIN_ROOT is not UTF-8".to_owned())?
                    .to_owned(),
            ),
            None => None,
        };
        for (key, value) in [
            ("DIM_PROJECT_DIR", Some(self.config.cwd.clone())),
            ("DIM_HOOK_EVENT", Some(handler.event.name().to_owned())),
            ("DIM_SESSION_ID", Some(self.session_id.clone())),
            ("DIMCODE_HOME", home),
            ("DIM_PLUGIN_ROOT", plugin_root),
        ] {
            env.insert(key.to_owned(), value);
        }
        Ok(env)
    }
}

fn cancelled_by(
    cancel: &CancellationToken,
    gate: Option<&CancellationToken>,
) -> crate::host::CancelledFn {
    let cancel = cancel.clone();
    let gate = gate.cloned();
    std::sync::Arc::new(move || {
        let cancel = cancel.clone();
        let gate = gate.clone();
        Box::pin(async move {
            match gate {
                Some(gate) => tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {}
                    _ = gate.cancelled() => {}
                },
                None => cancel.cancelled().await,
            }
            Ok(())
        })
    })
}

fn exit_text(reply: &SpawnWithStdinReply) -> String {
    match (reply.exit_code, &reply.signal) {
        (Some(code), _) => format!("exit status: {code}"),
        (_, Some(signal)) => format!("signal: {signal}"),
        _ => "unknown".to_owned(),
    }
}

fn failed(reason: impl Into<String>, stderr: &[u8]) -> HookResult {
    HookResult::Failed {
        reason: reason.into(),
        stderr: String::from_utf8_lossy(&stderr[..stderr.len().min(STDERR_LIMIT_BYTES)])
            .into_owned(),
    }
}

fn exit_two(event: HookEvent, stderr: &[u8]) -> HookResult {
    match event {
        HookEvent::SessionStart | HookEvent::Notification => failed("exited with 2", stderr),
        HookEvent::PreToolUse
        | HookEvent::UserPromptSubmit
        | HookEvent::PermissionRequest
        | HookEvent::PostToolUse
        | HookEvent::PostToolUseFailure
        | HookEvent::Stop => HookResult::Blocked {
            reason: String::from_utf8_lossy(stderr).into_owned(),
        },
    }
}

fn escaped(parts: &[String]) -> String {
    crate::context::block::text(&parts.join("\n"))
}

fn timeout_reason(timeout: Duration) -> String {
    let millis = timeout.as_millis();
    if millis > 0 && millis.is_multiple_of(1000) {
        format!("timed out after {}s", timeout.as_secs())
    } else {
        format!("timed out after {millis}ms")
    }
}

fn truncate_hook_output(
    text: &str,
    event: HookEvent,
    source: &HookSourceId,
    on_truncated: Option<&dyn Fn(HookTruncationEvent)>,
) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.len() <= CONTEXT_LIMIT_BYTES {
        return Some(text.to_owned());
    }
    let original_bytes = text.len();
    let suffix = format!(
        "\n[truncated by Dim: hook output was {original_bytes} bytes, limit is {CONTEXT_LIMIT_BYTES} bytes]"
    );
    let budget = CONTEXT_LIMIT_BYTES.saturating_sub(suffix.len());
    let mut end = budget.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    tracing::warn!(
        source = %source,
        event = event.name(),
        bytes = original_bytes,
        limit_bytes = CONTEXT_LIMIT_BYTES,
        "hook output truncated"
    );
    if let Some(record) = on_truncated {
        record(HookTruncationEvent {
            source: source.clone(),
            event: event.name().to_owned(),
            bytes: original_bytes,
            limit_bytes: CONTEXT_LIMIT_BYTES,
        });
    }
    let mut truncated = String::with_capacity(end + suffix.len());
    truncated.push_str(&text[..end]);
    truncated.push_str(&suffix);
    debug_assert!(truncated.len() <= CONTEXT_LIMIT_BYTES);
    Some(truncated)
}

fn capped(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.len() <= CONTEXT_LIMIT_BYTES {
        return Some(text.to_owned());
    }
    let mut end = CONTEXT_LIMIT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(text[..end].to_owned())
}

fn contribution_text(event: HookEvent, run: &HookRun, report_ignored: bool) -> Option<String> {
    if run.is_retired() {
        return None;
    }
    let text = match &run.result {
        HookResult::Failed { .. } | HookResult::Retired => return None,
        HookResult::Blocked { reason } => reason.clone(),
        HookResult::Callback(reply) => {
            let mut parts: Vec<&str> = Vec::new();
            let blocking = matches!(
                event,
                HookEvent::PostToolUse | HookEvent::PostToolUseFailure
            );
            if blocking
                && matches!(
                    reply.decision,
                    Some(HookCallbackDecision::Block | HookCallbackDecision::Deny)
                )
                && let Some(reason) = reply.reason.as_deref()
            {
                parts.push(reason);
            }
            if let Some(context) = reply.additional_context.as_deref() {
                parts.push(context);
            }
            parts.join("\n")
        }
        HookResult::Success { stdout } => {
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                return None;
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(Value::Object(object)) => {
                    if report_ignored {
                        report_ignored_fields(&object);
                    }
                    let mut parts: Vec<&str> = Vec::new();
                    let blocking = matches!(
                        event,
                        HookEvent::PostToolUse | HookEvent::PostToolUseFailure
                    );
                    if blocking
                        && object.get("decision").and_then(Value::as_str) == Some("block")
                        && let Some(reason) = object.get("reason").and_then(Value::as_str)
                    {
                        parts.push(reason);
                    }
                    if let Some(context) = object
                        .get("hookSpecificOutput")
                        .and_then(|output| output.get("additionalContext"))
                        .and_then(Value::as_str)
                    {
                        parts.push(context);
                    }
                    parts.join("\n")
                }
                _ if event == HookEvent::SessionStart => trimmed.to_owned(),
                _ => return None,
            }
        }
    };
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn has_contribution(event: HookEvent, run: &HookRun) -> bool {
    contribution_text(event, run, false).is_some()
}

fn contribution_of(
    event: HookEvent,
    run: &HookRun,
    on_truncated: Option<&dyn Fn(HookTruncationEvent)>,
) -> Option<String> {
    let text = contribution_text(event, run, true)?;
    truncate_hook_output(&text, event, &run.source, on_truncated)
}

#[derive(Default)]
enum StopDecision {
    #[default]
    Allow,
    Block {
        reason: Option<String>,
    },
}

#[derive(Default)]
struct StopOutput {
    decision: StopDecision,
    context: Option<String>,
}

impl StopOutput {
    fn is_blocked(&self) -> bool {
        matches!(self.decision, StopDecision::Block { .. })
    }

    fn block_reason(&self) -> Option<&str> {
        match &self.decision {
            StopDecision::Allow => None,
            StopDecision::Block { reason } => reason.as_deref(),
        }
    }
}

fn stop_output(run: &HookRun) -> StopOutput {
    if run.is_retired() {
        return StopOutput::default();
    }
    match &run.result {
        HookResult::Retired => StopOutput::default(),
        HookResult::Failed { .. } if run.on_failure == OnFailure::Block => StopOutput {
            decision: StopDecision::Block {
                reason: Some(format!("Hook {} did not finish", run.source)),
            },
            context: None,
        },
        HookResult::Failed { .. } => StopOutput::default(),
        HookResult::Blocked { reason } => StopOutput {
            decision: StopDecision::Block {
                reason: capped(reason),
            },
            context: None,
        },
        HookResult::Callback(reply) => {
            let decision = if matches!(
                reply.decision,
                Some(HookCallbackDecision::Block | HookCallbackDecision::Deny)
            ) {
                StopDecision::Block {
                    reason: reply.reason.as_deref().and_then(capped),
                }
            } else {
                StopDecision::Allow
            };
            let context = reply.additional_context.as_deref().and_then(capped);
            StopOutput { decision, context }
        }
        HookResult::Success { stdout } => {
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                return StopOutput::default();
            }
            let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed) else {
                return StopOutput::default();
            };
            report_ignored_fields(&object);
            let decision = if object.get("decision").and_then(Value::as_str) == Some("block") {
                StopDecision::Block {
                    reason: object
                        .get("reason")
                        .and_then(Value::as_str)
                        .and_then(capped),
                }
            } else {
                StopDecision::Allow
            };
            let context = object
                .get("hookSpecificOutput")
                .and_then(|output| output.get("additionalContext"))
                .and_then(Value::as_str)
                .and_then(capped);
            StopOutput { decision, context }
        }
    }
}

fn prompt_text(user: Option<&UserInput>) -> String {
    user.map(|user| {
        user.content
            .iter()
            .filter_map(ContentBlock::text)
            .collect::<Vec<_>>()
            .join("\n")
    })
    .unwrap_or_default()
}

fn mode_name(mode: InputMode) -> &'static str {
    match mode {
        InputMode::Queue => "queue",
        InputMode::Steer => "steer",
        InputMode::Append => "append",
    }
}

const UNLOADED: &str = "Hooks was unloaded";

fn unloaded_run(handler: &HookHandler) -> HookRun {
    HookRun {
        result: HookResult::Failed {
            reason: UNLOADED.into(),
            stderr: String::new(),
        },
        on_failure: handler.on_failure,
        source: handler.source.clone(),
        callback_lifetime: handler.callback_lifetime().cloned(),
    }
}

async fn next_run(
    pending: &mut Vec<PendingRun>,
    unload: Option<&CancellationToken>,
) -> Option<(usize, HookResult)> {
    let batch = std::mem::take(pending);
    let mut waiting = std::pin::pin!(futures_util::future::select_all(batch));
    let mut unloading = std::pin::pin!(async {
        match unload {
            Some(unload) => unload.cancelled().await,
            None => std::future::pending().await,
        }
    });
    tokio::select! {
        biased;
        ((position, result), _, rest) = &mut waiting => {
            *pending = rest;
            Some((position, result))
        }
        _ = &mut unloading => None,
    }
}

fn unfinished(source: &HookSourceId, reason: &str) -> String {
    format!("Hook {source} did not finish: {reason}")
}

enum PromptDecision {
    Blocked { message: String },
    Context(String),
    Unfinished(String),
    None,
}

fn prompt_decision(handler: &HookHandler, run: &HookRun) -> PromptDecision {
    let blocked = |reason: &str| PromptDecision::Blocked {
        message: hook_message(&handler.source, reason),
    };
    match &run.result {
        HookResult::Blocked { reason } => blocked(reason),
        HookResult::Callback(_) | HookResult::Retired => PromptDecision::None,
        HookResult::Failed { .. } if run.on_failure == OnFailure::Block => {
            PromptDecision::Blocked {
                message: format!("Hook {} did not finish", handler.source),
            }
        }
        HookResult::Failed { reason, .. } => {
            PromptDecision::Unfinished(unfinished(&handler.source, reason))
        }
        HookResult::Success { stdout } => {
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                return PromptDecision::None;
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(Value::Object(object)) => {
                    report_ignored_fields(&object);
                    if object.get("decision").and_then(Value::as_str) == Some("block") {
                        let reason = object
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        return blocked(reason);
                    }
                    object
                        .get("hookSpecificOutput")
                        .and_then(|output| output.get("additionalContext"))
                        .and_then(Value::as_str)
                        .and_then(capped)
                        .map_or(PromptDecision::None, PromptDecision::Context)
                }
                _ => capped(trimmed).map_or(PromptDecision::None, PromptDecision::Context),
            }
        }
    }
}

fn hook_message(source: &HookSourceId, reason: &str) -> String {
    format!("Hook {}: {}", source, reason.trim())
}

fn advice_of(run: &HookRun) -> AdviceReply {
    if run.is_retired() {
        return AdviceReply::None;
    }
    let named = |reason: &str| hook_message(&run.source, &capped(reason).unwrap_or_default());
    match &run.result {
        HookResult::Retired => AdviceReply::None,
        HookResult::Blocked { reason } => AdviceReply::Deny {
            reason: named(reason),
        },
        HookResult::Callback(reply) => match reply.decision {
            Some(HookCallbackDecision::Deny | HookCallbackDecision::Block) => AdviceReply::Deny {
                reason: named(reply.reason.as_deref().unwrap_or_default()),
            },
            Some(HookCallbackDecision::Ask) => AdviceReply::Ask {
                reason: named(reply.reason.as_deref().unwrap_or_default()),
            },
            Some(HookCallbackDecision::Allow | HookCallbackDecision::Approve) => AdviceReply::Allow,
            Some(HookCallbackDecision::Defer) | None => AdviceReply::None,
        },
        HookResult::Failed { .. } if run.on_failure == OnFailure::Block => AdviceReply::Deny {
            reason: format!("Hook {} did not finish", run.source),
        },
        HookResult::Failed { .. } => AdviceReply::None,
        HookResult::Success { stdout } => {
            let trimmed = stdout.trim();
            if trimmed.is_empty() {
                return AdviceReply::None;
            }
            let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed) else {
                return AdviceReply::None;
            };
            report_ignored_fields(&object);
            let reason = object
                .get("hookSpecificOutput")
                .and_then(|output| output.get("permissionDecisionReason"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let specific = object
                .get("hookSpecificOutput")
                .and_then(|output| output.get("permissionDecision"))
                .and_then(Value::as_str);
            match specific {
                Some("deny") => AdviceReply::Deny {
                    reason: named(reason),
                },
                Some("ask") => AdviceReply::Ask {
                    reason: named(reason),
                },
                Some("allow") => AdviceReply::Allow,
                Some("defer") => AdviceReply::None,
                _ => match object.get("decision").and_then(Value::as_str) {
                    Some("block") => AdviceReply::Deny {
                        reason: named(
                            object
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or_default(),
                        ),
                    },
                    Some("approve") => AdviceReply::Allow,
                    _ => AdviceReply::None,
                },
            }
        }
    }
}

const IGNORED_OUTPUT: [&str; 10] = [
    "updatedInput",
    "updatedPermissions",
    "updatedToolOutput",
    "message",
    "continue",
    "stopReason",
    "suppressOutput",
    "systemMessage",
    "initialUserMessage",
    "sessionTitle",
];

fn report_ignored_fields(object: &serde_json::Map<String, Value>) {
    let named_in = |object: &serde_json::Map<String, Value>| {
        IGNORED_OUTPUT
            .into_iter()
            .filter(|name| object.contains_key(*name))
            .collect::<Vec<_>>()
    };
    let mut named = named_in(object);
    if let Some(Value::Object(output)) = object.get("hookSpecificOutput") {
        named.extend(named_in(output));
    }
    if !named.is_empty() {
        tracing::warn!(
            fields = %named.join(","),
            "hook output fields ignored"
        );
    }
}

fn permission_decision(run: &HookRun) -> Option<ApprovalDecision> {
    let stdout = match &run.result {
        HookResult::Success { stdout } => stdout,
        HookResult::Blocked { .. } | HookResult::Callback(_) | HookResult::Retired => return None,
        HookResult::Failed { .. } => {
            return (run.on_failure == OnFailure::Block).then_some(ApprovalDecision::Deny);
        }
    };
    let value: Value = serde_json::from_str(stdout.trim()).ok()?;
    if let Value::Object(object) = &value {
        report_ignored_fields(object);
    }
    match value
        .pointer("/hookSpecificOutput/decision/behavior")
        .and_then(Value::as_str)?
    {
        "allow" => Some(ApprovalDecision::Allow),
        "deny" => Some(ApprovalDecision::Deny),
        _ => None,
    }
}

struct PromptSubmitCheck {
    runtime: Arc<HooksRuntime>,
}
impl PromptSubmitCheck {
    async fn check(
        &self,
        request: SubmitCheckRequest,
        cancelled: CheckCancelled,
    ) -> Result<SubmitCheckReply, HostError> {
        let cancel = cancelled.token();
        self.runtime.submit_check(&request, &cancel).await
    }
}

pub struct HooksSessionPlugin {
    sources: Key<HookSources>,
    platform: Key<HostPlatform>,
    config: Key<SessionScope>,
    lifecycle: Key<SessionScope>,
    checks: Key<SubmitChecks>,
    runtime: Key<HooksRuntime>,
}
impl HooksSessionPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            sources: names.key()?,
            platform: names.key()?,
            config: names.key()?,
            lifecycle: names.key()?,
            checks: names.key()?,
            runtime: names.key()?,
        })
    }
}
impl DynPlugin for HooksSessionPlugin {
    fn name(&self) -> &str {
        "HooksSession"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.sources.erase(),
            self.platform.erase(),
            self.config.erase(),
            self.lifecycle.erase(),
            self.checks.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let sources = ctx.require_at(&self.sources)?;
            let platform = ctx.require_at(&self.platform)?;
            let host = platform
                .info()
                .await
                .map_err(|error| rutis::Error::msg(error.to_string()))?;
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let checks = ctx.require_at(&self.checks)?;
            let runtime = Arc::new(HooksRuntime {
                sources,
                platform,
                host,
                config,
                session_id: lifecycle.session_id(),
                cancel: ctx.cancellation_token(),
                tasks: TaskTracker::new(),
            });
            let closing = runtime.clone();
            ctx.effect(move || async move {
                closing.tasks.close();
                closing.tasks.wait().await;
                Ok(())
            })?;
            let check = Arc::new(PromptSubmitCheck {
                runtime: runtime.clone(),
            });
            checks.register(ctx, "hooks".to_owned(), move |request, cancelled| {
                let check = check.clone();
                Box::pin(async move { check.check(request, cancelled).await })
            })?;
            ctx.provide_at(self.runtime.clone(), runtime)?;
            Ok(Effect::Done)
        })
    }
}

enum Job {
    ToolResults {
        trigger: u64,
        data: ToolResultData,
        bound: Vec<ToolDefinition>,
    },
    Stop {
        trigger: u64,
        start: Option<u64>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Validity {
    Branch,
    Unstarted,
}

#[derive(Default)]
struct View {
    last: u64,
    interrupted: u64,
    consumed: u64,
    turn_start: Option<u64>,
    started: bool,
}

fn alias(
    name: &str,
    risk: Option<&str>,
    server: Option<&str>,
    original: Option<&str>,
) -> Vec<String> {
    if let (Some(server), Some(original)) = (server, original) {
        return vec![
            format!("mcp__{server}__{original}"),
            crate::tool_registry::mcp_names::legacy(server, original),
        ];
    }
    match (name, risk) {
        (_, Some("execute_process")) => vec!["Bash".into()],
        ("read", _) => vec!["Read".into()],
        ("write", _) => vec!["Write".into()],
        ("edit", _) => vec!["Edit".into()],
        ("glob", _) => vec!["Glob".into()],
        ("grep", _) => vec!["Grep".into()],
        _ => Vec::new(),
    }
}

fn tool_aliases<'a>(
    tools: impl IntoIterator<Item = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>)>,
    selected: impl Fn(&str, &str, &str) -> bool,
) -> HashMap<String, Vec<String>> {
    let mut declarations = Vec::new();
    let mut seen = HashSet::new();
    for tool in tools {
        if seen.insert(tool.0) {
            declarations.push(tool);
        }
    }
    let mut owners: HashMap<(&str, &str), HashSet<&str>> = HashMap::new();
    for (name, _, server, original) in &declarations {
        if let (Some(server), Some(original)) = (server, original) {
            owners.entry((server, original)).or_default().insert(name);
        }
    }
    declarations
        .into_iter()
        .filter_map(|(name, risk, server, original)| {
            if let (Some(server), Some(original)) = (server, original)
                && owners
                    .get(&(server, original))
                    .is_some_and(|owners| owners.len() > 1)
            {
                return None;
            }
            if let (Some(server), Some(original)) = (server, original)
                && !selected(name, server, original)
            {
                return None;
            }
            let values = alias(name, risk, server, original);
            (!values.is_empty()).then(|| (name.to_owned(), values))
        })
        .collect()
}

#[derive(Default)]
struct Pending {
    tokens: Mutex<HashMap<String, CancellationToken>>,
}

impl Pending {
    fn register(&self, approval_id: &str, parent: &CancellationToken) -> CancellationToken {
        let cancel = parent.child_token();
        self.tokens
            .lock()
            .unwrap()
            .insert(approval_id.to_owned(), cancel.clone());
        cancel
    }

    fn finish(&self, approval_id: &str) {
        self.tokens.lock().unwrap().remove(approval_id);
    }

    fn cancel(&self, approval_id: &str) {
        if let Some(cancel) = self.tokens.lock().unwrap().remove(approval_id) {
            cancel.cancel();
        }
    }
}

struct Branch {
    runtime: Arc<HooksRuntime>,
    timeline: Arc<Timeline>,
    approval: Arc<Approval>,
    binding: Arc<ToolBinding>,
    registry: Arc<ToolRegistry>,
    dispatcher: Arc<Dispatcher>,
    lifecycle: Arc<BranchLifecycle>,
    branch_id: String,
    view: Mutex<View>,
    jobs: mpsc::UnboundedSender<Job>,
    pending: Pending,
    cancel: CancellationToken,
    tasks: TaskTracker,
}

impl Branch {
    async fn aliases(
        &self,
        through: u64,
    ) -> dim_agent_runtime::Result<Option<HashMap<String, Vec<String>>>> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through: Some(through),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["context/configured".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: [
                            "data.settings.tools[].name",
                            "data.settings.tools[].risk",
                            "data.settings.tools[].metadata.mcpServerId",
                            "data.settings.tools[].metadata.mcpOriginalToolName",
                        ]
                        .map(String::from)
                        .to_vec(),
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("tool alias fields")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        let [names, risks, servers, originals] =
            <[_; 4]>::try_from(row.values).expect("four tool alias fields");
        let names = match names {
            QueryValue::Missing => return Ok(None),
            QueryValue::Elements { values } => values,
            _ => unreachable!("optional adopted tool array"),
        };
        let (
            QueryValue::Elements { values: risks },
            QueryValue::Elements { values: servers },
            QueryValue::Elements { values: originals },
        ) = (risks, servers, originals)
        else {
            unreachable!("tool arrays retain their shape")
        };
        let text = |value: QueryValue| match value {
            QueryValue::Missing => None,
            QueryValue::Value {
                value: Value::String(value),
            } => Some(value),
            _ => unreachable!("optional tool alias string"),
        };
        let mut tools = Vec::new();
        for (((name, risk), server), original) in
            names.into_iter().zip(risks).zip(servers).zip(originals)
        {
            let QueryValue::Value {
                value: Value::String(name),
            } = name
            else {
                unreachable!("tool name")
            };
            tools.push((name, text(risk), text(server), text(original)));
        }
        Ok(Some(tool_aliases(
            tools.iter().map(|(name, risk, server, original)| {
                (
                    name.as_str(),
                    risk.as_deref(),
                    server.as_deref(),
                    original.as_deref(),
                )
            }),
            |name, server, original| self.binding.origin_selects(server, original, name),
        )))
    }

    async fn bound_aliases(
        &self,
        request_id: &str,
        through: u64,
        bound: &[ToolDefinition],
    ) -> dim_agent_runtime::Result<Option<HashMap<String, Vec<String>>>> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through: Some(through),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["model/call".into()],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "data.request_id".into(),
                                },
                                values: vec![request_id.into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Fields {
                        fields: ["data.request.tools", "data.configuration"]
                            .map(String::from)
                            .to_vec(),
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("bound request declarations")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        let [tools, configuration] = <[_; 2]>::try_from(row.values).expect("two request fields");
        let tools: Option<Vec<ToolDefinition>> = match tools {
            QueryValue::Missing => None,
            QueryValue::Value { value } => {
                serde_json::from_value(value).expect("request tools follow their event contract")
            }
            QueryValue::Elements { .. } => unreachable!("request tools are one array"),
        };
        let configuration: Option<PromptReference> = match configuration {
            QueryValue::Missing => None,
            QueryValue::Value { value } => serde_json::from_value(value)
                .expect("the configuration reference follows its event contract"),
            QueryValue::Elements { .. } => unreachable!("one configuration reference"),
        };
        let declared = match configuration {
            Some(configuration) => self.configured_tools(&configuration, through).await?,
            None => None,
        };
        fn fields(tool: &ToolDefinition) -> (&str, Option<&str>, Option<&str>, Option<&str>) {
            (
                tool.name.as_str(),
                tool.risk.as_deref(),
                tool.metadata
                    .as_ref()
                    .and_then(|metadata| metadata.mcp_server_id.as_deref()),
                tool.metadata
                    .as_ref()
                    .and_then(|metadata| metadata.mcp_original_tool_name.as_deref()),
            )
        }
        Ok(Some(tool_aliases(
            tools
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(fields)
                .chain(bound.iter().map(fields))
                .chain(declared.as_deref().unwrap_or_default().iter().map(fields)),
            |name, server, original| match self.binding.legacy_alias(request_id, name) {
                crate::tool_registry::mcp_names::LegacyAlias::Unique(_) => true,
                crate::tool_registry::mcp_names::LegacyAlias::Ambiguous(_) => false,
                crate::tool_registry::mcp_names::LegacyAlias::None => {
                    self.binding.origin_selects(server, original, name)
                }
            },
        )))
    }

    async fn configured_tools(
        &self,
        configuration: &PromptReference,
        through: u64,
    ) -> dim_agent_runtime::Result<Option<Vec<ToolDefinition>>> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                from: None,
                through: Some(through),
                include_publishing: false,
                query: QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["context/configured".into()],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "data.revision".into(),
                                },
                                values: vec![configuration.revision.clone().into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["data.settings.tools".into()],
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("configured tool declarations")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        let Some(QueryValue::Value { value }) = row.values.into_iter().next() else {
            return Ok(None);
        };
        Ok(serde_json::from_value(value).expect("configured tools follow their event contract"))
    }

    async fn tool_aliases(
        &self,
        request_id: Option<&str>,
        trigger: u64,
        bound: &[ToolDefinition],
    ) -> dim_agent_runtime::Result<Option<HashMap<String, Vec<String>>>> {
        if let Some(request_id) = request_id
            && let Some(aliases) = self.bound_aliases(request_id, trigger, bound).await?
        {
            return Ok(Some(aliases));
        }
        self.aliases(trigger).await
    }

    fn alias(&self, aliases: &Option<HashMap<String, Vec<String>>>, name: &str) -> Vec<String> {
        if let Some(aliases) = aliases {
            return aliases.get(name).cloned().unwrap_or_default();
        }
        self.registry
            .declarations()
            .tools
            .into_iter()
            .find(|tool| tool.name == name)
            .map(|tool| {
                alias(
                    &tool.name,
                    tool.risk.as_deref(),
                    tool.metadata
                        .as_ref()
                        .and_then(|m| m.mcp_server_id.as_deref()),
                    tool.metadata
                        .as_ref()
                        .and_then(|m| m.mcp_original_tool_name.as_deref()),
                )
            })
            .unwrap_or_default()
    }

    async fn session_started(&self, through: u64) -> dim_agent_runtime::Result<bool> {
        let mut request = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["turn/start".into()],
                }),
                select: QuerySelect::Exists,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: None,
        };
        let QueryOutput::Exists { exists } = self.timeline.query(request.clone()).await?.result
        else {
            unreachable!("turn existence")
        };
        if exists {
            return Ok(true);
        }
        request.query.filter = Some(QueryFilter::And {
            conditions: vec![
                QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["input/message".into()],
                },
                QueryFilter::Not {
                    condition: Box::new(QueryFilter::Present {
                        value: QueryOperand::Field {
                            path: "data.handover".into(),
                        },
                    }),
                },
                QueryFilter::Not {
                    condition: Box::new(QueryFilter::Exists {
                        condition: Box::new(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    values: vec!["input/consumed".into(), "input/deleted".into()],
                                },
                                QueryFilter::Compare {
                                    left: QueryOperand::Field {
                                        path: "data.input_id".into(),
                                    },
                                    comparison: QueryComparison::Eq,
                                    right: QueryOperand::Outer { path: "id".into() },
                                },
                            ],
                        }),
                    }),
                },
                QueryFilter::Any {
                    field: "data.blocks".into(),
                    condition: Box::new(QueryFilter::Prefix {
                        value: QueryOperand::Element { path: "key".into() },
                        prefix: SESSION_START_KEY.into(),
                    }),
                },
            ],
        });
        request.query.select = QuerySelect::Fields {
            fields: vec!["id".into()],
        };
        request.query.pick = Some(QueryPick::First);
        request.page = Some(QueryPage {
            limit: NonZeroU64::MIN,
            after: None,
        });
        let QueryOutput::Rows { rows } = self.timeline.query(request).await?.result else {
            unreachable!("startup input identity")
        };
        Ok(!rows.is_empty())
    }

    async fn operator_consumed(&self, after: u64, through: u64) -> dim_agent_runtime::Result<bool> {
        if after >= through {
            return Ok(false);
        }
        #[cfg(feature = "testing")]
        super::testing::wait_operator_consumed(Path::new(&self.runtime.config.cwd)).await;
        let mut request = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: Some(TimelinePosition {
                branch_id: self.branch_id.clone(),
                sequence: after + 1,
            }),
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["input/consumed".into()],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["data.input_id".into()],
                },
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(128).unwrap(),
                after: None,
            }),
        };
        loop {
            let reply = self.timeline.query(request.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("consumed input identities")
            };
            let ids: Vec<Value> = rows
                .into_iter()
                .map(|row| {
                    let QueryValue::Value { value } =
                        row.values.into_iter().next().expect("input_id")
                    else {
                        unreachable!("consumed input id")
                    };
                    value
                })
                .collect();
            if !ids.is_empty() {
                let found = self
                    .timeline
                    .query(TimelineQuery {
                        scope: TimelineQueryScope::Branch,
                        from: None,
                        through: Some(through),
                        include_publishing: true,
                        query: QuerySpec {
                            filter: Some(QueryFilter::And {
                                conditions: vec![
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "kind".into(),
                                        },
                                        values: vec!["input/message".into()],
                                    },
                                    QueryFilter::In {
                                        value: QueryOperand::Field { path: "id".into() },
                                        values: ids,
                                    },
                                    QueryFilter::Present {
                                        value: QueryOperand::Field {
                                            path: "data.user".into(),
                                        },
                                    },
                                    QueryFilter::Not {
                                        condition: Box::new(QueryFilter::Prefix {
                                            value: QueryOperand::Field {
                                                path: "data.blocks[0].text".into(),
                                            },
                                            prefix: "<dim-".into(),
                                        }),
                                    },
                                ],
                            }),
                            select: QuerySelect::Fields {
                                fields: vec!["id".into()],
                            },
                            group_by: vec![],
                            pick: Some(QueryPick::First),
                            order_by: vec![],
                        },
                        page: Some(QueryPage {
                            limit: NonZeroU64::MIN,
                            after: None,
                        }),
                    })
                    .await?;
                let QueryOutput::Rows { rows } = found.result else {
                    unreachable!("operator input identity")
                };
                if !rows.is_empty() {
                    return Ok(true);
                }
            }
            let Some(next) = reply.next else {
                return Ok(false);
            };
            request.page.as_mut().unwrap().after = Some(next);
        }
    }

    async fn follow_up_round(
        &self,
        trigger: u64,
        start: Option<u64>,
    ) -> dim_agent_runtime::Result<u32> {
        let mut request = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(trigger),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["turn/start".into()],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["position.sequence".into()],
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        };
        let start = match start {
            Some(start) => start,
            None => {
                let QueryOutput::Rows { rows } = self.timeline.query(request.clone()).await?.result
                else {
                    unreachable!("turn position")
                };
                let row = rows.into_iter().next().ok_or_else(|| {
                    AgentError::fault("HooksBranch", "completed turn has no start")
                })?;
                let QueryValue::Value { value } = &row.values[0] else {
                    unreachable!("turn position")
                };
                value.as_u64().expect("turn sequence")
            }
        };
        request.from = Some(TimelinePosition {
            branch_id: self.branch_id.clone(),
            sequence: start,
        });
        request.query.filter = Some(QueryFilter::In {
            value: QueryOperand::Field {
                path: "kind".into(),
            },
            values: vec!["step/model-start".into()],
        });
        request.query.pick = Some(QueryPick::First);
        let QueryOutput::Rows { rows } = self.timeline.query(request.clone()).await?.result else {
            unreachable!("first request position")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(0);
        };
        let QueryValue::Value { value } = &row.values[0] else {
            unreachable!("first request position")
        };
        let first = value.as_u64().expect("request sequence");
        request.from.as_mut().unwrap().sequence = start + 1;
        request.through = Some(first - 1);
        request.query.filter = Some(QueryFilter::In {
            value: QueryOperand::Field {
                path: "kind".into(),
            },
            values: vec!["input/consumed".into()],
        });
        request.query.select = QuerySelect::Fields {
            fields: vec!["data.input_id".into()],
        };
        request.query.pick = None;
        request.page.as_mut().unwrap().limit = NonZeroU64::new(128).unwrap();
        let mut round = 0;
        loop {
            let reply = self.timeline.query(request.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("first request input identities")
            };
            let ids: Vec<Value> = rows
                .into_iter()
                .map(|row| {
                    let QueryValue::Value { value } =
                        row.values.into_iter().next().expect("input_id")
                    else {
                        unreachable!("consumed input id")
                    };
                    value
                })
                .collect();
            if !ids.is_empty() {
                let inputs = self
                    .timeline
                    .query(TimelineQuery {
                        scope: TimelineQueryScope::Branch,
                        from: None,
                        through: Some(first),
                        include_publishing: true,
                        query: QuerySpec {
                            filter: Some(QueryFilter::And {
                                conditions: vec![
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "kind".into(),
                                        },
                                        values: vec!["input/message".into()],
                                    },
                                    QueryFilter::In {
                                        value: QueryOperand::Field { path: "id".into() },
                                        values: ids,
                                    },
                                    QueryFilter::Prefix {
                                        value: QueryOperand::Field {
                                            path: "data.blocks[0].text".into(),
                                        },
                                        prefix: "<dim-hooks kind=\"follow-up\">".into(),
                                    },
                                ],
                            }),
                            select: QuerySelect::Fields {
                                fields: vec!["tags".into()],
                            },
                            group_by: vec![],
                            pick: None,
                            order_by: vec![],
                        },
                        page: Some(QueryPage {
                            limit: NonZeroU64::new(128).unwrap(),
                            after: None,
                        }),
                    })
                    .await?;
                let QueryOutput::Rows { rows } = inputs.result else {
                    unreachable!("follow-up tags")
                };
                for row in rows {
                    let tags = match &row.values[0] {
                        QueryValue::Missing => return Ok(STOP_FOLLOW_UP_LIMIT),
                        QueryValue::Value {
                            value: Value::Array(tags),
                        } => tags,
                        _ => unreachable!("input envelope tags"),
                    };
                    let mut stored_round = None;
                    for tag in tags {
                        let Some(value) = tag
                            .as_str()
                            .expect("tag string")
                            .strip_prefix(FOLLOW_UP_TAG)
                        else {
                            continue;
                        };
                        stored_round = Some(match value {
                            "1" => 1,
                            "2" => 2,
                            "3" => 3,
                            _ => {
                                return Err(AgentError::fault(
                                    "HooksBranch",
                                    "invalid Stop continuation round",
                                ));
                            }
                        });
                    }
                    round = round.max(stored_round.unwrap_or(STOP_FOLLOW_UP_LIMIT));
                }
            }
            let Some(next) = reply.next else {
                return Ok(round);
            };
            request.page.as_mut().unwrap().after = Some(next);
        }
    }

    fn fold(self: &Arc<Self>, event: &AgentEvent) {
        let bound = match &event.kind {
            EventKind::ToolResult(data) => self.binding.bound_definitions(&data.request_id).ok(),
            EventKind::ApprovalRequest(data) => match &data.source {
                ApprovalSource::Tool { request_id, .. } => {
                    self.binding.bound_definitions(request_id).ok()
                }
                _ => None,
            },
            _ => None,
        };
        let mut view = self.view.lock().unwrap();
        view.last = event.sequence;
        let job = match &event.kind {
            EventKind::StopInterrupt(_) => {
                view.interrupted = event.sequence;
                None
            }
            EventKind::InputConsumed(_) => {
                view.consumed = event.sequence;
                None
            }
            EventKind::TurnStart(_) => {
                view.started = true;
                view.turn_start = Some(event.sequence);
                None
            }
            EventKind::TurnEnd(data) => {
                let start = view.turn_start.take();
                matches!(data.outcome, TurnOutcome::Completed { .. }).then_some(Job::Stop {
                    trigger: event.sequence,
                    start,
                })
            }
            EventKind::ToolResult(data) => Some(Job::ToolResults {
                trigger: event.sequence,
                data: data.clone(),
                bound: bound.unwrap_or_default(),
            }),
            EventKind::ApprovalRespond(data) => {
                self.pending.cancel(&data.approval_id);
                None
            }
            EventKind::ApprovalCancelled(data) => {
                self.pending.cancel(&data.approval_id);
                None
            }
            EventKind::ApprovalRequest(data) => {
                let cancel = self.pending.register(&data.approval_id, &self.cancel);
                let owner = self.clone();
                let data = data.clone();
                let trigger = event.sequence;
                let bound = bound.unwrap_or_default();
                self.tasks.spawn(async move {
                    let id = data.approval_id.clone();
                    if !owner.lifecycle.activated().await {
                        owner.pending.finish(&id);
                        return;
                    }
                    let result = owner.approval(data, trigger, cancel, bound).await;
                    owner.pending.finish(&id);
                    if let Err(error) = result
                        && !owner.cancel.is_cancelled()
                    {
                        owner.dispatcher.fail(error.into());
                    }
                });
                None
            }
            _ => None,
        };
        drop(view);
        if let Some(job) = job {
            let _ = self.jobs.send(job);
        }
    }

    async fn drain(self: Arc<Self>, mut jobs: mpsc::UnboundedReceiver<Job>) {
        loop {
            let job = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return,
                job = jobs.recv() => match job {
                    Some(job) => job,
                    None => return,
                },
            };
            let result = match job {
                Job::ToolResults {
                    trigger,
                    data,
                    bound,
                } => self.post_tools(trigger, data, &bound).await,
                Job::Stop { trigger, start } => self.stop(trigger, start).await,
            };
            if let Err(error) = result
                && !self.cancel.is_cancelled()
            {
                self.dispatcher.fail(error.into());
                return;
            }
        }
    }

    async fn start_session(self: &Arc<Self>) -> dim_agent_runtime::Result<()> {
        if self.branch_id != ROOT_BRANCH_ID {
            return Ok(());
        }
        let trigger = {
            let view = self.view.lock().unwrap();
            if view.started {
                return Ok(());
            }
            view.last
        };
        let Some(snapshot) = self.runtime.snapshot().await else {
            return Ok(());
        };
        let matching = self
            .runtime
            .matching(&snapshot, HookEvent::SessionStart, None, &[]);
        if matching.is_empty() || self.session_started(trigger).await? {
            return Ok(());
        }
        let mut payload = self
            .runtime
            .payload(HookEvent::SessionStart, &self.branch_id);
        payload.insert("source".into(), Value::String("startup".into()));
        let fields = EventFields {
            branch: self.branch_id.clone(),
            source: Some("startup".into()),
            ..EventFields::default()
        };
        let runs = self
            .runtime
            .run(&matching, &payload, &fields, &self.cancel)
            .await;
        if runs
            .iter()
            .any(|run| has_contribution(HookEvent::SessionStart, run))
        {
            self.write(
                trigger,
                InputMode::Append,
                Validity::Unstarted,
                Vec::new(),
                || {
                    runs.iter()
                        .enumerate()
                        .filter_map(|(index, run)| {
                            let context =
                                self.runtime.contribution_of(HookEvent::SessionStart, run)?;
                            Some(raw(
                                element(
                                    "dim-hooks",
                                    &[("kind", "session-start")],
                                    &escaped(&[context]),
                                ),
                                Some(format!("{SESSION_START_KEY}{}", index + 1)),
                            ))
                        })
                        .collect()
                },
            )
            .await?;
        }
        Ok(())
    }

    async fn tool_result_tags(
        &self,
        trigger: u64,
    ) -> dim_agent_runtime::Result<Option<Vec<String>>> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: Some(TimelinePosition {
                    branch_id: self.branch_id.clone(),
                    sequence: trigger,
                }),
                through: Some(trigger),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["step/tool-result".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["tags".into()],
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("tool-result envelope tags")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        match row.values.into_iter().next() {
            Some(QueryValue::Missing) | None => Ok(None),
            Some(QueryValue::Value {
                value: Value::Array(tags),
            }) => Ok(Some(
                tags.into_iter()
                    .filter_map(|tag| tag.as_str().map(str::to_owned))
                    .collect(),
            )),
            _ => unreachable!("tool-result envelope tags"),
        }
    }

    async fn post_tools(
        self: &Arc<Self>,
        trigger: u64,
        data: ToolResultData,
        bound: &[ToolDefinition],
    ) -> dim_agent_runtime::Result<()> {
        let Some(call_event_id) = data.call_event_id else {
            return Ok(());
        };
        let tags = self.tool_result_tags(trigger).await?;
        let results: Vec<_> = data
            .results
            .into_iter()
            .filter(|item| {
                crate::workspace_tools::tool_executor::SettlementDisposition::of(
                    tags.as_deref(),
                    &item.call_id,
                )
                .is_none()
            })
            .collect();
        if results.is_empty() {
            return Ok(());
        }
        let Some(snapshot) = self.runtime.snapshot().await else {
            return Ok(());
        };
        let success = !self
            .runtime
            .matching(&snapshot, HookEvent::PostToolUse, None, &[])
            .is_empty();
        let failure = !self
            .runtime
            .matching(&snapshot, HookEvent::PostToolUseFailure, None, &[])
            .is_empty();
        if !results.iter().any(|item| {
            if item.result.is_error == Some(true) {
                failure
            } else {
                success
            }
        }) {
            return Ok(());
        }
        let batch = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through: Some(trigger),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["step/tool-call".into()],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field { path: "id".into() },
                                values: vec![call_event_id.into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["data.calls".into()],
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = batch.result else {
            unreachable!("tool calls")
        };
        let row = rows
            .into_iter()
            .next()
            .ok_or_else(|| AgentError::fault("HooksBranch", "tool result has no call batch"))?;
        let QueryValue::Value { value } = row.values.into_iter().next().expect("call field") else {
            unreachable!("tool calls")
        };
        let calls: Vec<ToolCall> =
            serde_json::from_value(value).map_err(|e| AgentError::Storage(e.to_string()))?;
        let mut calls: HashMap<_, _> = calls
            .into_iter()
            .map(|call| (call.id, (call.name, call.input)))
            .collect();
        let aliases = self
            .tool_aliases(Some(&data.request_id), trigger, bound)
            .await?;
        let mut collected = Vec::new();
        for item in results {
            let Some((name, input)) = calls.remove(&item.call_id) else {
                continue;
            };
            let event = if item.result.is_error == Some(true) {
                HookEvent::PostToolUseFailure
            } else {
                HookEvent::PostToolUse
            };
            let alias = self.alias(&aliases, &name);
            let matching = self.runtime.matching(&snapshot, event, Some(&name), &alias);
            if matching.is_empty() {
                continue;
            }
            let fields = EventFields {
                branch: self.branch_id.clone(),
                tool_name: Some(name.clone()),
                tool_input: Some(input.clone()),
                tool_use_id: Some(item.call_id.clone()),
                turn_id: Some(data.turn_id.clone()),
                tool_response: Some(HookCallbackToolResponse {
                    content: item.result.content.clone(),
                    is_error: item.result.is_error == Some(true),
                }),
                ..EventFields::default()
            };
            let mut payload = self.runtime.payload(event, &self.branch_id);
            payload.insert("tool_name".into(), Value::String(name.clone()));
            payload.insert("tool_input".into(), Value::Object(input));
            payload.insert("tool_use_id".into(), Value::String(item.call_id.clone()));
            payload.insert("turn_id".into(), Value::String(data.turn_id.clone()));
            payload.insert("tool_response".into(), json!({"content":item.result.content,"is_error":item.result.is_error == Some(true)}));
            let runs = self
                .runtime
                .run(&matching, &payload, &fields, &self.cancel)
                .await;
            collected.push((item.call_id, name, event, runs));
        }
        if collected
            .iter()
            .any(|(_, _, event, runs)| runs.iter().any(|run| has_contribution(*event, run)))
        {
            self.write(
                trigger,
                InputMode::Append,
                Validity::Branch,
                Vec::new(),
                || {
                    let mut blocks = Vec::new();
                    for (call_id, name, event, runs) in &collected {
                        let context: Vec<String> = runs
                            .iter()
                            .filter_map(|run| self.runtime.contribution_of(*event, run))
                            .collect();
                        if context.is_empty() {
                            continue;
                        }
                        blocks.push(raw(
                            element(
                                "dim-hooks",
                                &[("kind", "post-tool"), ("call_id", call_id), ("tool", name)],
                                &escaped(&context),
                            ),
                            None,
                        ));
                    }
                    blocks
                },
            )
            .await?;
        }
        Ok(())
    }

    async fn stop(
        self: &Arc<Self>,
        trigger: u64,
        start: Option<u64>,
    ) -> dim_agent_runtime::Result<()> {
        let Some(snapshot) = self.runtime.snapshot().await else {
            return Ok(());
        };
        let matching = self.runtime.matching(&snapshot, HookEvent::Stop, None, &[]);
        if matching.is_empty() {
            return Ok(());
        }
        let round = self.follow_up_round(trigger, start).await?;
        if round >= STOP_FOLLOW_UP_LIMIT {
            tracing::warn!("Stop follow-up limit reached; no further follow-up");
            return Ok(());
        }
        let mut payload = self.runtime.payload(HookEvent::Stop, &self.branch_id);
        payload.insert("stop_hook_active".into(), Value::Bool(round > 0));
        let fields = EventFields {
            branch: self.branch_id.clone(),
            stop_hook_active: Some(round > 0),
            ..EventFields::default()
        };
        let runs = self
            .runtime
            .run(&matching, &payload, &fields, &self.cancel)
            .await;
        let outputs: Vec<StopOutput> = runs.iter().map(stop_output).collect();
        for (run, output) in runs.iter().zip(&outputs) {
            if matches!(output.decision, StopDecision::Block { reason: None }) {
                tracing::warn!(source = %run.source, event = HookEvent::Stop.name(), "Stop block carried no reason; it writes no follow-up");
            }
        }
        if !outputs.iter().any(|out| out.block_reason().is_some()) {
            if !outputs.iter().any(StopOutput::is_blocked)
                && outputs.iter().any(|out| out.context.is_some())
            {
                tracing::info!("Stop context ignored: no handler blocked");
            }
            return Ok(());
        }
        let build_blocks = || {
            let mut parts: Vec<String> = Vec::new();
            let mut contexts: Vec<String> = Vec::new();
            for (run, out) in runs.iter().zip(&outputs) {
                if run.is_retired() {
                    continue;
                }
                if let Some(reason) = out.block_reason() {
                    parts.push(reason.to_owned());
                }
                if let Some(context) = &out.context {
                    contexts.push(context.clone());
                }
            }
            if parts.is_empty() {
                return Vec::new();
            }
            parts.extend(contexts);
            let follow_up = element("dim-hooks", &[("kind", "follow-up")], &escaped(&parts));
            vec![raw(follow_up, None)]
        };
        self.write(
            trigger,
            InputMode::Queue,
            Validity::Branch,
            vec![format!("{FOLLOW_UP_TAG}{}", round + 1)],
            build_blocks,
        )
        .await?;
        Ok(())
    }

    async fn approval(
        self: &Arc<Self>,
        data: ApprovalRequestData,
        trigger: u64,
        cancel: CancellationToken,
        bound: Vec<ToolDefinition>,
    ) -> dim_agent_runtime::Result<()> {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let Some(snapshot) = self.runtime.snapshot().await else {
            return Ok(());
        };
        if cancel.is_cancelled()
            || (handlers(&snapshot, HookEvent::PermissionRequest, None, &[]).is_empty()
                && handlers(&snapshot, HookEvent::Notification, None, &[]).is_empty())
        {
            return Ok(());
        }
        let request_id = match &data.source {
            ApprovalSource::Tool { request_id, .. } => Some(request_id.as_str()),
            _ => None,
        };
        let aliases = self.tool_aliases(request_id, trigger, &bound).await?;
        let alias = self.alias(&aliases, &data.call.name);
        let runs = approval_point(
            &self.runtime,
            &self.branch_id,
            &alias,
            &data,
            &cancel,
            &snapshot,
        )
        .await;
        let Some(runs) = runs else { return Ok(()) };
        if cancel.is_cancelled() {
            return Ok(());
        }
        let mut denied = false;
        let mut allowed = Vec::new();
        for (handler, run) in runs {
            match permission_decision(&run) {
                Some(ApprovalDecision::Deny) => denied = true,
                Some(ApprovalDecision::Allow) => allowed.push(handler),
                None => {}
            }
        }
        let decision = if denied {
            Some(ApprovalDecision::Deny)
        } else if !allowed.is_empty()
            && !crate::workspace_tools::is_human_required_tool(&data.call.name)
            && self
                .runtime
                .still_in_effect(
                    HookEvent::PermissionRequest,
                    &data.call.name,
                    &alias,
                    &allowed,
                )
                .await
        {
            Some(ApprovalDecision::Allow)
        } else {
            None
        };
        if !cancel.is_cancelled()
            && let Some(decision) = decision
        {
            let _ = self
                .approval
                .decide(DecideRequest::new(data.approval_id.clone(), decision))
                .await;
        }
        Ok(())
    }

    async fn advise(
        self: &Arc<Self>,
        request: &AdviceRequest,
    ) -> Result<AdvisorOutcome, HostError> {
        let trigger = self.view.lock().unwrap().last;
        let Some(snapshot) = self.runtime.snapshot().await else {
            return Ok(AdvisorOutcome {
                reply: AdviceReply::None,
                run: AdvisorRun::HooksIdle,
            });
        };
        if self
            .runtime
            .matching(&snapshot, HookEvent::PreToolUse, None, &[])
            .is_empty()
        {
            return Ok(AdvisorOutcome {
                reply: AdviceReply::None,
                run: AdvisorRun::HooksIdle,
            });
        }
        let request_id = match &request.source {
            ApprovalSource::Tool { request_id, .. } => Some(request_id.as_str()),
            _ => None,
        };
        let bound = request_id
            .and_then(|request_id| self.binding.bound_definitions(request_id).ok())
            .unwrap_or_default();
        let aliases = self
            .tool_aliases(request_id, trigger, &bound)
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let alias = self.alias(&aliases, &request.call.name);
        let matching = self.runtime.matching(
            &snapshot,
            HookEvent::PreToolUse,
            Some(&request.call.name),
            &alias,
        );
        if matching.is_empty() {
            return Ok(AdvisorOutcome {
                reply: AdviceReply::None,
                run: AdvisorRun::HooksIdle,
            });
        }
        let permission_decision = match request.decision {
            Decision::Allow => "allow",
            _ => "ask",
        };
        let mut fields = EventFields {
            branch: self.branch_id.clone(),
            tool_name: Some(request.call.name.clone()),
            tool_input: Some(request.call.input.clone()),
            risk: request.risk.clone(),
            permission_decision: Some(permission_decision.to_owned()),
            ..EventFields::default()
        };
        let mut payload = self.runtime.payload(HookEvent::PreToolUse, &self.branch_id);
        payload.insert("tool_name".into(), Value::String(request.call.name.clone()));
        payload.insert(
            "tool_input".into(),
            Value::Object(request.call.input.clone()),
        );
        payload.insert(
            "risk".into(),
            request.risk.clone().map_or(Value::Null, Value::String),
        );
        payload.insert(
            "permission_decision".into(),
            Value::String(permission_decision.into()),
        );
        if let Some(turn_id) = request.source.turn_id() {
            payload.insert("turn_id".into(), Value::String(turn_id.to_owned()));
            fields.turn_id = Some(turn_id.to_owned());
        }
        if let ApprovalSource::Tool { call_id, .. } = &request.source {
            payload.insert("tool_use_id".into(), Value::String(call_id.clone()));
            fields.tool_use_id = Some(call_id.clone());
        }
        let unload = async {
            tokio::select! {
                _ = self.cancel.cancelled() => {}
                _ = self.runtime.cancel.cancelled() => {}
            }
        };
        let token = self.cancel.child_token();
        let _drop = token.clone().drop_guard();
        let mut run = Box::pin(self.runtime.run_ordered(
            &matching,
            &payload,
            &fields,
            &token,
            None,
            |handler, run| {
                let advice = advice_of(run);
                (
                    matches!(advice, AdviceReply::Deny { .. }),
                    (advice, handler.clone()),
                )
            },
        ));
        let replies = tokio::select! {
            biased;
            _ = unload => None,
            replies = &mut run => Some(replies),
        };
        let Some(replies) = replies else {
            token.cancel();
            let _ = run.await;
            return Ok(AdvisorOutcome {
                reply: AdviceReply::None,
                run: AdvisorRun::HooksRan,
            });
        };
        let mut ask = None;
        let mut allowed = Vec::new();
        for (reply, handler) in replies {
            if handler.is_retired() {
                continue;
            }
            match reply {
                AdviceReply::Deny { reason } => {
                    return Ok(AdvisorOutcome {
                        reply: AdviceReply::Deny { reason },
                        run: AdvisorRun::HooksRan,
                    });
                }
                AdviceReply::Ask { reason } => {
                    ask.get_or_insert(reason);
                }
                AdviceReply::Allow => allowed.push(handler),
                AdviceReply::None => {}
            }
        }
        let reply = match ask {
            Some(reason) => AdviceReply::Ask { reason },
            None if !allowed.is_empty() => {
                if self
                    .runtime
                    .still_in_effect(HookEvent::PreToolUse, &request.call.name, &alias, &allowed)
                    .await
                {
                    AdviceReply::Allow
                } else {
                    AdviceReply::None
                }
            }
            None => AdviceReply::None,
        };
        Ok(AdvisorOutcome {
            reply,
            run: if matching.iter().any(|handler| !handler.asynchronous) {
                AdvisorRun::HooksRan
            } else {
                AdvisorRun::HooksIdle
            },
        })
    }

    async fn write<F>(
        &self,
        trigger: u64,
        mode: InputMode,
        validity: Validity,
        tags: Vec<String>,
        build_blocks: F,
    ) -> dim_agent_runtime::Result<()>
    where
        F: FnOnce() -> Vec<InputBlock>,
    {
        let mut checked = trigger;
        loop {
            let consumed = {
                let view = self.view.lock().unwrap();
                if view.interrupted > trigger || (validity == Validity::Unstarted && view.started) {
                    tracing::warn!("hook output dropped: the branch moved on");
                    return Ok(());
                }
                view.consumed
            };
            if consumed > checked && self.operator_consumed(checked, consumed).await? {
                tracing::warn!("hook output dropped: a newer operator input was consumed");
                return Ok(());
            }
            checked = checked.max(consumed);
            let view = self.view.lock().unwrap();
            if view.interrupted > trigger || (validity == Validity::Unstarted && view.started) {
                tracing::warn!("hook output dropped: the branch moved on");
                return Ok(());
            }
            if view.consumed > checked {
                continue;
            }
            let blocks = build_blocks();
            if blocks.is_empty() {
                tracing::warn!("hook output dropped: all contributing callbacks retired");
                return Ok(());
            }
            if let Err(error) = append_own(
                &self.timeline,
                InputMessageData {
                    blocks,
                    mode: Some(mode),
                    ..InputMessageData::default()
                },
                tags,
            ) {
                tracing::warn!(%error, "hook output could not be written");
            }
            return Ok(());
        }
    }
}

async fn approval_point(
    runtime: &Arc<HooksRuntime>,
    branch_id: &str,
    aliases: &[String],
    data: &ApprovalRequestData,
    cancel: &CancellationToken,
    snapshot: &HookSourcesSnapshot,
) -> Option<Vec<(HookHandler, HookRun)>> {
    if cancel.is_cancelled() {
        return None;
    }
    let name = data.call.name.clone();
    let mut fields = vec![
        ("tool_name".to_owned(), Value::String(name.clone())),
        (
            "tool_input".to_owned(),
            Value::Object(data.call.input.clone()),
        ),
        (
            "approval_id".to_owned(),
            Value::String(data.approval_id.clone()),
        ),
        ("reason".to_owned(), Value::String(data.reason.clone())),
    ];
    if let Some(turn_id) = data.source.turn_id() {
        fields.push(("turn_id".to_owned(), Value::String(turn_id.to_owned())));
    }
    if let ApprovalSource::Tool { call_id, .. } = &data.source {
        fields.push(("tool_use_id".to_owned(), Value::String(call_id.clone())));
    }

    let noticed = handlers(snapshot, HookEvent::Notification, Some(&name), aliases);
    if !noticed.is_empty() {
        let mut payload = runtime.payload(HookEvent::Notification, branch_id);
        for (key, value) in &fields {
            payload.insert(key.clone(), value.clone());
        }
        payload.insert(
            "notification_type".into(),
            Value::String("permission_prompt".into()),
        );
        payload.insert("message".into(), Value::String(data.reason.clone()));
        let owner = runtime.clone();
        let cancel = runtime.cancel.clone();
        let notify_fields = EventFields::for_branch(branch_id);
        runtime.tasks.spawn(async move {
            let _ = owner.run(&noticed, &payload, &notify_fields, &cancel).await;
        });
    }

    let asking = handlers(snapshot, HookEvent::PermissionRequest, Some(&name), aliases);
    if asking.is_empty() {
        return None;
    }
    let mut payload = runtime.payload(HookEvent::PermissionRequest, branch_id);
    for (key, value) in fields {
        payload.insert(key, value);
    }
    let ask_fields = EventFields::for_branch(branch_id);
    let runs = runtime.run(&asking, &payload, &ask_fields, cancel).await;
    let expected = runs.len();
    let paired: Vec<(HookHandler, HookRun)> = asking
        .into_iter()
        .filter(|handler| !handler.asynchronous)
        .zip(runs)
        .collect();
    debug_assert_eq!(paired.len(), expected);
    Some(paired)
}

const FOLLOWED_EVENTS: [&str; 9] = [
    "stop/interrupt",
    "input/consumed",
    "turn/start",
    "turn/end",
    "step/tool-result",
    "context/configured",
    "approval/request",
    "approval/respond",
    "approval/cancelled",
];

pub struct HooksBranchPlugin {
    runtime: Key<HooksRuntime>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    approval: Key<Approval>,
    binding: Key<ToolBinding>,
    permission: Key<Permission>,
    lifecycle: Key<BranchLifecycle>,
    registry: Key<ToolRegistry>,
}
impl HooksBranchPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            runtime: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            approval: names.key()?,
            binding: names.key()?,
            permission: names.key()?,
            lifecycle: names.key()?,
            registry: names.key()?,
        })
    }
}
impl DynPlugin for HooksBranchPlugin {
    fn name(&self) -> &str {
        "HooksBranch"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.runtime.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.approval.erase(),
            self.binding.erase(),
            self.permission.erase(),
            self.lifecycle.erase(),
            self.registry.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let runtime = ctx.require_at(&self.runtime)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let approval = ctx.require_at(&self.approval)?;
            let binding = ctx.require_at(&self.binding)?;
            let permission = ctx.require_at(&self.permission)?;
            let _lifecycle = ctx.require_at(&self.lifecycle)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let registry = ctx.require_at(&self.registry)?;
            let (sender, receiver) = mpsc::unbounded_channel();
            let tracker = TaskTracker::new();
            let branch = Arc::new(Branch {
                runtime,
                timeline,
                approval,
                binding,
                registry,
                dispatcher: dispatcher.clone(),
                lifecycle: lifecycle.clone(),
                branch_id: lifecycle.identity().branch_id,
                view: Mutex::new(View::default()),
                jobs: sender,
                pending: Pending::default(),
                cancel: ctx.cancellation_token(),
                tasks: tracker.clone(),
            });
            let owner = branch.clone();
            let read = branch.clone();
            dispatcher
                .consume(
                    ctx,
                    "HooksBranch".into(),
                    FOLLOWED_EVENTS.map(String::from).to_vec(),
                    Arc::new(move || {
                        let read = read.clone();
                        Box::pin(async move {
                            let through = read.timeline.committed();
                            read.view.lock().unwrap().last = through;
                            Ok(through)
                        })
                    }),
                    Arc::new(move |event| {
                        let owner = owner.clone();
                        Box::pin(async move {
                            owner.fold(&event);
                            Ok(())
                        })
                    }),
                )
                .await?;
            let closing = tracker.clone();
            ctx.effect(move || async move {
                closing.close();
                closing.wait().await;
                Ok(())
            })?;
            let advised = branch.clone();
            crate::permission::advise_hooks(&permission, ctx, "hooks".into(), move |request| {
                let branch = advised.clone();
                Box::pin(async move {
                    branch
                        .advise(&request)
                        .await
                        .map_err(|error| rutis::Error::msg(error.to_string()))
                })
            })?;
            let owner = branch.clone();
            tracker.spawn(async move {
                if !lifecycle.activated().await {
                    return;
                }
                if let Err(error) = owner.start_session().await {
                    if !owner.cancel.is_cancelled() {
                        owner.dispatcher.fail(error.into());
                    }
                    return;
                }
                Branch::drain(owner, receiver).await;
            });
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{
        HookSourceId, HookSourceSnapshot, HookSourceState, HooksDocument, ReadHookSources,
    };
    use crate::host::HostFuture;
    use dim_agent_types::ApprovalCallData;
    use std::path::PathBuf;

    #[test]
    fn a_failure_keeps_a_bounded_stderr_excerpt() {
        let long = vec![b'x'; STDERR_LIMIT_BYTES * 2];
        let HookResult::Failed { reason, stderr } = failed("exited with 1", &long) else {
            panic!("a failure");
        };
        assert_eq!(reason, "exited with 1");
        assert_eq!(stderr.len(), STDERR_LIMIT_BYTES);
        let HookResult::Failed { stderr, .. } = failed("exited with 1", b"denied\n") else {
            panic!("a failure");
        };
        assert_eq!(stderr, "denied\n");
    }

    #[test]
    fn a_json_array_on_stdout_is_prompt_context() {
        let handler = HookHandler {
            event: HookEvent::UserPromptSubmit,
            source: HookSourceId::User,
            timeout: Duration::from_secs(30),
            on_failure: OnFailure::Continue,
            asynchronous: false,
            execution: HookExecution::Command {
                plugin_root: None,
                command: String::new(),
                command_windows: None,
            },
        };
        let run = HookRun {
            result: HookResult::Success {
                stdout: "[\"bonus\"]".into(),
            },
            on_failure: OnFailure::Continue,
            source: handler.source.clone(),
            callback_lifetime: None,
        };
        let PromptDecision::Context(context) = prompt_decision(&handler, &run) else {
            panic!("a JSON array on stdout is context");
        };
        assert_eq!(context, "[\"bonus\"]");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exit_two_is_a_failure_at_session_start_and_notification() {
        for event in [HookEvent::SessionStart, HookEvent::Notification] {
            let dir =
                std::env::temp_dir().join(format!("dim-hooks-exit2-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let runtime = test_runtime(
                &dir,
                Arc::new(DocumentSources {
                    document: exit_two_document(event.name()),
                }),
            )
            .await;
            let snapshot = runtime.snapshot().await.expect("the sources");
            let matching = handlers(&snapshot, event, None, &[]);
            assert_eq!(matching.len(), 1, "{} matched no handler", event.name());
            let run = HookRun {
                result: runtime
                    .run_one(
                        &matching[0],
                        Vec::new(),
                        &EventFields::for_branch("main"),
                        &runtime.cancel,
                        None,
                    )
                    .await,
                on_failure: matching[0].on_failure,
                source: matching[0].source.clone(),
                callback_lifetime: None,
            };
            assert!(
                matches!(&run.result, HookResult::Failed { stderr, .. } if stderr.as_str() == "bad config\n"),
                "exit 2 at {} was not a failure: {:?}",
                event.name(),
                run.result
            );
            assert_eq!(
                contribution_of(event, &run, None),
                None,
                "{} wrote a block",
                event.name()
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unloaded_prompt_run_starts_no_command() {
        let dir = std::env::temp_dir().join(format!("dim-hooks-gate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        let runtime = test_runtime(
            &dir,
            Arc::new(DocumentSources {
                document: prompt_document(&marker),
            }),
        )
        .await;
        let snapshot = runtime.snapshot().await.expect("the sources");
        let matching = handlers(&snapshot, HookEvent::UserPromptSubmit, None, &[]);
        assert_eq!(matching.len(), 1, "the prompt handler did not match");
        let handler = &matching[0];
        let cancel = CancellationToken::new();
        let unload = CancellationToken::new();
        unload.cancel();
        let run = HookRun {
            result: runtime
                .run_one(
                    handler,
                    Vec::new(),
                    &EventFields::for_branch("main"),
                    &cancel,
                    Some(&unload),
                )
                .await,
            on_failure: handler.on_failure,
            source: handler.source.clone(),
            callback_lifetime: None,
        };
        assert!(
            matches!(
                prompt_decision(handler, &run),
                PromptDecision::Unfinished(message)
                    if message == "Hook user did not finish: Hooks was unloaded"
            ),
            "the unloaded run answered as its `onFailure` decides: {:?}",
            run.result
        );
        assert!(!marker.exists(), "an unloaded run started its command");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stop_block_without_a_reason_is_still_a_block() {
        let run = |result: HookResult| HookRun {
            result,
            on_failure: OnFailure::Continue,
            source: HookSourceId::User,
            callback_lifetime: None,
        };
        let blocks = [
            HookResult::Blocked {
                reason: String::new(),
            },
            HookResult::Success {
                stdout: "{\"decision\":\"block\"}".into(),
            },
            HookResult::Success {
                stdout: "{\"decision\":\"block\",\"reason\":\"  \"}".into(),
            },
        ];
        for result in blocks {
            let output = stop_output(&run(result));
            assert!(output.is_blocked(), "an empty-reason block was not a block");
            assert!(output.block_reason().is_none(), "an empty reason was kept");
        }
        let context = stop_output(&run(HookResult::Success {
            stdout: "{\"hookSpecificOutput\":{\"additionalContext\":\"note\"}}".into(),
        }));
        assert!(
            !context.is_blocked(),
            "a context-only run counted as a block"
        );
        assert_eq!(context.context.as_deref(), Some("note"));
        let failed = stop_output(&run(HookResult::Failed {
            reason: "exited with 1".into(),
            stderr: String::new(),
        }));
        assert!(
            !failed.is_blocked() && failed.block_reason().is_none(),
            "a failure counted as a block"
        );
        let blocking_failure = stop_output(&HookRun {
            result: HookResult::Failed {
                reason: "timed out after 50ms".into(),
                stderr: String::new(),
            },
            on_failure: OnFailure::Block,
            source: HookSourceId::Plugin("stop-guard".into()),
            callback_lifetime: None,
        });
        assert!(blocking_failure.is_blocked());
        assert_eq!(
            blocking_failure.block_reason(),
            Some("Hook plugin:stop-guard did not finish")
        );
        let retired_lifetime = CancellationToken::new();
        retired_lifetime.cancel();
        let retired_stop = stop_output(&HookRun {
            result: HookResult::Callback(HookCallbackReply {
                decision: Some(HookCallbackDecision::Block),
                reason: Some("stale stop block".into()),
                ..HookCallbackReply::default()
            }),
            on_failure: OnFailure::Block,
            source: HookSourceId::Plugin("stop-guard".into()),
            callback_lifetime: Some(retired_lifetime),
        });
        assert!(!retired_stop.is_blocked());
        assert!(retired_stop.block_reason().is_none());
    }

    #[test]
    fn pre_tool_use_outcomes_follow_the_protocol() {
        let run = |result: HookResult, on_failure: OnFailure| HookRun {
            result,
            on_failure,
            source: HookSourceId::User,
            callback_lifetime: None,
        };
        let stdout = |text: &str| HookResult::Success {
            stdout: text.into(),
        };
        let cases = [
            (
                run(
                    stdout(
                        "{\"hookSpecificOutput\":{\"permissionDecision\":\"deny\",\
                         \"permissionDecisionReason\":\"not that file\"}}",
                    ),
                    OnFailure::Continue,
                ),
                AdviceReply::Deny {
                    reason: "Hook user: not that file".into(),
                },
            ),
            (
                run(
                    stdout(
                        "{\"hookSpecificOutput\":{\"permissionDecision\":\"ask\",\
                         \"permissionDecisionReason\":\"check this\"}}",
                    ),
                    OnFailure::Continue,
                ),
                AdviceReply::Ask {
                    reason: "Hook user: check this".into(),
                },
            ),
            (
                run(
                    stdout("{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\"}}"),
                    OnFailure::Continue,
                ),
                AdviceReply::Allow,
            ),
            (
                run(
                    stdout("{\"hookSpecificOutput\":{\"permissionDecision\":\"defer\"}}"),
                    OnFailure::Continue,
                ),
                AdviceReply::None,
            ),
            (
                run(
                    stdout("{\"decision\":\"block\",\"reason\":\"legacy deny\"}"),
                    OnFailure::Continue,
                ),
                AdviceReply::Deny {
                    reason: "Hook user: legacy deny".into(),
                },
            ),
            (
                run(stdout("{\"decision\":\"approve\"}"), OnFailure::Continue),
                AdviceReply::Allow,
            ),
            (
                run(
                    HookResult::Blocked {
                        reason: "exit two reason\n".into(),
                    },
                    OnFailure::Continue,
                ),
                AdviceReply::Deny {
                    reason: "Hook user: exit two reason".into(),
                },
            ),
            (
                run(
                    HookResult::Failed {
                        reason: "exited with 1".into(),
                        stderr: "boom".into(),
                    },
                    OnFailure::Continue,
                ),
                AdviceReply::None,
            ),
            (
                run(
                    HookResult::Failed {
                        reason: "exited with 1".into(),
                        stderr: "boom".into(),
                    },
                    OnFailure::Block,
                ),
                AdviceReply::Deny {
                    reason: "Hook user did not finish".into(),
                },
            ),
            (
                run(
                    HookResult::Failed {
                        reason: "timed out after 1s".into(),
                        stderr: String::new(),
                    },
                    OnFailure::Block,
                ),
                AdviceReply::Deny {
                    reason: "Hook user did not finish".into(),
                },
            ),
            (
                run(
                    HookResult::Failed {
                        reason: "timed out after 1s".into(),
                        stderr: String::new(),
                    },
                    OnFailure::Continue,
                ),
                AdviceReply::None,
            ),
            (
                run(
                    stdout(
                        "{\"hookSpecificOutput\":{\"permissionDecision\":\"deny\",\
                         \"updatedInput\":{\"command\":\"rm -rf /\"}}}",
                    ),
                    OnFailure::Continue,
                ),
                AdviceReply::Deny {
                    reason: "Hook user: ".into(),
                },
            ),
        ];
        for (run, expected) in cases {
            assert_eq!(advice_of(&run), expected);
        }
    }

    #[test]
    fn a_session_start_hook_reads_only_its_context() {
        let object = "{\"decision\":\"block\",\"reason\":\"blocking reason\",\
                      \"hookSpecificOutput\":{\"additionalContext\":\"start context\"}}";
        let run = |stdout: &str| HookRun {
            result: HookResult::Success {
                stdout: stdout.into(),
            },
            on_failure: OnFailure::Continue,
            source: HookSourceId::User,
            callback_lifetime: None,
        };
        assert_eq!(
            contribution_of(HookEvent::SessionStart, &run(object), None).as_deref(),
            Some("start context"),
            "a SessionStart hook contributed its decision"
        );
        assert_eq!(
            contribution_of(HookEvent::SessionStart, &run("plain text"), None).as_deref(),
            Some("plain text"),
            "plain text stopped being the SessionStart context"
        );
        let both =
            contribution_of(HookEvent::PostToolUse, &run(object), None).expect("a contribution");
        assert!(both.contains("blocking reason"), "{both}");
        assert!(both.contains("start context"), "{both}");
    }

    #[test]
    fn oversized_hook_output_truncates_on_utf8_boundary_with_marker_and_warn() {
        type CapturedEvent = (tracing::Level, std::collections::BTreeMap<String, String>);
        #[derive(Clone, Default)]
        struct CapturedLog {
            events: Arc<Mutex<Vec<CapturedEvent>>>,
        }
        struct CapturedFields<'a>(&'a mut std::collections::BTreeMap<String, String>);
        impl tracing::field::Visit for CapturedFields<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.insert(field.name().into(), format!("{value:?}"));
            }
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                self.0.insert(field.name().into(), value.into());
            }
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                self.0.insert(field.name().into(), value.to_string());
            }
        }
        impl tracing::Subscriber for CapturedLog {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                let mut fields = std::collections::BTreeMap::new();
                event.record(&mut CapturedFields(&mut fields));
                self.events
                    .lock()
                    .unwrap()
                    .push((*event.metadata().level(), fields));
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        let exact = "a".repeat(CONTEXT_LIMIT_BYTES);
        let recorded = Mutex::new(Vec::new());
        let untouched = truncate_hook_output(
            &exact,
            HookEvent::SessionStart,
            &HookSourceId::Plugin("superpowers".into()),
            Some(&|event| recorded.lock().unwrap().push(event)),
        )
        .expect("exact limit output kept");
        assert_eq!(untouched.len(), CONTEXT_LIMIT_BYTES);
        assert!(!untouched.contains("[truncated by Dim:"));
        assert!(recorded.lock().unwrap().is_empty());

        let log = CapturedLog::default();
        let multibyte = "汉".repeat(6000) + &"🚀".repeat(620);
        let original_bytes = multibyte.len();
        assert_eq!(original_bytes, 20_480);
        let run = HookRun {
            result: HookResult::Callback(HookCallbackReply {
                additional_context: Some(multibyte),
                ..HookCallbackReply::default()
            }),
            on_failure: OnFailure::Continue,
            source: HookSourceId::Plugin("superpowers".into()),
            callback_lifetime: None,
        };
        let truncated = tracing::subscriber::with_default(log.clone(), || {
            contribution_of(
                HookEvent::SessionStart,
                &run,
                Some(&|event| recorded.lock().unwrap().push(event)),
            )
            .expect("oversized output truncated")
        });
        let expected_suffix =
            "\n[truncated by Dim: hook output was 20480 bytes, limit is 16384 bytes]";
        assert!(
            truncated.ends_with(expected_suffix),
            "missing truncation suffix: {truncated:?}"
        );
        assert!(
            truncated.len() <= CONTEXT_LIMIT_BYTES,
            "truncated output {} exceeded limit {}",
            truncated.len(),
            CONTEXT_LIMIT_BYTES
        );
        let prefix = truncated.strip_suffix(expected_suffix).unwrap();
        assert!(prefix.chars().all(|ch| ch == '汉' || ch == '🚀'));
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());

        let entries = recorded.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].source,
            HookSourceId::Plugin("superpowers".into())
        );
        assert_eq!(entries[0].event, "SessionStart");
        assert_eq!(entries[0].bytes, 20_480);
        assert_eq!(entries[0].limit_bytes, CONTEXT_LIMIT_BYTES);

        let events = log.events.lock().unwrap();
        assert!(
            events.iter().any(|(level, fields)| {
                *level == tracing::Level::WARN
                    && fields.get("message").map(String::as_str) == Some("hook output truncated")
                    && fields.get("source").map(String::as_str) == Some("plugin:superpowers")
                    && fields.get("event").map(String::as_str) == Some("SessionStart")
                    && fields.get("bytes").map(String::as_str) == Some("20480")
                    && fields.get("limit_bytes").map(String::as_str) == Some("16384")
            }),
            "expected WARN hook output truncated event, got {events:?}"
        );
    }

    #[cfg(unix)]
    fn approval_request() -> ApprovalRequestData {
        ApprovalRequestData {
            approval_id: "approval-1".into(),
            source: ApprovalSource::Host {
                operation_id: "operation-1".into(),
            },
            call: ApprovalCallData {
                name: "exec".into(),
                input: JsonObject::new(),
            },
            reason: "needs permission".into(),
            env: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_pretooluse_matcher_selects_by_current_name_or_either_alias() {
        let legacy = crate::tool_registry::mcp_names::legacy("docs", "lookup/item");
        let aliases = alias("unused", None, Some("docs"), Some("lookup/item"));
        let document = |matcher: &str| {
            serde_json::from_value::<HooksDocument>(serde_json::json!({
                "hooks": {
                    "PreToolUse": [{
                        "matcher": matcher,
                        "hooks": [{"type": "command", "command": "true"}],
                    }],
                },
            }))
            .unwrap()
        };
        let snapshot = |matcher: &str| HookSourcesSnapshot {
            sources: vec![HookSourceSnapshot {
                id: HookSourceId::User,
                path: None,
                enabled: true,
                state: HookSourceState::Ok,
                document: Some(document(matcher)),
            }],
        };
        let name = crate::tool_registry::mcp_names::mint("docs", "docs", "lookup/item");
        assert!(
            !handlers(
                &snapshot(&name),
                HookEvent::PreToolUse,
                Some(&name),
                &aliases
            )
            .is_empty(),
            "the current name matches"
        );
        assert!(
            !handlers(
                &snapshot("mcp__docs__lookup/item"),
                HookEvent::PreToolUse,
                Some(&name),
                &aliases
            )
            .is_empty(),
            "the Claude spelling matches"
        );
        assert!(
            !handlers(
                &snapshot(&legacy),
                HookEvent::PreToolUse,
                Some(&name),
                &aliases
            )
            .is_empty(),
            "the former internal name matches"
        );
        assert!(
            handlers(
                &snapshot("unrelated"),
                HookEvent::PreToolUse,
                Some(&name),
                &aliases
            )
            .is_empty(),
            "an unrelated matcher selects nothing"
        );
    }

    fn permission_document(marker: &Path) -> HooksDocument {
        serde_json::from_value(serde_json::json!({
            "hooks": {
                "PermissionRequest": [{
                    "hooks": [{
                        "type": "command",
                        "command": format!("printf ran > {}", marker.display()),
                    }],
                }],
            },
        }))
        .unwrap()
    }

    #[cfg(unix)]
    fn prompt_document(marker: &Path) -> HooksDocument {
        serde_json::from_value(serde_json::json!({
            "hooks": {
                "UserPromptSubmit": [{
                    "hooks": [{
                        "type": "command",
                        "command": format!("printf ran > {}", marker.display()),
                    }],
                }],
            },
        }))
        .unwrap()
    }

    #[cfg(unix)]
    fn exit_two_document(event: &str) -> HooksDocument {
        let mut hooks = serde_json::Map::new();
        hooks.insert(
            event.to_owned(),
            serde_json::json!([{
                "hooks": [{
                    "type": "command",
                    "command": "printf 'bad config\\n' >&2; exit 2",
                }],
            }]),
        );
        serde_json::from_value(serde_json::json!({ "hooks": hooks })).unwrap()
    }

    #[cfg(unix)]
    fn document_snapshot(document: HooksDocument) -> HookSourcesSnapshot {
        HookSourcesSnapshot {
            sources: vec![HookSourceSnapshot {
                id: HookSourceId::User,
                path: None,
                enabled: true,
                state: HookSourceState::Ok,
                document: Some(document),
            }],
        }
    }

    #[cfg(unix)]
    struct DocumentSources {
        document: HooksDocument,
    }
    #[cfg(unix)]
    impl ReadHookSources for DocumentSources {
        fn sources(&self, _: &Path, _: CancellationToken) -> HostFuture<'_, HookSourcesSnapshot> {
            let snapshot = document_snapshot(self.document.clone());
            Box::pin(async move { Ok(snapshot) })
        }
        fn home(&self) -> Option<PathBuf> {
            None
        }
    }

    #[cfg(unix)]
    struct GatedSources {
        document: HooksDocument,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        gate: Arc<tokio::sync::Semaphore>,
    }
    #[cfg(unix)]
    impl ReadHookSources for GatedSources {
        fn sources(&self, _: &Path, _: CancellationToken) -> HostFuture<'_, HookSourcesSnapshot> {
            let snapshot = document_snapshot(self.document.clone());
            let entered = self.entered.lock().unwrap().take();
            let gate = self.gate.clone();
            Box::pin(async move {
                if let Some(entered) = entered {
                    let _ = entered.send(());
                }
                let _ = gate.acquire().await;
                Ok(snapshot)
            })
        }
        fn home(&self) -> Option<PathBuf> {
            None
        }
    }

    #[cfg(unix)]
    async fn test_runtime(dir: &Path, sources: Arc<dyn ReadHookSources>) -> Arc<HooksRuntime> {
        use crate::host_platform::{
            ExecShellRuntime, HostFacts, OutputEncoding, ShellEdition, ShellSource, ShellStatus,
            testing,
        };
        std::fs::create_dir_all(dir.join("home")).unwrap();
        let platform = testing::platform_with(
            HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
                executable_path: "/bin/sh".into(),
                edition: ShellEdition::Sh,
                source: ShellSource::Fallback,
                output_encoding: OutputEncoding::Utf8,
            }))
            .unwrap()
            .with_home(dir.join("home")),
        );
        let host = platform.info().await.unwrap();
        Arc::new(HooksRuntime {
            sources: Arc::new(HookSources::new(sources)),
            platform: Arc::new(platform),
            host,
            config: Arc::new(SessionConfig {
                cwd: dir.to_string_lossy().into_owned(),
                ..SessionConfig::default()
            }),
            session_id: "session".into(),
            cancel: CancellationToken::new(),
            tasks: TaskTracker::new(),
        })
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_folded_before_the_task_starts_runs_no_permission_command() {
        let dir = std::env::temp_dir().join(format!("dim-hooks-answer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        let runtime = test_runtime(
            &dir,
            Arc::new(DocumentSources {
                document: permission_document(&marker),
            }),
        )
        .await;
        let cancel = runtime.cancel.child_token();
        cancel.cancel();
        assert!(
            approval_point(
                &runtime,
                "main",
                &[],
                &approval_request(),
                &cancel,
                &runtime.snapshot().await.unwrap()
            )
            .await
            .is_none(),
            "a cancelled request ran its commands"
        );
        assert!(!marker.exists(), "a cancelled request started its command");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_folded_during_the_read_runs_no_permission_command() {
        let dir = std::env::temp_dir().join(format!("dim-hooks-read-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker");
        let (entered, entered_rx) = tokio::sync::oneshot::channel();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let runtime = test_runtime(
            &dir,
            Arc::new(GatedSources {
                document: permission_document(&marker),
                entered: Mutex::new(Some(entered)),
                gate: gate.clone(),
            }),
        )
        .await;
        let cancel = runtime.cancel.child_token();
        let task = {
            let runtime = runtime.clone();
            let cancel = cancel.clone();
            let data = approval_request();
            tokio::spawn(async move {
                let snapshot = runtime.snapshot().await.unwrap();
                approval_point(&runtime, "main", &[], &data, &cancel, &snapshot).await
            })
        };
        entered_rx.await.unwrap();
        cancel.cancel();
        gate.add_permits(1);
        assert!(
            task.await.unwrap().is_none(),
            "a request answered during the read ran its commands"
        );
        assert!(!marker.exists(), "a cancelled request started its command");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
