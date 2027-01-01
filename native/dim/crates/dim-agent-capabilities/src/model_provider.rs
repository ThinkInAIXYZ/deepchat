pub mod auxiliary;
mod images;
pub(crate) mod output;
mod recovery;
pub mod service;
pub use recovery::{
    Consume, MAX_ATTEMPTS, RecoveryContext, RetryObserver, RetryWaiting, WAIT_BUDGET,
    invoke as invoke_with_recovery,
};

use crate::{
    context::preparation::ContextPreparation,
    host::*,
    model_provider::output::{Output, StartedCall, closure, consume_output},
};
use dim_agent_runtime::{
    AgentError, BranchLifecycle, CAPABILITY_RELOADING, Dispatcher, Names, QueryComparison,
    QueryFilter, QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec,
    QueryValue, StateCell, Timeline, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::*;
use futures_util::FutureExt;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Default)]
struct ModelState {
    prepared: Option<(String, ModelId, ResolvedModelConnection)>,
    current: Option<CancellationToken>,
    interrupted: Option<String>,
    stop_reason: Option<String>,
    closed: bool,
}

pub(crate) fn model_failure(
    facts: ModelFailureFacts,
    retried: bool,
    shown_thinking_part_id: Option<String>,
) -> ModelFailure {
    ModelFailure {
        kind: facts.kind,
        status: facts.status,
        provider_code: facts.provider_code,
        request_id: facts.request_id,
        reason: facts.reason,
        cause: facts.cause,
        attempts: facts.attempts,
        waited_ms: u64::try_from(facts.waited.as_millis()).unwrap_or(u64::MAX),
        retry_after_ms: facts
            .retry_after_stop
            .map(|wait| u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
        retry_forbidden: facts.retry_forbidden,
        retried,
        thinking_part_id: retried.then_some(shown_thinking_part_id).flatten(),
    }
}

struct Terminal<'a> {
    started: &'a [StartedCall],
    retried: bool,
    shown_thinking_part_id: Option<String>,
}

fn append_note(text: &str, note: &str) -> String {
    if text.ends_with('.') {
        format!("{text} {note}")
    } else {
        format!("{text}. {note}")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelProgress {
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    pub text_part_id: Option<String>,
    pub thinking_part_id: Option<String>,
    pub thinking_started_at: Option<u64>,
    pub text: String,
    pub text_offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_after_sequence: Option<u64>,
    pub thinking: String,
    pub thinking_offset: u64,
    pub tools: Vec<ToolProgress>,
    pub retry: Option<RetryProgress>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryProgress {
    pub attempt: u8,
    pub max_attempts: u8,
    pub retry_at_ms: u64,
    pub kind: ModelFailureKind,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolProgress {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

pub struct ModelProvider(ProviderDriver);

enum ProviderDriver {
    Native(Arc<NativeModelProvider>),
    External {
        progress: Arc<StateCell<ModelProgress>>,
        unloading: CancellationToken,
    },
}

pub fn external_model_provider(
    unloading: CancellationToken,
) -> (Arc<ModelProvider>, Arc<StateCell<ModelProgress>>) {
    let progress = Arc::new(StateCell::new(ModelProgress::default()));
    let service = Arc::new(ModelProvider(ProviderDriver::External {
        progress: progress.clone(),
        unloading,
    }));
    (service, progress)
}

struct NativeModelProvider {
    state: Mutex<ModelState>,
    tasks: TaskTracker,
    errors: Mutex<Vec<AgentError>>,
    binding: Arc<crate::workspace_tools::tool_binding::ToolBinding>,
    context: Arc<ContextPreparation>,
    host: Arc<ModelHost>,
    resolver: Option<Arc<ProviderConnectionResolver>>,
    files: Option<Arc<SessionFiles>>,
    timeline: Arc<Timeline>,
    lifecycle: Arc<BranchLifecycle>,
    unloading: CancellationToken,
    progress: Arc<StateCell<ModelProgress>>,
}

struct ConversationAttempt {
    output: Output,
    context: Arc<ContextPreparation>,
    request_id: String,
}

impl RetryObserver for ConversationAttempt {
    fn waiting(&mut self, retry: Option<RetryWaiting<'_>>) {
        self.output.waiting(retry);
    }

    fn retrying(&mut self) {
        self.output.retrying();
    }

    fn reduced_history_pixels(&mut self) {
        self.context.exclude_calibration(&self.request_id);
    }
}

pub(crate) struct TurnReservation<'a>(std::sync::MutexGuard<'a, ModelState>);

impl<'a> TurnReservation<'a> {
    pub(crate) fn acquire(provider: &'a ModelProvider) -> Option<Self> {
        let ProviderDriver::Native(native) = &provider.0 else {
            return None;
        };
        let state = native.state.lock().unwrap();
        if state.closed || state.current.is_some() || state.prepared.is_some() {
            return None;
        }
        Some(Self(state))
    }

    pub(crate) fn bind(
        mut self,
        turn: String,
        model: ModelId,
        connection: ResolvedModelConnection,
    ) {
        self.0.prepared = Some((turn, model, connection));
    }
}

impl NativeModelProvider {
    fn prepared_connection(
        &self,
        call: &ModelCallData,
    ) -> Result<Option<ResolvedModelConnection>, HostError> {
        let state = self.state.lock().unwrap();
        let Some((turn, model, prepared)) = &state.prepared else {
            return Ok(None);
        };
        if turn != &call.turn_id
            || model.provider_id != call.request.provider_id
            || model.model_id != call.request.model_id
        {
            return Err(HostError::classified(
                HostErrorKind::InvalidRequest,
                "Prepared model changed",
            ));
        }
        Ok(Some(prepared.clone()))
    }

    fn classify_overflow(&self, call: &ModelCallData, error: &mut HostError, committed: bool) {
        let empty_window_stop = !committed && error.is_context_window_stop();
        let HostError::Failed {
            message,
            budget,
            model,
            ..
        } = error
        else {
            return;
        };
        if empty_window_stop && let Some(facts) = model.as_deref_mut() {
            facts.kind = ModelFailureKind::ContextTooLong;
        }
        let too_long = model
            .as_deref()
            .filter(|facts| facts.kind == ModelFailureKind::ContextTooLong);
        if too_long.is_none() && budget.is_none() {
            return;
        }
        let supplied = budget.take();
        if let Some(estimate) = self.context.recovery_budget(&call.request_id) {
            if !committed
                && model
                    .as_deref()
                    .is_none_or(|facts| facts.attempts < MAX_ATTEMPTS && facts.waited < WAIT_BUDGET)
            {
                *budget = Some(supplied.unwrap_or(estimate));
            }
        } else if let Some(note) = self.context.overflow_note(call) {
            *message = append_note(message, &note);
            let facts = model.get_or_insert_with(|| Box::new(ModelFailureFacts::unknown(None)));
            facts.reason = Some(match facts.reason.take() {
                Some(reason) => append_note(&reason, &note),
                None => note,
            });
        }
    }
    fn complete(
        &self,
        turn_id: &str,
        request_id: &str,
        model: (&str, &str),
        failure_chain: Option<&FailureChain>,
        result: std::result::Result<FinishReason, HostError>,
        terminal: Terminal<'_>,
    ) -> dim_agent_runtime::Result<()> {
        let Terminal {
            started,
            retried,
            shown_thinking_part_id,
        } = terminal;
        let (provider_id, model_id) = model;
        let outcome = match result {
            Ok(finish_reason) => ModelOutputOutcome::Completed { finish_reason },
            Err(HostError::Cancelled(reason)) => ModelOutputOutcome::Cancelled { reason },
            Err(HostError::Failed {
                message,
                budget,
                presentation,
                model,
                ..
            }) => {
                let facts = model.unwrap_or_else(|| {
                    let mut facts = ModelFailureFacts::unknown(Some(message.clone()));
                    if let Some(chain) = failure_chain {
                        facts.attempts = chain.attempts;
                        facts.waited = std::time::Duration::from_millis(chain.waited_ms);
                    }
                    Box::new(facts)
                });
                tracing::error!(
                    session_id = %self.lifecycle.identity().session_id,
                    branch_id = %self.lifecycle.identity().branch_id,
                    turn_id = %turn_id,
                    request_id = %request_id,
                    provider_id = %provider_id,
                    model_id = %model_id,
                    error = %message,
                    failure_kind = ?facts.kind,
                    status = facts.status,
                    provider_code = facts.provider_code.as_deref(),
                    attempts = facts.attempts,
                    waited_ms = facts.waited.as_millis(),
                    "Model request failed"
                );
                ModelOutputOutcome::Failed {
                    error: message,
                    budget,
                    presentation: presentation.map(|value| *value),
                    failure: Some(Box::new(model_failure(
                        *facts,
                        retried,
                        shown_thinking_part_id,
                    ))),
                }
            }
        };
        let mut events = Vec::new();
        if !matches!(outcome, ModelOutputOutcome::Completed { .. })
            && let Some(results) = closure(turn_id, request_id, started)
        {
            events.push(EventKind::ToolResult(results).into());
        }
        events.push(
            EventKind::ModelOutputEnd(ModelOutputEndData {
                turn_id: turn_id.to_owned(),
                request_id: request_id.to_owned(),
                outcome,
            })
            .into(),
        );
        self.timeline.append_batch(events)?;
        Ok(())
    }
    async fn rebuild(&self) -> dim_agent_runtime::Result<u64> {
        let through = self.timeline.committed();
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
                    values: vec![
                        "stop/interrupt".into(),
                        "turn/start".into(),
                        "turn/end".into(),
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec![
                        "kind".into(),
                        "data.reason".into(),
                        "data.turn_id".into(),
                        "position.sequence".into(),
                    ],
                },
                group_by: Vec::new(),
                pick: Some(QueryPick::Last),
                order_by: Vec::new(),
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(256).expect("a page contains operations"),
                after: None,
            }),
        };
        let control = self.timeline.query(request.clone()).await?;
        let QueryOutput::Rows { rows } = control.result else {
            unreachable!("model recovery selects control fields")
        };
        use QueryValue::Value as Field;
        use serde_json::Value::String as Text;
        let interrupted = match rows.first().map(|row| row.values.as_slice()) {
            Some(
                [
                    Field { value: Text(kind) },
                    Field {
                        value: Text(reason),
                    },
                    ..,
                ],
            ) if kind == "stop/interrupt" => Some(reason.clone()),
            Some(
                [
                    Field { value: Text(kind) },
                    _,
                    Field { value: Text(turn) },
                    Field { value: sequence },
                ],
            ) if kind == "turn/start" => {
                let start = sequence.as_u64().expect("turn start position");
                let end = self.timeline.batch_end_at(start).await?;
                if end > start {
                    let mut handover = request.clone();
                    handover.from = Some(TimelinePosition {
                        branch_id: self.timeline.branch_id(),
                        sequence: start + 1,
                    });
                    handover.through = Some(end);
                    handover.query.filter = Some(QueryFilter::Compare {
                        left: QueryOperand::Field {
                            path: "data.handover.turn_id".into(),
                        },
                        comparison: QueryComparison::Eq,
                        right: QueryOperand::Value {
                            value: turn.clone().into(),
                        },
                    });
                    handover.query.select = QuerySelect::Fields {
                        fields: vec!["kind".into()],
                    };
                    let QueryOutput::Rows { rows } = self.timeline.query(handover).await?.result
                    else {
                        unreachable!("turn handover query selects kinds")
                    };
                    (!rows.is_empty()).then(|| CAPABILITY_RELOADING.to_owned())
                } else {
                    None
                }
            }
            None => None,
            Some([Field { value: Text(kind) }, ..]) if kind == "turn/end" => None,
            _ => {
                return Err(AgentError::fault(
                    "ModelProvider",
                    "missing control event fields",
                ));
            }
        };
        self.state.lock().unwrap().interrupted = interrupted;

        let equal = |path: &str, value: serde_json::Value| QueryFilter::Compare {
            left: QueryOperand::Field { path: path.into() },
            comparison: QueryComparison::Eq,
            right: QueryOperand::Value { value },
        };
        request.query.pick = None;
        request.query.select = QuerySelect::Fields {
            fields: vec![
                "data.turn_id".into(),
                "data.request_id".into(),
                "data.request.providerId".into(),
                "data.request.modelId".into(),
                "position.sequence".into(),
                "position.branch_id".into(),
                "data.failure_chain".into(),
            ],
        };
        request.query.filter = Some(QueryFilter::And {
            conditions: vec![
                equal("kind", "model/call".into()),
                QueryFilter::Not {
                    condition: Box::new(QueryFilter::Exists {
                        condition: Box::new(QueryFilter::And {
                            conditions: vec![
                                equal("kind", "step/model-output-end".into()),
                                QueryFilter::Compare {
                                    left: QueryOperand::Field {
                                        path: "data.turn_id".into(),
                                    },
                                    comparison: QueryComparison::Eq,
                                    right: QueryOperand::Outer {
                                        path: "data.turn_id".into(),
                                    },
                                },
                                QueryFilter::Compare {
                                    left: QueryOperand::Field {
                                        path: "data.request_id".into(),
                                    },
                                    comparison: QueryComparison::Eq,
                                    right: QueryOperand::Outer {
                                        path: "data.request_id".into(),
                                    },
                                },
                            ],
                        }),
                    }),
                },
            ],
        });
        loop {
            let reply = self.timeline.query(request.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("model recovery selects operation fields")
            };
            for row in rows {
                let Ok(
                    [
                        QueryValue::Value {
                            value: serde_json::Value::String(turn_id),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::String(request_id),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::String(provider_id),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::String(model_id),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::Number(sequence),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::String(branch_id),
                        },
                        failure_chain,
                    ],
                ) = <[_; 7]>::try_from(row.values)
                else {
                    return Err(AgentError::fault(
                        "ModelProvider",
                        "a model call has invalid operation identities",
                    ));
                };
                let failure_chain = match failure_chain {
                    QueryValue::Missing => None,
                    QueryValue::Value { value } if value.is_null() => None,
                    QueryValue::Value { value } => Some(
                        serde_json::from_value::<FailureChain>(value).expect("model failure chain"),
                    ),
                    QueryValue::Elements { .. } => unreachable!("failure chain is an object"),
                };
                let mut tools = TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: Some(TimelinePosition {
                        branch_id,
                        sequence: sequence
                            .as_u64()
                            .expect("event sequences are unsigned integers"),
                    }),
                    through: Some(through),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    values: vec![
                                        "step/tool-use-start".into(),
                                        "step/tool-use".into(),
                                    ],
                                },
                                equal("data.turn_id", turn_id.clone().into()),
                                equal("data.request_id", request_id.clone().into()),
                            ],
                        }),
                        select: QuerySelect::Fields {
                            fields: vec![
                                "kind".into(),
                                "data.call_id".into(),
                                "data.call.id".into(),
                            ],
                        },
                        group_by: Vec::new(),
                        pick: None,
                        order_by: Vec::new(),
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::new(256).expect("a page contains call identities"),
                        after: None,
                    }),
                };
                let mut started = Vec::<StartedCall>::new();
                let mut starts = HashMap::new();
                loop {
                    let reply = self.timeline.query(tools.clone()).await?;
                    let QueryOutput::Rows { rows } = reply.result else {
                        unreachable!("tool-use recovery selects identities")
                    };
                    for row in rows {
                        let Ok(
                            [
                                QueryValue::Value {
                                    value: serde_json::Value::String(kind),
                                },
                                start,
                                complete,
                            ],
                        ) = <[_; 3]>::try_from(row.values)
                        else {
                            return Err(AgentError::fault(
                                "ModelProvider",
                                "a tool-use event has no kind",
                            ));
                        };
                        match kind.as_str() {
                            "step/tool-use-start" => {
                                let QueryValue::Value {
                                    value: serde_json::Value::String(id),
                                } = start
                                else {
                                    return Err(AgentError::fault(
                                        "ModelProvider",
                                        "a tool-use start has no call identity",
                                    ));
                                };
                                starts.entry(id.clone()).or_insert(started.len());
                                started.push(StartedCall {
                                    id,
                                    complete: false,
                                });
                            }
                            "step/tool-use" => {
                                let QueryValue::Value {
                                    value: serde_json::Value::String(id),
                                } = complete
                                else {
                                    return Err(AgentError::fault(
                                        "ModelProvider",
                                        "a tool-use has no call identity",
                                    ));
                                };
                                if let Some(index) = starts.get(&id) {
                                    started[*index].complete = true;
                                }
                            }
                            _ => {
                                unreachable!("tool-use recovery selects start and completion facts")
                            }
                        }
                    }
                    let Some(next) = reply.next else {
                        break;
                    };
                    tools
                        .page
                        .as_mut()
                        .expect("call identity queries are paged")
                        .after = Some(next);
                }
                self.complete(
                    &turn_id,
                    &request_id,
                    (&provider_id, &model_id),
                    failure_chain.as_ref(),
                    Err(HostError::failed(CAPABILITY_RELOADING)),
                    Terminal {
                        started: &started,
                        retried: false,
                        shown_thinking_part_id: None,
                    },
                )?;
            }
            let Some(next) = reply.next else {
                break;
            };
            request
                .page
                .as_mut()
                .expect("model operation queries are paged")
                .after = Some(next);
        }
        Ok(through)
    }
    async fn run(
        &self,
        call: ModelCallData,
        cancel: CancellationToken,
        generation: CancellationToken,
    ) -> dim_agent_runtime::Result<()> {
        let span = tracing::info_span!(
            "model.invoke",
            session_id = %self.lifecycle.identity().session_id,
            branch_id = %self.lifecycle.identity().branch_id,
            turn_id = %call.turn_id,
            request_id = %call.request_id,
            outcome = tracing::field::Empty,
        );
        self.binding.constrain(
            &call.request_id,
            call.request.tools.as_deref().map(Vec::as_slice),
        );
        let mut attempt = ConversationAttempt {
            output: Output::new(
                self.timeline.clone(),
                self.progress.clone(),
                call.clone(),
                self.context.request_start_sequence(&call.request_id),
            ),
            context: self.context.clone(),
            request_id: call.request_id.clone(),
        };
        let (result, fault) = if cancel.is_cancelled() {
            let reason = self
                .state
                .lock()
                .unwrap()
                .stop_reason
                .clone()
                .unwrap_or_else(|| CAPABILITY_RELOADING.into());
            (Err(HostError::Cancelled(reason)), None)
        } else {
            let result = AssertUnwindSafe(async {
                crate::context::policy::check_cancel(&cancel)?;
                let mut resolved = match (self.prepared_connection(&call)?, &self.resolver) {
                    (Some(prepared), _) => prepared,
                    (None, Some(resolver)) => {
                        resolver
                            .0
                            .resolve(call.request.clone(), cancel.clone())
                            .await?
                    }
                    (None, None) => ResolvedModelConnection {
                        connection: ModelConnection::Local,
                        failure_policy: None,
                        recovery: None,
                    },
                };
                let destination = resolved.connection.image_destination();
                let request =
                    images::adapt(&call.request, self.files.as_deref(), destination, &cancel)
                        .await?;
                self.context
                    .validate(&call.request_id, request.clone(), cancel.clone())
                    .await?;
                let outcome = recovery::invoke(
                    &self.host,
                    &request,
                    RecoveryContext::Conversation(call.failure_chain.as_ref()),
                    &mut resolved,
                    &cancel,
                    &mut attempt,
                    |stream, attempt, cancel, replay_safe| {
                        Box::pin(consume_output(
                            stream,
                            &mut attempt.output,
                            cancel,
                            replay_safe,
                        ))
                    },
                )
                .await;
                if let Some((turn, _, connection)) = self.state.lock().unwrap().prepared.as_mut()
                    && turn == &call.turn_id
                {
                    *connection = resolved;
                }
                outcome
            })
            .catch_unwind()
            .await;
            match result {
                Ok(result) => (result, None),
                Err(panic) => {
                    let message = panic_message(panic);
                    (
                        Err(HostError::failed(&message)),
                        Some(AgentError::fault("ModelProvider", message)),
                    )
                }
            }
        };
        let mut result = result;
        if let Err(error) = &mut result {
            self.classify_overflow(&call, error, attempt.output.committed());
        }
        let mut output = attempt.output;
        let (outcome, submitted) = {
            let mut state = self.state.lock().unwrap();
            let result = match result {
                Err(HostError::Cancelled(_)) if generation.is_cancelled() => {
                    Err(HostError::Cancelled(CAPABILITY_RELOADING.into()))
                }
                Err(HostError::Cancelled(reason)) => Err(HostError::Cancelled(
                    state.stop_reason.clone().unwrap_or(reason),
                )),
                result => result,
            };
            let outcome = match (&result, &fault) {
                (_, Some(_)) => "defect",
                (Ok(_), _) => "returned",
                (Err(HostError::Cancelled(_)), _) => "interrupted",
                (Err(_), _) => "failure",
            };
            let submitted = self.complete(
                &call.turn_id,
                &call.request_id,
                (&call.request.provider_id, &call.request.model_id),
                call.failure_chain.as_ref(),
                result,
                Terminal {
                    started: &output.started,
                    retried: output.retried(),
                    shown_thinking_part_id: output.shown_thinking_part_id(),
                },
            );
            state.current = None;
            (outcome, submitted)
        };
        match submitted {
            Ok(()) => output.release(&generation).await,
            Err(_) => output.clear_progress(),
        }
        span.record(
            "outcome",
            if submitted.is_err() {
                "defect"
            } else {
                outcome
            },
        );
        AgentError::aggregate(submitted.err().into_iter().chain(fault).collect())
    }
}

#[rutis::service]
impl ModelProvider {
    pub fn progress(&self) -> ModelProgress {
        match &self.0 {
            ProviderDriver::Native(native) => native.progress.get(),
            ProviderDriver::External { progress, .. } => progress.get(),
        }
    }

    #[allow(
        clippy::type_complexity,
        reason = "rutis::service parses the raw callback type syntax"
    )]
    pub async fn observe(
        &self,
        listener: Arc<
            dyn Fn(ModelProgress) -> BoxFuture<'static, std::result::Result<(), rutis::Error>>
                + Send
                + Sync,
        >,
        cancelled: CancelledFn,
    ) {
        match &self.0 {
            ProviderDriver::Native(native) => {
                observe_cell(&native.progress, &native.unloading, listener, cancelled).await
            }
            ProviderDriver::External {
                progress,
                unloading,
            } => observe_cell(progress, unloading, listener, cancelled).await,
        }
    }
}

#[cfg(feature = "testing")]
pub fn set_progress_for_test(provider: &ModelProvider, progress: ModelProgress) {
    match &provider.0 {
        ProviderDriver::Native(native) => native.progress.set(progress),
        ProviderDriver::External { progress: cell, .. } => cell.set(progress),
    }
}

pub struct ModelProviderPlugin {
    service: Key<ModelProvider>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    binding: Key<crate::workspace_tools::tool_binding::ToolBinding>,
    context: Key<ContextPreparation>,
    host: Key<ModelHost>,
    resolver: Option<Key<ProviderConnectionResolver>>,
    files: Option<Key<SessionFiles>>,
    lifecycle: Key<BranchLifecycle>,
}
impl ModelProviderPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Self::with(names, false)
    }
    pub fn process(names: &Names<'_>) -> rutis::Result<Self> {
        Self::with(names, true)
    }
    fn with(names: &Names<'_>, resolves: bool) -> rutis::Result<Self> {
        Ok(Self {
            service: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            binding: names.key()?,
            context: rutis::host::Key::of()
                .instance(names.instance(dim_agent_runtime::BRANCH_GROUP)?),
            host: names.key()?,
            resolver: resolves.then(|| names.key()).transpose()?,
            files: names
                .registered::<SessionFiles>()
                .then(|| names.key())
                .transpose()?,
            lifecycle: names.key()?,
        })
    }
}
impl DynPlugin for ModelProviderPlugin {
    fn name(&self) -> &str {
        "ModelProvider"
    }
    fn injects(&self) -> Vec<TypeKey> {
        let mut keys = vec![
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.binding.erase(),
            self.context.erase(),
            self.host.erase(),
            self.lifecycle.erase(),
        ];
        keys.extend(self.resolver.as_ref().map(Key::erase));
        keys
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let binding = ctx.require_at(&self.binding)?;
            let context = ctx.require_at(&self.context)?;
            let host = ctx.require_at(&self.host)?;
            let resolver = match &self.resolver {
                Some(key) => Some(ctx.require_at(key)?),
                None => None,
            };
            let files = self.files.as_ref().and_then(|key| ctx.get_at(key));
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let native = Arc::new(NativeModelProvider {
                state: Mutex::new(ModelState::default()),
                tasks: TaskTracker::new(),
                errors: Mutex::new(Vec::new()),
                binding,
                context,
                host,
                resolver,
                files,
                timeline,
                lifecycle,
                unloading: CancellationToken::new(),
                progress: Arc::new(StateCell::new(ModelProgress::default())),
            });
            let owner = native.clone();
            ctx.effect(move || async move {
                {
                    let mut state = owner.state.lock().unwrap();
                    state.closed = true;
                    if let Some(cancel) = &state.current {
                        cancel.cancel();
                    }
                }
                owner.tasks.close();
                owner.tasks.wait().await;
                owner.unloading.cancel();
                AgentError::aggregate(owner.errors.lock().unwrap().clone()).map_err(Into::into)
            })?;
            let owner = native.clone();
            let failures = dispatcher.clone();
            let lifecycle = ctx.cancellation_token();
            let read = owner.clone();
            dispatcher
                .consume(
                    ctx,
                    "ModelProvider".into(),
                    ["model/call", "stop/interrupt", "turn/start", "turn/end"]
                        .map(String::from)
                        .to_vec(),
                    Arc::new(move || {
                        let read = read.clone();
                        Box::pin(async move { read.rebuild().await })
                    }),
                    Arc::new(move |event| {
                        let owner = owner.clone();
                        let failures = failures.clone();
                        let lifecycle = lifecycle.clone();
                        Box::pin(async move {
                            if let EventKind::StopInterrupt(data) = &event.kind {
                                let mut state = owner.state.lock().unwrap();
                                state.interrupted = Some(data.reason.clone());
                                if let Some(cancel) = state.current.clone() {
                                    state.stop_reason = Some(data.reason.clone());
                                    cancel.cancel();
                                }
                                return Ok(());
                            }
                            if matches!(event.kind, EventKind::TurnStart(_) | EventKind::TurnEnd(_))
                            {
                                let mut state = owner.state.lock().unwrap();
                                state.interrupted = None;
                                if let EventKind::TurnEnd(end) = &event.kind
                                    && state
                                        .prepared
                                        .as_ref()
                                        .is_some_and(|(turn, _, _)| turn == &end.turn_id)
                                {
                                    state.prepared = None;
                                }
                                return Ok(());
                            }
                            let EventKind::ModelCall(call) = &event.kind else {
                                unreachable!()
                            };
                            let mut state = owner.state.lock().unwrap();
                            if state.closed {
                                return Err(AgentError::Closed("ModelProvider".into()));
                            }
                            if state.current.is_some() {
                                return Err(AgentError::fault(
                                    "ModelProvider",
                                    "concurrent model calls",
                                ));
                            }
                            if let Some(reason) = state.interrupted.clone() {
                                drop(state);
                                return owner.complete(
                                    &call.turn_id,
                                    &call.request_id,
                                    (&call.request.provider_id, &call.request.model_id),
                                    call.failure_chain.as_ref(),
                                    Err(HostError::Cancelled(reason)),
                                    Terminal {
                                        started: &[],
                                        retried: false,
                                        shown_thinking_part_id: None,
                                    },
                                );
                            }
                            state.stop_reason = None;
                            let cancel = lifecycle.child_token();
                            let generation = lifecycle.clone();
                            state.current = Some(cancel.clone());
                            let call = call.clone();
                            let worker = owner.clone();
                            owner.tasks.spawn(async move {
                                let result = AssertUnwindSafe(worker.run(call, cancel, generation))
                                    .catch_unwind()
                                    .await
                                    .map_err(|panic| {
                                        AgentError::fault("ModelProvider", panic_message(panic))
                                    })
                                    .and_then(|result| result);
                                if let Err(error) = result {
                                    worker.errors.lock().unwrap().push(error.clone());
                                    failures.fail(error.into());
                                }
                            });
                            Ok(())
                        })
                    }),
                )
                .await?;
            ctx.provide_at(
                self.service.clone(),
                Arc::new(ModelProvider(ProviderDriver::Native(native))),
            )?;
            Ok(Effect::Done)
        })
    }
}
