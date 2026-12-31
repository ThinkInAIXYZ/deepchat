use crate::{
    host::{HostError, HostFuture, ToolConcurrency, ToolExecutionContext},
    tool_registry::{ToolContribution, ToolHandler, ToolRegistry, definition},
    workspace_tools::background::{WAKE_TASK_TAG, tagged},
};
use dim_agent_runtime::{
    AgentBuilder, CAPABILITY_RELOADING, Dispatcher, LineCall, Names, QueryFilter, QueryOperand,
    QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, SessionScope, Timeline,
    TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const WAIT_TOOL: &str = "wait";
const DEFAULT_TIMEOUT_MS: u64 = 300_000;

pub fn feature() -> dim_agent_runtime::Feature {
    dim_agent_runtime::Feature::new("Wait")
        .session("Wait", |names| Ok(Box::new(WaitPlugin::new(names)?)))
        .branch("WaitBranch", |names| {
            Ok(Box::new(WaitBranchPlugin::new(names)?))
        })
}

pub fn install(builder: &mut AgentBuilder) {
    builder.require_feature(feature());
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Arrival {
    BackgroundTask(String),
    Steer,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    tag = "reason",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WaitResult {
    Notification {
        task_ids: Vec<String>,
        waited_ms: u64,
    },
    UserSteer {
        waited_ms: u64,
    },
    AlreadyNotified {
        task_ids: Vec<String>,
        waited_ms: u64,
    },
    Timeout {
        waited_ms: u64,
    },
    Interrupted {
        waited_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WaitCallError {
    #[error("wait is already running in this session.")]
    AlreadyWaiting,
    #[error("capability reloading")]
    Reloading,
}

#[derive(Default)]
struct State {
    staged: HashMap<String, Arrival>,
    arrivals: HashMap<String, Arrival>,
    pending: VecDeque<String>,
    notified: HashSet<String>,
    waiting: bool,
    open: bool,
}

impl State {
    fn retire(&mut self, input_id: &str) -> Option<Arrival> {
        self.pending.retain(|pending| pending != input_id);
        self.arrivals
            .remove(input_id)
            .or_else(|| self.staged.remove(input_id))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitCallRequest {
    #[serde(default)]
    pub task_id: Option<String>,
    pub timeout_ms: u64,
}

pub struct Wait {
    state: Mutex<State>,
    arrived: Notify,
    generation: CancellationToken,
    calls: TaskTracker,
    #[cfg(feature = "testing")]
    subscribed: Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>>,
}

#[rutis::service]
impl Wait {
    pub async fn wait(&self, request: WaitCallRequest) -> Result<WaitResult, WaitCallError> {
        self.arrival(
            request.task_id.as_deref(),
            Duration::from_millis(request.timeout_ms),
        )
        .await
    }

    async fn rebuild(&self, timeline: &Timeline) -> dim_agent_runtime::Result<u64> {
        let reply = timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through: Some(timeline.committed()),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["turn/start".into(), "turn/end".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["kind".into()],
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
            unreachable!("wait recovery selects the latest turn control kind")
        };
        let open = rows.first().is_some_and(|row| {
            matches!(row.values.first(),
            Some(QueryValue::Value { value: Value::String(kind) }) if kind == "turn/start")
        });
        self.state.lock().unwrap().open = open;
        Ok(reply.through)
    }
    fn consume(&self, event: &AgentEvent) {
        let mut state = self.state.lock().unwrap();
        match &event.kind {
            EventKind::TurnStart(_) => state.open = true,
            EventKind::TurnEnd(_) => {
                state.open = false;
                state.staged.clear();
                state.arrivals.clear();
                state.pending.clear();
                state.notified.clear();
            }
            EventKind::InputMessage(_) if !state.open => {}
            EventKind::InputMessage(data) => {
                let arrival = match tagged(event, WAKE_TASK_TAG) {
                    Some(task_id) => Arrival::BackgroundTask(task_id.to_owned()),
                    None if data.effective_mode() == InputMode::Steer => Arrival::Steer,
                    None => return,
                };
                state.staged.insert(event.id.clone(), arrival);
            }
            EventKind::InputApplied(data) => {
                let Some(arrival) = state.staged.remove(&data.input_id) else {
                    return;
                };
                state.arrivals.insert(data.input_id.clone(), arrival);
                state.pending.push_back(data.input_id.clone());
                drop(state);
                self.arrived.notify_waiters();
            }
            EventKind::InputConsumed(data) => {
                if let Some(Arrival::BackgroundTask(task_id)) = state.retire(&data.input_id) {
                    state.notified.insert(task_id);
                }
            }
            EventKind::InputDeleted(data) => {
                state.retire(&data.input_id);
            }
            _ => {}
        }
    }

    fn take(&self, task_id: Option<&str>) -> Result<Option<Arrival>, WaitCallError> {
        let mut state = self.state.lock().unwrap();
        if self.generation.is_cancelled() {
            return Err(WaitCallError::Reloading);
        }
        let index = state
            .pending
            .iter()
            .position(|id| state.arrivals.get(id) == Some(&Arrival::Steer))
            .or_else(|| {
                state
                    .pending
                    .iter()
                    .position(|id| match state.arrivals.get(id) {
                        Some(Arrival::BackgroundTask(id)) => {
                            task_id.is_none_or(|task_id| task_id == id)
                        }
                        Some(Arrival::Steer) | None => false,
                    })
            });
        let Some(index) = index else {
            return Ok(None);
        };
        let input_id = state.pending.remove(index).expect("a found position");
        Ok(state.arrivals.get(&input_id).cloned())
    }

    fn notified(&self, task_id: &str) -> bool {
        self.state.lock().unwrap().notified.contains(task_id)
    }

    async fn arrival(
        &self,
        task_id: Option<&str>,
        timeout: Duration,
    ) -> Result<WaitResult, WaitCallError> {
        let _call = {
            let mut state = self.state.lock().unwrap();
            if self.generation.is_cancelled() {
                return Err(WaitCallError::Reloading);
            }
            if state.waiting {
                return Err(WaitCallError::AlreadyWaiting);
            }
            state.waiting = true;
            self.calls.token()
        };
        let _release = std::mem::DropGuard::new(&self.state, |state: &Mutex<State>| {
            state.lock().unwrap().waiting = false;
        });
        let started = Instant::now();
        let waited = || started.elapsed().as_millis() as u64;
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            let arrived = self.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if let Some(arrival) = self.take(task_id)? {
                return Ok(match arrival {
                    Arrival::Steer => WaitResult::UserSteer {
                        waited_ms: waited(),
                    },
                    Arrival::BackgroundTask(id) => WaitResult::Notification {
                        task_ids: vec![id],
                        waited_ms: waited(),
                    },
                });
            }
            if let Some(id) = task_id.filter(|id| self.notified(id)) {
                return Ok(WaitResult::AlreadyNotified {
                    task_ids: vec![id.to_owned()],
                    waited_ms: waited(),
                });
            }
            #[cfg(feature = "testing")]
            {
                let signal = self.subscribed.lock().unwrap().take();
                if let Some(signal) = signal {
                    let _ = signal.send(());
                }
            }
            let result = tokio::select! {
                _ = self.generation.cancelled() => return Err(WaitCallError::Reloading),
                _ = &mut arrived => continue,
                _ = &mut deadline => WaitResult::Timeout { waited_ms: waited() },
            };
            return if self.generation.is_cancelled() {
                Err(WaitCallError::Reloading)
            } else {
                Ok(result)
            };
        }
    }
}

#[cfg(feature = "testing")]
pub fn subscribe(wait: &Wait) -> testing::Subscription {
    let (signal, subscribed) = tokio::sync::mpsc::unbounded_channel();
    *wait.subscribed.lock().unwrap() = Some(signal);
    testing::Subscription { signal: subscribed }
}

fn wait_definition() -> ToolDefinition {
    let mut definition = definition(
        WAIT_TOOL,
        "Wait until a background task (like exec or agent) finishes, the user or a line of this session sends you a steer, or the timeout elapses. Pass a taskId to wait for one specific task, or omit it to wake on any.",
        json!({
            "type": "object",
            "properties": {
                "taskId": {
                    "type": "string",
                    "description": "Optional background task id to wait for. Omit to wait for any background task."
                },
                "timeoutMs": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": DEFAULT_TIMEOUT_MS,
                    "default": DEFAULT_TIMEOUT_MS,
                    "description": "Wait timeout in milliseconds, from 1 through 300000 inclusive. Default: 300000. This limits the wait call, not the background task."
                }
            }
        }),
    );
    definition.risk = Some("session".into());
    definition
}

struct WaitTool {
    scope: Arc<SessionScope>,
}
impl WaitTool {
    async fn run(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        let task_id = match call.input.get("taskId") {
            None => None,
            Some(Value::String(id)) => Some(id.clone()),
            Some(_) => return Ok(ToolResult::error("wait taskId must be a string.")),
        };
        let timeout_ms = match call.input.get("timeoutMs") {
            None => DEFAULT_TIMEOUT_MS,
            Some(value) => match value.as_f64() {
                Some(ms) if ms.fract() == 0.0 && ms > 0.0 && ms <= DEFAULT_TIMEOUT_MS as f64 => {
                    ms as u64
                }
                Some(ms) if ms.fract() == 0.0 && ms > DEFAULT_TIMEOUT_MS as f64 => {
                    return Ok(ToolResult::error(format!(
                        "wait timeoutMs must be less than or equal to {DEFAULT_TIMEOUT_MS}."
                    )));
                }
                _ => {
                    return Ok(ToolResult::error(
                        "wait timeoutMs must be a positive integer.",
                    ));
                }
            },
        };
        let request = WaitCallRequest {
            task_id,
            timeout_ms,
        };
        let call = self.scope.line_call(LineCall::new(
            context.branch_id.clone(),
            "wait",
            "wait",
            vec![serde_json::to_value(&request).expect("a wait request is data")],
        ));
        let started = std::time::Instant::now();
        let result = tokio::select! {
            reply = call => match reply {
                Ok(reply) => serde_json::from_value::<WaitResult>(reply.unwrap_or_default())
                    .map_err(|error| HostError::failed(error.to_string()))?,
                Err(dim_agent_runtime::RouteError::Owner {
                    code: Some(code),
                    message,
                    ..
                }) if code == "AlreadyWaiting" => return Ok(ToolResult::error(message)),
                Err(dim_agent_runtime::RouteError::Owner {
                    code: Some(code),
                    ..
                }) if code == "Reloading" => {
                    return Err(HostError::Cancelled(CAPABILITY_RELOADING.into()));
                }
                Err(error) => return Err(HostError::failed(error.to_string())),
            },
            _ = cancel.cancelled() => WaitResult::Interrupted {
                waited_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            },
        };
        let content = match &result {
            WaitResult::Notification { task_ids, .. } => {
                format!("wait ended: notification ({})", task_ids.join(", "))
            }
            WaitResult::UserSteer { .. } => "wait ended: steer".into(),
            WaitResult::AlreadyNotified { task_ids, .. } => format!(
                "wait ended: notification ({}) was already delivered above.",
                task_ids.join(", ")
            ),
            WaitResult::Interrupted { .. } => "wait ended: interrupted".into(),
            WaitResult::Timeout { .. } => "wait ended: timeout".into(),
        };
        let Value::Object(structured) =
            serde_json::to_value(&result).expect("a wait result is an object")
        else {
            unreachable!("a wait result is an object")
        };
        Ok(ToolResult {
            structured_content: Some(structured),
            ..ToolResult::text(content)
        })
    }
}
impl ToolHandler for WaitTool {
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Concurrent
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(self.run(call, context, cancel))
    }
}

pub struct WaitPlugin {
    scope: Key<SessionScope>,
    tools: Key<ToolRegistry>,
}
impl WaitPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            scope: names.key()?,
            tools: names.key()?,
        })
    }
}
impl DynPlugin for WaitPlugin {
    fn name(&self) -> &str {
        "Wait"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.scope.erase(), self.tools.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let scope = ctx.require_at(&self.scope)?;
            let tools = ctx.require_at(&self.tools)?;
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: wait_definition(),
                    handler: Arc::new(WaitTool { scope }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}
pub struct WaitBranchPlugin {
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    wait: Key<Wait>,
}
impl WaitBranchPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            timeline: names.key()?,
            dispatcher: names.key()?,
            wait: names.key()?,
        })
    }
}
impl DynPlugin for WaitBranchPlugin {
    fn name(&self) -> &str {
        "WaitBranch"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.timeline.erase(), self.dispatcher.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let wait = Arc::new(Wait {
                state: Mutex::new(State::default()),
                arrived: Notify::new(),
                generation: ctx.cancellation_token(),
                calls: TaskTracker::new(),
                #[cfg(feature = "testing")]
                subscribed: Mutex::new(None),
            });
            let closing = wait.clone();
            ctx.effect(move || async move {
                {
                    let _state = closing.state.lock().unwrap();
                    closing.generation.cancel();
                    closing.calls.close();
                }
                closing.calls.wait().await;
                Ok(())
            })?;
            let rebuild = wait.clone();
            let consumer = wait.clone();
            dispatcher
                .consume(
                    ctx,
                    "Wait".into(),
                    [
                        "input/message",
                        "input/applied",
                        "input/consumed",
                        "input/deleted",
                        "turn/start",
                        "turn/end",
                    ]
                    .map(String::from)
                    .to_vec(),
                    Arc::new(move || {
                        let rebuild = rebuild.clone();
                        let timeline = timeline.clone();
                        Box::pin(async move { rebuild.rebuild(&timeline).await })
                    }),
                    Arc::new(move |event| {
                        consumer.consume(&event);
                        Box::pin(async { Ok(()) })
                    }),
                )
                .await?;
            ctx.provide_at(
                rutis::host::Key::<Wait>::of().instance(rutis::host::CtxHost::instance(ctx)),
                wait.clone(),
            )?;
            ctx.provide_at(self.wait.clone(), wait)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(feature = "testing")]
pub mod testing {
    pub struct Subscription {
        pub(super) signal: tokio::sync::mpsc::UnboundedReceiver<()>,
    }
    impl Subscription {
        pub async fn subscribed(&mut self) {
            let _ = self.signal.recv().await;
        }
    }
}
