use crate::fold::{self, Conclusion, ConclusionAction, Decision, Fold, TurnEnd};
use crate::text::{self, GoalTexts, Live};
use dim_agent_capabilities::settings::{ReadUser, Settings, SettingsScope};
use dim_agent_capabilities::timeline_tree::TimelineTree;
use dim_agent_runtime::{
    AgentError, BoxFuture, BranchLifecycle, BranchOptions, Dispatcher, Names, QueryComparison,
    QueryFilter, QueryOperand, QueryOrder, QueryOrderKey, QueryOutput, QueryPage, QueryPick,
    QuerySelect, QuerySpec, QueryValue, SessionLifecycle, Timeline, TimelineQuery,
    TimelineQueryDirection, TimelineQueryScope,
};
use dim_agent_types::{
    AgentEvent, BranchSource, EventDraft, EventKind, ExecStatus, GoalRead, GoalRun, GoalRunRead,
    InputBlock, InputMessageData, InterruptScope, TurnEndData, TurnOutcome,
};
use rutis::Ctx;
use rutis::host::{CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(crate) mod recovery;
mod restore;

const SOURCE: &str = "goal";

const CLOSING_GRACE: Duration = Duration::from_millis(250);

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Change {
    Set {
        objective: String,
        judge: text::Judge,
    },
    Edit {
        objective: String,
    },
    Pause {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "pause_run"
        )]
        run: Option<u64>,
    },
    Resume,
    Clear,
    Report {
        completed: bool,
        summary: String,
    },
}

fn pause_run<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u64>, D::Error> {
    dim_agent_types::deserialize_event_sequence(value).map(Some)
}

impl Change {
    fn trigger(&self, branch: &str) -> InputMessageData {
        match self {
            Self::Set { objective, judge } => text::set(branch, objective, *judge),
            Self::Edit { objective } => text::edit(branch, objective),
            Self::Pause { .. } => text::pause(branch),
            Self::Resume => text::resume(branch),
            Self::Clear => text::clear(branch),
            Self::Report { completed, summary } => text::report(
                branch,
                if *completed { "completed" } else { "blocked" },
                summary,
            ),
        }
    }

    pub(crate) fn invalid(&self) -> Option<TextError> {
        match self {
            Self::Set { objective, .. } | Self::Edit { objective } => {
                Self::objective_error(objective)
            }
            Self::Report { summary, .. } => Self::summary_error(summary),
            _ => None,
        }
    }

    pub(crate) fn objective_error(objective: &str) -> Option<TextError> {
        (!text::valid(objective, text::OBJECTIVE_MAX_CHARS)).then_some(TextError::Objective)
    }

    pub(crate) fn summary_error(summary: &str) -> Option<TextError> {
        (!text::valid(summary, text::SUMMARY_MAX_CHARS)).then_some(TextError::Summary)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextError {
    Objective,
    Summary,
}

impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Objective => write!(
                f,
                "objective must be 1 to {} characters",
                text::OBJECTIVE_MAX_CHARS
            ),
            Self::Summary => {
                write!(
                    f,
                    "summary must be 1 to {} characters",
                    text::SUMMARY_MAX_CHARS
                )
            }
        }
    }
}

pub struct GoalLine {
    owner: Arc<Owner>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum GoalLineFailure {
    InvalidInput(String),
    NoGoal(String),
    RunNotActive(String),
    InUse(String),
    Closed(String),
    UnknownBranch(String),
    InputBlocked(String),
    BranchEnded(String),
    BranchRefused {
        refusal: dim_agent_runtime::BranchRefusal,
        message: String,
    },
    Storage(String),
    StorageBusy(String),
    PublicationUnknown(String),
    Build(String),
    Cancelled(String),
    Reloading(String),
    AmbiguousSubmission(String),
    PartialSubmission(String),
    Fault {
        component: String,
        message: String,
    },
    Framework {
        message: String,
        plugin: Option<Box<GoalLineFailure>>,
    },
    Multiple(Vec<GoalLineFailure>),
}

impl GoalLineFailure {
    pub(crate) fn of(error: AgentError) -> Self {
        match error {
            AgentError::InvalidInput(message) => Self::InvalidInput(message),
            AgentError::InUse(message) => Self::InUse(message),
            AgentError::Closed(message) => Self::Closed(message),
            AgentError::UnknownBranch(message) => Self::UnknownBranch(message),
            AgentError::InputBlocked(message) => Self::InputBlocked(message),
            AgentError::BranchEnded(message) => Self::BranchEnded(message),
            AgentError::BranchRefused { refusal, message } => {
                Self::BranchRefused { refusal, message }
            }
            AgentError::Storage(message) => Self::Storage(message),
            AgentError::StorageBusy(message) => Self::StorageBusy(message),
            AgentError::PublicationUnknown(message) => Self::PublicationUnknown(message),
            AgentError::Build(message) => Self::Build(message),
            AgentError::Cancelled(message) => Self::Cancelled(message),
            AgentError::Reloading(message) => Self::Reloading(message),
            AgentError::AmbiguousSubmission(message) => Self::AmbiguousSubmission(message),
            AgentError::PartialSubmission(message) => Self::PartialSubmission(message),
            AgentError::Fault { component, message } => Self::Fault { component, message },
            AgentError::Framework(kind) => match kind.as_ref() {
                rutis::host::ErrorKind::PluginFailed(source) => {
                    match source.downcast_ref::<AgentError>() {
                        Some(error) => Self::Framework {
                            message: kind.to_string(),
                            plugin: Some(Box::new(Self::of(error.clone()))),
                        },
                        None => Self::Framework {
                            message: kind.to_string(),
                            plugin: None,
                        },
                    }
                }
                _ => Self::Framework {
                    message: kind.to_string(),
                    plugin: None,
                },
            },
            AgentError::Multiple(errors) => {
                Self::Multiple(errors.into_iter().map(Self::of).collect())
            }
        }
    }

    pub(crate) fn into_agent(self) -> AgentError {
        match self {
            Self::InvalidInput(message) => AgentError::InvalidInput(message),
            Self::RunNotActive(branch) => {
                AgentError::InvalidInput(format!("Goal run is not active on {branch}."))
            }
            Self::NoGoal(branch) => AgentError::InvalidInput(format!("No goal on {branch}.")),
            Self::InUse(message) => AgentError::InUse(message),
            Self::Closed(message) => AgentError::Closed(message),
            Self::UnknownBranch(message) => AgentError::UnknownBranch(message),
            Self::InputBlocked(message) => AgentError::InputBlocked(message),
            Self::BranchEnded(message) => AgentError::BranchEnded(message),
            Self::BranchRefused { refusal, message } => {
                AgentError::BranchRefused { refusal, message }
            }
            Self::Storage(message) => AgentError::Storage(message),
            Self::StorageBusy(message) => AgentError::StorageBusy(message),
            Self::PublicationUnknown(message) => AgentError::PublicationUnknown(message),
            Self::Build(message) => AgentError::Build(message),
            Self::Cancelled(message) => AgentError::Cancelled(message),
            Self::Reloading(message) => AgentError::Reloading(message),
            Self::AmbiguousSubmission(message) => AgentError::AmbiguousSubmission(message),
            Self::PartialSubmission(message) => AgentError::PartialSubmission(message),
            Self::Fault { component, message } => AgentError::Fault { component, message },
            Self::Framework { message, plugin } => match plugin {
                Some(plugin) => AgentError::Framework(Arc::new(
                    rutis::host::ErrorKind::PluginFailed(Box::new(plugin.into_agent())),
                )),
                None => AgentError::fault("framework", message),
            },
            Self::Multiple(errors) => {
                AgentError::Multiple(errors.into_iter().map(Self::into_agent).collect())
            }
        }
    }
}

impl From<AgentError> for GoalLineFailure {
    fn from(error: AgentError) -> Self {
        Self::of(error)
    }
}

impl std::fmt::Display for GoalLineFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RunNotActive(branch) => write!(f, "Goal run is not active on {branch}."),
            Self::NoGoal(branch) => write!(f, "No goal on {branch}."),
            other => std::fmt::Display::fmt(&other.clone().into_agent(), f),
        }
    }
}

#[rutis::service]
impl GoalLine {
    pub async fn read(&self) -> Result<GoalRead, GoalLineFailure> {
        self.owner
            .current(|_, read| read)
            .await
            .map_err(GoalLineFailure::of)
    }

    pub async fn read_run(&self, sequence: u64) -> Result<GoalRunRead, GoalLineFailure> {
        let (current, start, cached) = self
            .owner
            .current(|state, read| (read, state.start, state.runs.cached(sequence)))
            .await?;
        let run = match cached {
            Some(run) => Some(run),
            None => {
                crate::read::history(&current, start, sequence, &|query| {
                    Box::pin(self.owner.timeline.query(query))
                })
                .await?
            }
        };
        Ok(GoalRunRead { current, run })
    }

    pub async fn change(&self, change: Change) -> Result<u64, GoalLineFailure> {
        self.owner.change(change).await
    }
}

pub(crate) const KEYS: &[&str] = &[
    "branch/start",
    "session/forked",
    "branch/create",
    "branch/create-failed",
    "branch/ended",
    "input/message",
    "input/consumed",
    "input/deleted",
    "turn/start",
    "turn/end",
    "stop/interrupt",
    "exec/started",
    "exec/ended",
];

const INHERITED_PAGE: u64 = 64;
const REPLY_PAGE: u64 = 256;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    #[serde(default, deserialize_with = "optional_non_null")]
    max_continuations: Option<u64>,
}

fn optional_non_null<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    u64::deserialize(deserializer).map(Some)
}

pub struct GoalBranch {
    instance: rutis::host::InstanceId,
    dispatcher: Key<Dispatcher>,
    timeline: Key<Timeline>,
    tree: Key<TimelineTree>,
    scope: Key<dim_agent_runtime::SessionScope>,
    settings: Key<Settings>,
    lifecycle: Key<BranchLifecycle>,
    phase: Key<BranchLifecycle>,
    session: Key<SessionLifecycle>,
    texts: Arc<GoalTexts>,
}

impl GoalBranch {
    pub fn new(names: &Names<'_>, texts: Arc<GoalTexts>) -> rutis::Result<Self> {
        Ok(Self {
            instance: names.instance(dim_agent_runtime::BRANCH_GROUP)?,
            dispatcher: names.key()?,
            timeline: names.key()?,
            tree: names.key()?,
            scope: names.key()?,
            settings: names.key()?,
            lifecycle: names.key()?,
            phase: names.key()?,
            session: names.key()?,
            texts,
        })
    }
}

impl DynPlugin for GoalBranch {
    fn name(&self) -> &str {
        "GoalBranch"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.lifecycle.erase(),
            self.dispatcher.erase(),
            self.timeline.erase(),
            self.tree.erase(),
            self.settings.erase(),
            self.phase.erase(),
            self.session.erase(),
            self.scope.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let tree = ctx.require_at(&self.tree)?;
            let scope = ctx.require_at(&self.scope)?;
            let settings = ctx.require_at(&self.settings)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let phase = ctx.require_at(&self.phase)?;
            let session = ctx.require_at(&self.session)?;
            let stop = CancellationToken::new();
            let (resolved, _) = watch::channel(false);
            let (stepped, _) = watch::channel(0);
            let (write_status, _) = watch::channel(Ok(()));
            let identity = lifecycle.identity();
            let owner = Arc::new(Owner {
                scope,
                branch_id: identity.branch_id.clone(),
                #[cfg(feature = "testing")]
                session_id: identity.session_id.clone(),
                timeline,
                dispatcher: dispatcher.clone(),
                tree,
                settings,
                texts: self.texts.clone(),
                phase: phase.clone(),
                session: session.clone(),
                stop: stop.clone(),
                tasks: TaskTracker::new(),
                work: TaskTracker::new(),
                resolved,
                stepped,
                write_status,
                state: Mutex::new(State::default()),
                write: tokio::sync::Mutex::new(()),
            });
            let cleanup = owner.clone();
            ctx.effect(move || async move {
                cleanup.stop.cancel();
                cleanup.work.close();
                cleanup.work.wait().await;
                cleanup.tasks.close();
                cleanup.tasks.wait().await;
                cleanup.pause_closing().await?;
                Ok(())
            })?;
            let closing = owner.clone();
            let lifecycle = phase.clone();
            owner.tasks.spawn(async move {
                tokio::select! {
                    _ = lifecycle.closing() => {
                        closing.stop.cancel();
                        closing.state.lock().unwrap().decisions.cancel();
                        closing.work.close();
                        closing.work.wait().await;
                        if let Err(error) = closing.pause_closing().await {
                            closing.dispatcher.fail(error.into());
                        }
                    },
                    _ = closing.stop.cancelled() => {},
                }
            });
            let resolve = owner.clone();
            owner.tasks.spawn(async move {
                let active = tokio::select! {
                    active = resolve.phase.activated() => active,
                    _ = resolve.stop.cancelled() => false,
                };
                if active
                    && !resolve.stopped()
                    && let Ok(info) = resolve
                        .tree
                        .line(resolve.branch_id.clone())
                        .map(|entry| entry.info)
                {
                    let evaluation = match &info.source {
                        Some(BranchSource::Host { operation_id }) => {
                            fold::evaluation_of_operation(operation_id)
                        }
                        _ => None,
                    };
                    if let (Some(parent), Some(evaluation)) = (info.parent.clone(), evaluation) {
                        resolve.state.lock().unwrap().role = Some(Role {
                            branch: parent,
                            evaluation,
                        });
                    }
                }
                resolve.resolved.send_replace(true);
            });
            let rebuilding = owner.clone();
            let consuming = owner.clone();
            dispatcher
                .consume(
                    ctx,
                    "Goal".into(),
                    KEYS.iter()
                        .copied()
                        .chain([recovery::KEY, recovery::RUN_KEY])
                        .map(str::to_owned)
                        .collect(),
                    Arc::new(move || {
                        let owner = rebuilding.clone();
                        Box::pin(async move { owner.rebuild().await })
                    }),
                    Arc::new(move |event| {
                        let owner = consuming.clone();
                        Box::pin(async move { owner.ingest(&event).await })
                    }),
                )
                .await?;
            ctx.provide_at(
                rutis::host::Key::<GoalLine>::of().instance(self.instance),
                Arc::new(GoalLine { owner }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone)]
struct Role {
    branch: String,
    evaluation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retry {
    TurnEnd,
    Settle,
}

#[derive(PartialEq, Eq)]
enum Admission {
    Taken,
    Held,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answers {
    Change,
    TurnEnd {
        limit: Option<u64>,
        progress: Option<fold::Progress>,
    },
    EvaluatedContinuation {
        evaluation: u64,
        limit: Option<u64>,
    },
    Conclusion(u64),
    EvaluationFailed(u64),
    Interrupt,
    Evaluated,
}

impl Answers {
    fn pause(&self, fold: &fold::Fold, after: u64) -> Option<&'static str> {
        match *self {
            Answers::TurnEnd { limit, progress } => fold.pause_at_end(after, limit, progress),
            Answers::EvaluatedContinuation { evaluation, limit } => {
                fold.pause_at_conclusion(after, evaluation, limit)
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct State {
    fold: Fold,
    runs: recovery::Runs,
    source_through: u64,
    decisions: CancellationToken,
    decision_tasks: TaskTracker,
    terminating: bool,
    start: Option<u64>,
    role: Option<Role>,
    in_flight: HashSet<String>,
    retry: HashMap<String, Retry>,
    written: std::collections::BTreeSet<u64>,
    recorded: u64,
    last_write: u64,
    closing_grace: bool,
    deferred: VecDeque<DeferredRecord>,
}

struct DeferredRecord {
    after: u64,
    status: text::State,
    answers: Answers,
}

impl State {
    fn answered(&self, after: u64) -> bool {
        self.fold.last_change > after || after < self.recorded || self.written.contains(&after)
    }

    fn stale(&self, after: u64, answers: Answers) -> bool {
        if self.answered(after) {
            return true;
        }
        match answers {
            Answers::Change => self.fold.pending_change() != Some(after),
            Answers::TurnEnd { .. } | Answers::EvaluatedContinuation { .. } => {
                answers.pause(&self.fold, after).is_none()
            }
            Answers::Conclusion(evaluation) => !self.fold.conclusion_decides(after, evaluation),
            Answers::EvaluationFailed(evaluation) => !self.fold.pauses_at_failure(evaluation),
            Answers::Interrupt | Answers::Evaluated => false,
        }
    }
}

struct Owner {
    branch_id: String,
    #[cfg(feature = "testing")]
    session_id: String,
    timeline: Arc<Timeline>,
    dispatcher: Arc<Dispatcher>,
    tree: Arc<TimelineTree>,
    scope: Arc<dim_agent_runtime::SessionScope>,
    settings: Arc<Settings>,
    texts: Arc<GoalTexts>,
    phase: Arc<BranchLifecycle>,
    session: Arc<SessionLifecycle>,
    stop: CancellationToken,
    tasks: TaskTracker,
    work: TaskTracker,
    resolved: watch::Sender<bool>,
    stepped: watch::Sender<u64>,
    write_status: watch::Sender<Result<(), AgentError>>,
    state: Mutex<State>,
    write: tokio::sync::Mutex<()>,
}

impl Owner {
    fn stopped(&self) -> bool {
        self.stop.is_cancelled()
    }

    async fn resolved(&self) {
        let mut resolved = self.resolved.subscribe();
        while !*resolved.borrow() {
            if resolved.changed().await.is_err() {
                return;
            }
        }
    }

    async fn write_input(
        &self,
        line: &str,
        method: &'static str,
        input: &InputMessageData,
    ) -> Result<serde_json::Value, AgentError> {
        let arg = serde_json::to_value(input)
            .map_err(|error| AgentError::fault("Goal", error.to_string()))?;
        self.scope
            .line_call(dim_agent_runtime::LineCall::new(
                line,
                "timelineContext",
                method,
                vec![arg],
            ))
            .await
            .map_err(AgentError::from)
            .map(|reply| reply.unwrap_or(serde_json::Value::Null))
    }

    async fn write(&self, input: InputMessageData) -> Result<Arc<AgentEvent>, AgentError> {
        let write = self.write_input(&self.branch_id, "input", &input).await?;
        let write: dim_agent_runtime::InputWrite = serde_json::from_value(write)
            .map_err(|error| AgentError::fault("Goal", error.to_string()))?;
        let event = write.event;
        let mut state = self.state.lock().unwrap();
        state.last_write = state.last_write.max(event.sequence);
        drop(state);
        Ok(event)
    }

    async fn write_if_head(
        &self,
        input: InputMessageData,
        head: u64,
    ) -> Result<Option<Arc<AgentEvent>>, AgentError> {
        let arg = serde_json::to_value(&input)
            .map_err(|error| AgentError::fault("Goal", error.to_string()))?;
        let reply = self
            .scope
            .line_call(dim_agent_runtime::LineCall::new(
                self.branch_id.clone(),
                "timelineContext",
                "inputIfHead",
                vec![arg, serde_json::json!(head)],
            ))
            .await
            .map_err(AgentError::from)?;
        let event: Option<Arc<AgentEvent>> = serde_json::from_value(reply.unwrap_or_default())
            .map_err(|error| AgentError::fault("Goal", error.to_string()))?;
        if let Some(event) = &event {
            let mut state = self.state.lock().unwrap();
            state.last_write = state.last_write.max(event.sequence);
        }
        Ok(event)
    }

    async fn await_fold(&self) -> Result<(), AgentError> {
        let target = self.state.lock().unwrap().last_write;
        if target == 0 {
            return Ok(());
        }
        let mut stepped = self.stepped.subscribe();
        loop {
            if *stepped.borrow_and_update() >= target {
                return Ok(());
            }
            tokio::select! {
                result = stepped.changed() => {
                    if result.is_err() {
                        return Err(AgentError::Reloading("Goal".into()));
                    }
                }
                _ = self.stop.cancelled() => {
                    return Err(AgentError::Closed(self.branch_id.clone()));
                }
            }
        }
    }

    async fn change(self: &Arc<Self>, change: Change) -> Result<u64, GoalLineFailure> {
        if let Some(error) = change.invalid() {
            return Err(GoalLineFailure::InvalidInput(error.to_string()));
        }
        let (reply, result) = tokio::sync::oneshot::channel();
        let owner = self.clone();
        self.tasks.spawn(async move {
            let _ = reply.send(owner.change_inner(change).await);
        });
        result
            .await
            .map_err(|_| GoalLineFailure::Closed("Goal".into()))?
    }

    async fn change_inner(self: &Arc<Self>, change: Change) -> Result<u64, GoalLineFailure> {
        if self.stopped() {
            return Err(GoalLineFailure::Closed(self.branch_id.clone()));
        }
        let _write = self.write_guard().await?;
        let check_run = |state: &State| {
            if let Change::Pause { run: Some(run) } = &change
                && (!state.fold.running() || state.runs.cached(*run) != Some(GoalRun::Active))
            {
                return Err(GoalLineFailure::RunNotActive(self.branch_id.clone()));
            }
            Ok(())
        };
        if matches!(change, Change::Pause { run: Some(_) }) {
            check_run(&self.state.lock().unwrap())?;
        }
        let result: Result<u64, GoalLineFailure> = async {
            self.settle_decisions().await?;
            #[cfg(feature = "testing")]
            crate::testing::stage_held(
                &self.session_id,
                &self.branch_id,
                crate::testing::Stage::Change,
                self.timeline.committed(),
            )
            .await;
            let events = loop {
                if matches!(change, Change::Set { .. } | Change::Resume) {
                    self.load_current_work().await?;
                }
                let head = self.write_deferred().await?;
                let trigger = change.trigger(&self.branch_id);
                let (objective, state, judge, live, decisions) = {
                    let lock = self.state.lock().unwrap();
                    if self.timeline.committed() != head {
                        continue;
                    }
                    check_run(&lock)?;
                    let (attrs, op) = fold::change_of(&trigger.blocks)
                        .expect("a change carries its own trigger marker");
                    if op == "blocked" && lock.fold.state.reason() == Some("user") {
                        return Err(GoalLineFailure::RunNotActive(self.branch_id.clone()));
                    }
                    let (objective, mut state, mut judge) = lock.fold.after_change(op, &attrs);
                    if objective.is_none() {
                        state = text::State::None;
                        judge = text::Judge::Model;
                    }
                    (
                        objective,
                        state,
                        judge,
                        lock.fold.live,
                        lock.decisions.clone(),
                    )
                };
                if decisions.is_cancelled() {
                    return Err(GoalLineFailure::Cancelled("Goal command superseded".into()));
                }
                if matches!(change, Change::Resume) && objective.is_none() {
                    return Err(GoalLineFailure::NoGoal(self.branch_id.clone()));
                }
                let trigger_id = trigger
                    .submission_id
                    .clone()
                    .expect("Goal inputs carry a submission id");
                let operation = match &change {
                    Change::Set { .. } => "set",
                    Change::Edit { .. } => "edit",
                    Change::Pause { .. } => "pause",
                    Change::Resume => "resume",
                    Change::Clear => "clear",
                    Change::Report {
                        completed: true, ..
                    } => "completed",
                    Change::Report {
                        completed: false, ..
                    } => "blocked",
                };
                let record = text::state(
                    &self.branch_id,
                    objective.as_deref(),
                    state.clone(),
                    judge,
                    text::Answered::Trigger(&trigger_id),
                    live,
                    &self.texts,
                );
                #[cfg(feature = "testing")]
                crate::testing::stage_held(
                    &self.session_id,
                    &self.branch_id,
                    crate::testing::Stage::Batch,
                    head,
                )
                .await;
                let business = if matches!(
                    &change,
                    Change::Report {
                        completed: true,
                        ..
                    }
                ) && judge == text::Judge::Evaluator
                {
                    None
                } else {
                    Some(recovery::BusinessState::new(
                        operation, objective, state, judge, None,
                    ))
                };
                let Some(events) = self.append_business_if_head(
                    vec![record, trigger],
                    business,
                    Some(1),
                    head,
                    None,
                )?
                else {
                    continue;
                };
                break events;
            };
            let sequence = events
                .iter()
                .rev()
                .find(|event| matches!(event.kind, EventKind::InputMessage(_)))
                .expect("the change trigger")
                .sequence;
            let mut lock = self.state.lock().unwrap();
            lock.recorded = lock.recorded.max(sequence);
            lock.written.insert(sequence);
            lock.last_write = lock.last_write.max(sequence);
            drop(lock);
            Ok(sequence)
        }
        .await;
        match &result {
            Ok(_) => self.resume_settlement(),
            Err(_) => {
                self.release_settlement();
            }
        }
        result
    }

    fn task<F>(self: &Arc<Self>, key: String, retry: Option<Retry>, work: F) -> Admission
    where
        F: FnOnce(Arc<Self>) -> BoxFuture<'static, Result<(), AgentError>> + Send + 'static,
    {
        if self.stopped() {
            return Admission::Taken;
        }
        let (decision_task, decisions) = {
            let mut state = self.state.lock().unwrap();
            if state.terminating {
                return Admission::Held;
            }
            if !state.in_flight.insert(key.clone()) {
                if let Some(retry) = retry {
                    state.retry.insert(key, retry);
                }
                return Admission::Taken;
            }
            (state.decision_tasks.token(), state.decisions.clone())
        };
        let owner = self.clone();
        let phase = self.phase.clone();
        self.work.spawn(async move {
            let _decision_task = decision_task;
            let active = tokio::select! {
                active = phase.activated() => active,
                _ = owner.stop.cancelled() => false,
            };
            if active
                && !owner.stopped()
                && let Err(error) = tokio::select! {
                    biased;
                    _ = decisions.cancelled() => Ok(()),
                    _ = owner.stop.cancelled() => Ok(()),
                    result = work(owner.clone()) => result,
                }
            {
                tracing::warn!(key = %key, %error, "Goal write failed");
            }
            let retry = {
                let mut state = owner.state.lock().unwrap();
                state.in_flight.remove(&key);
                state.retry.remove(&key)
            };
            if decisions.is_cancelled() && owner.write_status.borrow().is_ok() {
                owner.resume_decisions();
            }
            match retry {
                Some(Retry::TurnEnd) => owner.decide_end(),
                Some(Retry::Settle) => owner.settle_deferred(),
                None => {}
            }
        });
        Admission::Taken
    }

    async fn limit(&self) -> Result<Option<u64>, ()> {
        let snapshot = match self
            .settings
            .read_user(
                ReadUser {
                    source: SOURCE.into(),
                    scope: SettingsScope::User,
                },
                dim_agent_capabilities::host::cancelled_on(&self.stop),
            )
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(%error, "Goal settings read failed");
                return Err(());
            }
        };
        match serde_json::from_value::<Document>(snapshot.document) {
            Ok(document) => Ok(document.max_continuations),
            Err(error) => {
                tracing::warn!(%error, "Goal settings document is invalid");
                Err(())
            }
        }
    }

    async fn rebuild(self: &Arc<Self>) -> Result<u64, AgentError> {
        let through = self.timeline.committed();
        self.publication(through).await?;
        let opening = self.opening(through).await?;
        let query = |query| -> BoxFuture<'_, _> { Box::pin(self.timeline.query(query)) };
        let mut fold = crate::read::load(
            &self.branch_id,
            opening.map(|(at, _)| at),
            through,
            &query,
            &self.stop,
        )
        .await?;
        crate::read::pause_reloaded(&mut fold);
        if let Some((at, true)) = opening {
            fold.copied_live = Some(self.copied_keys(at).await?);
        }
        {
            let mut state = self.state.lock().unwrap();
            state.fold = fold;
            state.start = opening.map(|(at, _)| at);
            state.source_through = through;
        }
        self.stepped.send_replace(through);
        let previous = self.clone();
        self.work.spawn(async move {
            let active = tokio::select! {
                active = previous.phase.activated() => active,
                _ = previous.stop.cancelled() => false,
            };
            if !active {
                return;
            }
            let active = tokio::select! {
                active = previous.session.activated() => active,
                _ = previous.stop.cancelled() => false,
            };
            if !active {
                return;
            }
            for info in previous
                .tree
                .directory()
                .lines
                .into_iter()
                .map(|entry| entry.info)
            {
                let Some(BranchSource::Host { operation_id }) = info.source else {
                    continue;
                };
                if info.parent.as_deref() != Some(previous.branch_id.as_str())
                    || info.create_anchor.is_none_or(|at| at > through)
                    || fold::evaluation_of_operation(&operation_id).is_none()
                {
                    continue;
                }
                let end = previous
                    .tree
                    .end(info.id, BranchSource::Host { operation_id }, None);
                let result = tokio::select! {
                    result = end => result,
                    _ = previous.stop.cancelled() => return,
                };
                if let Err(error) = result
                    && !matches!(error, AgentError::BranchEnded(_))
                {
                    previous.dispatcher.fail(error.into());
                    return;
                }
            }
        });
        if let Some((at, _)) = opening {
            self.decide_start(at);
        }
        Ok(through)
    }

    async fn publication(&self, through: u64) -> Result<(), AgentError> {
        self.timeline
            .published(through)
            .await
            .map_err(AgentError::from)
    }

    async fn current<T>(
        &self,
        snapshot: impl FnOnce(&State, GoalRead) -> T,
    ) -> Result<T, AgentError> {
        if self.stopped() {
            return Err(AgentError::Closed(self.branch_id.clone()));
        }
        self.await_fold().await?;
        let mut through = self.timeline.committed();
        let mut write_status = self.write_status.subscribe();
        loop {
            if let Some(error) = self
                .dispatcher
                .dispatch()
                .failure
                .map(AgentError::from)
                .or_else(|| self.timeline.failure().map(AgentError::from))
            {
                return Err(error);
            }
            write_status.borrow_and_update().clone()?;
            if self.dispatcher.sequence() >= through {
                let state = self.state.lock().unwrap();
                if state.source_through > through {
                    through = self.timeline.committed();
                    continue;
                }
                return Ok(snapshot(
                    &state,
                    crate::read::view(&self.branch_id, through, &state.fold),
                ));
            }
            tokio::select! {
                result=self.dispatcher.reached(through)=>result.map_err(AgentError::from)?,
                result=write_status.changed()=>result.map_err(|_|AgentError::Closed("Goal".into()))?,
                _=self.stop.cancelled()=>return Err(AgentError::Closed("Goal".into())),
            }
        }
    }

    fn append_business_if_head(
        &self,
        inputs: Vec<InputMessageData>,
        mut business: Option<recovery::BusinessState>,
        trigger: Option<usize>,
        head: u64,
        answers: Option<Answers>,
    ) -> Result<Option<Vec<Arc<AgentEvent>>>, AgentError> {
        let admitted = if trigger.is_some() {
            Some(self.tree.line(self.branch_id.clone())?)
        } else {
            None
        };
        let mut drafts = Vec::with_capacity(inputs.len() + 1);
        for input in inputs {
            input
                .validate()
                .map_err(|error| AgentError::InvalidInput(error.into()))?;
            drafts.push(
                EventDraft::new(EventKind::InputMessage(input))
                    .with_id(uuid::Uuid::now_v7().to_string()),
            );
        }
        if let Some(business) = business.as_mut() {
            if let Some(index) = trigger {
                business.input_id = drafts[index].id.clone();
            }
            drafts.push(business.draft()?);
        }
        if admitted
            .as_ref()
            .is_some_and(|admitted| admitted.state != dim_agent_runtime::BranchDirectoryState::Open)
        {
            return Err(AgentError::BranchEnded(self.branch_id.clone()));
        }
        // Written only at `head`; `last_write` is recorded under the state
        // lock held across the write.
        let mut state = self.state.lock().unwrap();
        if let Some(business) = &business
            && let Some(stop) = state.runs.stop(business, &state.fold, answers)?
        {
            drafts.insert(0, stop);
        }
        let events = self.timeline.append_at(head, drafts)?;
        if let Some(events) = &events {
            state.last_write = events.last().expect("batch").sequence;
        }
        Ok(events)
    }

    async fn pause_closing(&self) -> Result<(), AgentError> {
        let _write = self.write.lock().await;
        let Some(head) = self.catch_up().await? else {
            return Ok(());
        };
        let (objective, judge, live, evaluations) = {
            let state = self.state.lock().unwrap();
            if !state.fold.running() {
                return Ok(());
            }
            (
                state.fold.objective.clone(),
                state.fold.judge,
                state.fold.live,
                state.fold.evaluations.values().cloned().collect::<Vec<_>>(),
            )
        };
        #[cfg(feature = "testing")]
        crate::testing::stage_held(
            &self.session_id,
            &self.branch_id,
            crate::testing::Stage::Closing,
            head,
        )
        .await;
        let status = text::State::Paused("interrupted_unload".into());
        let input = text::state(
            &self.branch_id,
            objective.as_deref(),
            status.clone(),
            judge,
            text::Answered::Sequence(head),
            live,
            &self.texts,
        );
        let Some(events) = self.append_business_if_head(
            vec![input],
            Some(recovery::BusinessState::new(
                "pause",
                objective,
                status.clone(),
                judge,
                None,
            )),
            None,
            head,
            None,
        )?
        else {
            return Ok(());
        };
        for branch in evaluations {
            if self.scope.phase() >= dim_agent_runtime::SessionPhase::Closing {
                break;
            }
            match self
                .tree
                .end(
                    branch,
                    BranchSource::Host {
                        operation_id: "goal:closing".into(),
                    },
                    None,
                )
                .await
            {
                Ok(()) | Err(AgentError::BranchEnded(_)) => (),
                Err(error) => return Err(error),
            }
        }
        self.publication(events.last().expect("paused state").sequence)
            .await?;
        self.state.lock().unwrap().fold.state = status;
        Ok(())
    }

    async fn opening(&self, through: u64) -> Result<Option<(u64, bool)>, AgentError> {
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
                        values: vec!["branch/start".into(), "session/forked".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["position.sequence".into(), "kind".into()],
                    },
                    group_by: Vec::new(),
                    pick: Some(QueryPick::Last),
                    order_by: vec![QueryOrder {
                        key: QueryOrderKey::Position,
                        direction: TimelineQueryDirection::Descending,
                    }],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("opening fields return rows")
        };
        Ok(rows.first().map(|row| {
            let [
                QueryValue::Value { value: sequence },
                QueryValue::Value { value: kind },
            ] = row.values.as_slice()
            else {
                unreachable!("opening fields exist")
            };
            (
                sequence.as_u64().expect("event sequence"),
                kind == "session/forked",
            )
        }))
    }

    async fn copied_keys(&self, opening: u64) -> Result<Live, AgentError> {
        let through = opening.saturating_sub(1);
        let mut live = Live::default();
        for (key, slot) in [
            (text::STATE_KEY, &mut live.state),
            (text::OBJECTIVE_KEY, &mut live.objective),
            (text::STATUS_KEY, &mut live.status),
        ] {
            *slot = self
                .key_at(&self.branch_id, through, key, true)
                .await?
                .unwrap_or(false);
        }
        Ok(live)
    }

    async fn key_at(
        &self,
        branch: &str,
        through: u64,
        key: &str,
        include_publishing: bool,
    ) -> Result<Option<bool>, AgentError> {
        if through == 0 {
            return Ok(None);
        }
        let mut query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(through),
            include_publishing,
            query: QuerySpec {
                filter: Some(live_inputs(key_block(key))),
                select: QuerySelect::Fields {
                    fields: vec!["data.blocks".into()],
                },
                group_by: vec![],
                pick: None,
                order_by: vec![QueryOrder {
                    key: QueryOrderKey::Position,
                    direction: TimelineQueryDirection::Descending,
                }],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(INHERITED_PAGE).unwrap(),
                after: None,
            }),
        };
        loop {
            let reply = if branch == self.branch_id {
                self.timeline.query(query.clone()).await?
            } else {
                self.tree.read(branch.to_owned(), query.clone()).await?
            };
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("key fields return rows")
            };
            for row in rows {
                let [QueryValue::Value { value: blocks }] = row.values.as_slice() else {
                    unreachable!("input blocks exist")
                };
                let blocks: Vec<InputBlock> = serde_json::from_value(blocks.clone())
                    .expect("input blocks follow their event contract");
                for block in blocks.iter().rev() {
                    let InputBlock::Raw {
                        text: raw,
                        key: block_key,
                        retire,
                    } = block;
                    if block_key.as_deref() == Some(key) && text::marker(raw).is_some() {
                        return Ok(Some(!retire));
                    }
                }
            }
            query.page.as_mut().unwrap().after = reply.next;
            if query.page.as_ref().unwrap().after.is_none() {
                return Ok(None);
            }
        }
    }

    async fn ingest(self: &Arc<Self>, event: &AgentEvent) -> Result<(), AgentError> {
        let sequence = event.sequence;
        if let EventKind::Extension(data) = &event.kind
            && data.key() == recovery::KEY
        {
            let business = recovery::BusinessState::decode(data.data().clone())?;
            let mut state = self.state.lock().unwrap();
            state.runs.change(sequence, &business);
            business.apply(&mut state.fold);
            state.fold.state_after = sequence;
            state.fold.record_after = sequence;
            state.source_through = sequence;
            self.stepped.send_replace(sequence);
            return Ok(());
        }
        #[cfg(feature = "testing")]
        {
            match &event.kind {
                EventKind::TurnStart(_) => {
                    crate::testing::fold_turn_start(&self.session_id, &self.branch_id, sequence)
                }
                EventKind::InputMessage(_) => {
                    crate::testing::fold_input(&self.session_id, &self.branch_id, sequence)
                }
                _ => {}
            }
        }
        let batch_end = if matches!(event.kind, EventKind::InputMessage(_)) {
            self.timeline.batch_end_at(sequence).await?
        } else {
            sequence
        };
        let turn_start = {
            let mut state = self.state.lock().unwrap();
            let State { fold, runs, .. } = &mut *state;
            let turn_start = fold.turn_start;
            fold.apply(event);
            runs.observe(event, batch_end, fold)?;
            if fold::is_opening(&event.kind) {
                state.start = Some(sequence);
            }
            let start = state.start;
            state.fold.compact(start);
            state.source_through = sequence;

            let recorded = state.recorded;
            let State { fold, written, .. } = &mut *state;
            written.retain(|after| *after == recorded || fold.needs_decision(*after, start));
            self.stepped.send_replace(sequence);
            turn_start
        };
        if fold::is_opening(&event.kind) {
            self.decide_start(sequence);
            return Ok(());
        }
        match &event.kind {
            EventKind::BranchCreateFailed(data) => {
                let branch = match data {
                    dim_agent_types::BranchCreateFailedData::Failed { branch, .. } => branch,
                    dim_agent_types::BranchCreateFailedData::Cancelled { branch, .. } => branch,
                };
                let evaluation = self.state.lock().unwrap().fold.evaluation_of(branch);
                if let Some(evaluation) = evaluation {
                    self.evaluation_failed(evaluation, sequence);
                }
            }
            EventKind::BranchCreate(_) => self.settle(),
            EventKind::BranchEnded(data) => {
                let evaluation = self.state.lock().unwrap().fold.evaluation_of(&data.branch);
                if let Some(evaluation) = evaluation {
                    let state = self.state.lock().unwrap();
                    if state.fold.is_current(evaluation)
                        && !state.fold.conclusions.contains_key(&evaluation)
                    {
                        drop(state);
                        self.evaluation_failed(evaluation, sequence);
                    }
                }
            }
            EventKind::InputDeleted(_) => self.settle_deferred(),
            EventKind::TurnEnd(data) => self.turn_decision(sequence, turn_start, data.clone()),
            EventKind::StopInterrupt(data) if data.scope == InterruptScope::Turn => {
                self.interrupted(sequence)
            }
            EventKind::InputMessage(data) => {
                if let Some(conclusion) = data.blocks.first().and_then(|block| match block {
                    InputBlock::Raw { text, .. } => fold::conclusion_of(text),
                }) {
                    self.conclude(sequence, conclusion);
                }
                self.answer_change();
                self.settle();
            }
            EventKind::ExecEnded(data) if data.status == ExecStatus::Cancelled => {
                self.settle_deferred()
            }
            _ => {}
        }
        Ok(())
    }

    fn settle_deferred(self: &Arc<Self>) {
        let pending = {
            let state = self.state.lock().unwrap();
            let fold = &state.fold;
            if !(fold.running() && !fold.turn_open() && !fold.pending_driving()) {
                return;
            }
            fold.pending_conclusion()
                .filter(|_| !fold.open_tasks())
                .map(|(sequence, conclusion)| (sequence, conclusion.clone()))
        };
        match pending {
            Some((sequence, conclusion)) => self.conclude(sequence, conclusion),
            None => self.decide_end(),
        }
    }

    fn decide_start(self: &Arc<Self>, at: u64) {
        let (decided, local_blocks, copied) = {
            let state = self.state.lock().unwrap();
            (
                state.fold.is_decided(at),
                state.fold.local_blocks,
                state.fold.copied_live,
            )
        };
        if decided || local_blocks > 0 {
            return;
        }
        if let Some(live) = copied {
            if live.any() {
                self.started_clear(at, live);
            }
            return;
        }
        self.task(format!("start:{at}"), None, move |owner| {
            Box::pin(async move {
                let live = owner.inherited_keys().await?;
                if live.any() {
                    owner.started_clear(at, live);
                }
                Ok(())
            })
        });
    }

    fn started_clear(self: &Arc<Self>, at: u64, live: Live) {
        self.task(format!("clear:{at}"), None, move |owner| {
            Box::pin(async move {
                let _write = owner.write_guard().await?;
                let write = {
                    let state = owner.state.lock().unwrap();
                    !state.fold.is_decided(at)
                        && state.fold.local_blocks == 0
                        && state.fold.last_change == 0
                };
                if !write {
                    return Ok(());
                }
                owner
                    .write(text::start_clear(&owner.branch_id, at, live))
                    .await?;
                let mut state = owner.state.lock().unwrap();
                state.recorded = state.recorded.max(at);
                Ok(())
            })
        });
    }

    fn interrupted(self: &Arc<Self>, at: u64) {
        self.task(format!("interrupt:{at}"), None, move |owner| {
            Box::pin(async move {
                let reason = {
                    let state = owner.state.lock().unwrap();
                    match fold::decide_interrupt(&state.fold, at) {
                        Some(Decision::Pause { reason }) => reason,
                        _ => return Ok(()),
                    }
                };
                owner
                    .record(
                        at,
                        Some(text::State::Paused(reason.to_owned())),
                        Answers::Interrupt,
                    )
                    .await
                    .map(|_| ())
            })
        });
    }

    async fn record(
        self: &Arc<Self>,
        after: u64,
        status: Option<text::State>,
        answers: Answers,
    ) -> Result<bool, AgentError> {
        let (reply, result) = tokio::sync::oneshot::channel();
        let owner = self.clone();
        self.tasks.spawn(async move {
            let result = owner.record_inner(after, status, answers).await;
            #[cfg(feature = "testing")]
            crate::testing::stage_held(
                &owner.session_id,
                &owner.branch_id,
                crate::testing::Stage::Released,
                after,
            )
            .await;
            if let Err(Err(error)) = reply.send(result) {
                tracing::warn!(%error, "Goal terminal state could not be saved");
                let _ = owner.write_status.send_replace(Err(error));
                #[cfg(feature = "testing")]
                crate::testing::stage_held(
                    &owner.session_id,
                    &owner.branch_id,
                    crate::testing::Stage::Published,
                    after,
                )
                .await;
            }
        });
        result
            .await
            .map_err(|_| AgentError::Closed("Goal".into()))?
    }

    async fn record_inner(
        self: &Arc<Self>,
        after: u64,
        status: Option<text::State>,
        answers: Answers,
    ) -> Result<bool, AgentError> {
        #[cfg(feature = "testing")]
        crate::testing::stage_held(
            &self.session_id,
            &self.branch_id,
            crate::testing::Stage::Writer,
            after,
        )
        .await;
        let _write = self.write_guard().await?;
        {
            let state = self.state.lock().unwrap();
            if state.answered(after) {
                return Ok(true);
            }
            if state.stale(after, answers) {
                return Ok(false);
            }
        }
        let result = self.write_record(after, status, answers).await;
        match &result {
            Ok(true) => self.resume_settlement(),
            Ok(false) => {
                self.resume_settlement();
                if self.write_status.borrow().is_ok() {
                    self.resume_decisions();
                }
            }
            Err(_) => {
                self.release_settlement();
            }
        }
        result?;
        Ok(true)
    }

    async fn write_record(
        self: &Arc<Self>,
        after: u64,
        status: Option<text::State>,
        answers: Answers,
    ) -> Result<bool, AgentError> {
        self.settle_decisions().await?;
        self.write_status.borrow().clone()?;
        #[cfg(feature = "testing")]
        crate::testing::stage_held(
            &self.session_id,
            &self.branch_id,
            crate::testing::Stage::Record,
            after,
        )
        .await;
        loop {
            let through = self.await_dispatched().await?;
            let (objective, status, judge, live) = {
                let state = self.state.lock().unwrap();
                if self.timeline.committed() != through {
                    continue;
                }
                if state.stale(after, answers) {
                    return Ok(false);
                }
                let status = match status.clone() {
                    Some(status) => status,
                    None => match answers.pause(&state.fold, after) {
                        Some(reason) => text::State::Paused(reason.to_owned()),
                        None => state.fold.state.clone(),
                    },
                };
                (
                    state.fold.objective.clone(),
                    status,
                    state.fold.judge,
                    state.fold.live,
                )
            };
            let operation = match &status {
                text::State::Active => "resume",
                text::State::Paused(_) => "pause",
                text::State::Completed(_) => "completed",
                text::State::Blocked(_) => "blocked",
                text::State::None => "clear",
            };
            let input = text::state(
                &self.branch_id,
                objective.as_deref(),
                status.clone(),
                judge,
                text::Answered::Sequence(after),
                live,
                &self.texts,
            );
            let business = recovery::BusinessState::new(operation, objective, status, judge, None);
            #[cfg(feature = "testing")]
            crate::testing::stage_held(
                &self.session_id,
                &self.branch_id,
                crate::testing::Stage::Append,
                after,
            )
            .await;
            if self
                .append_business_if_head(vec![input], Some(business), None, through, Some(answers))?
                .is_none()
            {
                continue;
            }
            let mut state = self.state.lock().unwrap();
            state.written.insert(after);
            state.recorded = state.recorded.max(after);
            return Ok(true);
        }
    }

    async fn catch_up(&self) -> Result<Option<u64>, AgentError> {
        if self.state.lock().unwrap().closing_grace {
            let through = self.timeline.committed();
            return Ok((self.dispatcher.sequence() >= through).then_some(through));
        }
        let through = self.timeline.committed();
        let stepped = async {
            match self.dispatcher.reached(through).await {
                Ok(()) => Ok((self.timeline.committed() == through).then_some(through)),
                Err(dim_agent_runtime::SessionFault::Closed(_)) => Ok(None),
                Err(fault) => Err(fault.into()),
            }
        };
        let result = tokio::time::timeout(CLOSING_GRACE, stepped)
            .await
            .unwrap_or(Ok(None));
        self.state.lock().unwrap().closing_grace = true;
        result
    }

    async fn settle_decisions(&self) -> Result<(), AgentError> {
        let previous = {
            let mut state = self.state.lock().unwrap();
            state.terminating = true;
            state.decisions.cancel();
            state.decisions = CancellationToken::new();
            std::mem::take(&mut state.decision_tasks)
        };
        previous.close();
        previous.wait().await;
        self.await_fold().await
    }

    async fn write_deferred(self: &Arc<Self>) -> Result<u64, AgentError> {
        loop {
            let through = self.await_dispatched().await?;
            let mut deferred = std::mem::take(&mut self.state.lock().unwrap().deferred);
            if deferred.is_empty() {
                return Ok(through);
            }
            while let Some(record) = deferred.pop_front() {
                let status = record.status.clone();
                if let Err(error) = self
                    .write_record(record.after, Some(status), record.answers)
                    .await
                {
                    let mut state = self.state.lock().unwrap();
                    deferred.push_front(record);
                    deferred.append(&mut state.deferred);
                    state.deferred = deferred;
                    return Err(error);
                }
            }
        }
    }

    fn answer_change(self: &Arc<Self>) {
        let Some(last) = self.state.lock().unwrap().fold.pending_change() else {
            return;
        };
        self.task(format!("state:{last}"), None, move |owner| {
            Box::pin(async move { owner.record(last, None, Answers::Change).await.map(|_| ()) })
        });
    }

    async fn created(&self, after: u64) -> Result<bool, AgentError> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: Some(dim_agent_types::TimelinePosition {
                    branch_id: self.branch_id.clone(),
                    sequence: after,
                }),
                through: Some(self.timeline.committed()),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["branch/create".into()],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "data.source.operation_id".into(),
                                },
                                values: vec![fold::evaluation_operation(after).into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Exists,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: None,
            })
            .await?;
        let QueryOutput::Exists { exists } = reply.result else {
            unreachable!("existence selection returns a boolean")
        };
        Ok(exists)
    }

    async fn turn_had_tool_call(&self, turn_start: u64, turn_id: &str) -> Result<bool, AgentError> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: Some(dim_agent_types::TimelinePosition {
                    branch_id: self.branch_id.clone(),
                    sequence: turn_start,
                }),
                through: Some(self.timeline.committed()),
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
                                value: QueryOperand::Field {
                                    path: "data.turn_id".into(),
                                },
                                values: vec![turn_id.into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Exists,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: None,
            })
            .await?;
        let QueryOutput::Exists { exists } = reply.result else {
            unreachable!("existence selection returns a boolean")
        };
        Ok(exists)
    }

    async fn claim_evaluation(&self, after: u64) -> Result<Option<(String, String)>, AgentError> {
        loop {
            let through = self.await_dispatched().await?;
            let mut state = self.state.lock().unwrap();
            if self.timeline.committed() != through {
                continue;
            }
            if !fold::decide_evaluation(&state.fold, after) {
                return Ok(None);
            }
            let summary = state
                .fold
                .pending_request()
                .map(|request| request.summary.clone())
                .expect("an evaluation decision names a pending request");
            let objective = state.fold.objective.clone().unwrap_or_default();
            let State { fold, runs, .. } = &mut *state;
            runs.evaluating(fold.turn_end.as_ref().expect("evaluated turn"));
            fold.start_evaluation(after);
            return Ok(Some((summary, objective)));
        }
    }

    async fn evaluate_turn_end(self: &Arc<Self>, after: u64) -> Result<bool, AgentError> {
        let Some((summary, objective)) = self.claim_evaluation(after).await? else {
            return Ok(false);
        };
        #[cfg(feature = "testing")]
        crate::testing::stage_held(
            &self.session_id,
            &self.branch_id,
            crate::testing::Stage::Create,
            after,
        )
        .await;
        let cancel = self.stop.clone();
        let cancelled: Arc<dyn Fn() -> BoxFuture<'static, Result<(), rutis::Error>> + Send + Sync> =
            Arc::new(move || {
                let cancel = cancel.clone();
                Box::pin(async move {
                    cancel.cancelled().await;
                    Ok(())
                })
            });
        let options = BranchOptions {
            prompt: text::evaluator_prompt(
                &self.branch_id,
                &after.to_string(),
                &objective,
                &summary,
            ),
            source: BranchSource::Host {
                operation_id: fold::evaluation_operation(after),
            },
            title: None,
        };
        let created = self
            .tree
            .create(
                dim_agent_capabilities::timeline_tree::CreateLine {
                    creation_key: None,
                    parent: self.branch_id.clone(),
                    at: after,
                    options,
                    open: None,
                },
                cancelled,
            )
            .await;
        if let Err(error) = &created {
            tracing::warn!(branch_id = %self.branch_id, evaluation = after, %error, "Goal evaluator creation failed");
        }
        if created.is_err()
            && !self.stopped()
            && !self.created(after).await?
            && self.state.lock().unwrap().fold.is_current(after)
        {
            self.record(
                after,
                Some(text::State::Paused("evaluation_failed".to_owned())),
                Answers::EvaluationFailed(after),
            )
            .await?;
        }
        self.settle();
        Ok(true)
    }

    async fn do_turn_end(self: &Arc<Self>, after: u64) -> Result<(), AgentError> {
        let result = self.do_turn_end_inner(after).await;
        #[cfg(feature = "testing")]
        crate::testing::stage_held(
            &self.session_id,
            &self.branch_id,
            crate::testing::Stage::Done,
            after,
        )
        .await;
        result
    }

    async fn do_turn_end_inner(self: &Arc<Self>, after: u64) -> Result<(), AgentError> {
        loop {
            #[cfg(feature = "testing")]
            crate::testing::stage_held(
                &self.session_id,
                &self.branch_id,
                crate::testing::Stage::Decision,
                after,
            )
            .await;
            let evaluation = {
                let state = self.state.lock().unwrap();
                if state.fold.turn_end.as_ref().map(|end| end.sequence) != Some(after) {
                    return Ok(());
                }
                fold::decide_evaluation(&state.fold, after)
            };
            if evaluation && self.evaluate_turn_end(after).await? {
                return Ok(());
            }
            let Ok(limit) = self.limit().await else {
                return Ok(());
            };
            if self.stopped() {
                return Ok(());
            }
            let progress = {
                let (end, open) = {
                    let state = self.state.lock().unwrap();
                    if !state.fold.turn_end_stands(after) {
                        return Ok(());
                    }
                    (state.fold.turn_end.clone(), state.fold.open_tasks())
                };
                let Some(end) = end else {
                    return Ok(());
                };
                if open || !end.continuation_driven {
                    None
                } else if self
                    .turn_had_tool_call(end.turn_start, &end.turn_id)
                    .await?
                {
                    Some(fold::Progress::ToolCall)
                } else {
                    Some(fold::Progress::NoToolCall)
                }
            };
            if self.stopped() {
                return Ok(());
            }
            let write = self.write_guard().await?;
            let decision = {
                let state = self.state.lock().unwrap();
                state.fold.turn_end_decision(after, limit, progress)
            };
            let Some(decision) = decision else {
                return Ok(());
            };
            #[cfg(feature = "testing")]
            crate::testing::write_held(&self.session_id, &self.branch_id, after).await;
            match decision {
                Decision::Pause { .. } => {
                    drop(write);
                    if self
                        .record(after, None, Answers::TurnEnd { limit, progress })
                        .await?
                    {
                        return Ok(());
                    }
                }
                Decision::Continuation { .. } => loop {
                    let through = self.await_dispatched().await?;
                    let (evaluation, decision) = {
                        let state = self.state.lock().unwrap();
                        if self.timeline.committed() != through {
                            continue;
                        }
                        (
                            fold::decide_evaluation(&state.fold, after),
                            state.fold.turn_end_decision(after, limit, progress),
                        )
                    };
                    if evaluation {
                        drop(write);
                        self.evaluate_turn_end(after).await?;
                        return Ok(());
                    }
                    let Some(Decision::Continuation { count, idle }) = decision else {
                        return Ok(());
                    };
                    let input =
                        text::continuation(&self.branch_id, count, limit, idle, after, &self.texts);
                    if self.write_if_head(input, through).await?.is_some() {
                        return Ok(());
                    }
                },
            }
        }
    }

    fn decide_end(self: &Arc<Self>) {
        let end = self.state.lock().unwrap().fold.turn_end.clone();
        let Some(TurnEnd { sequence, .. }) = end else {
            return;
        };
        let interrupt = self.state.lock().unwrap().fold.interrupt_after(sequence);
        if let Some(interrupt) = interrupt {
            self.interrupted(interrupt);
            return;
        }
        let decide = {
            let state = self.state.lock().unwrap();
            state.fold.running() && !state.fold.is_decided(sequence)
        };
        if !decide {
            return;
        }
        self.task(
            format!("turn:{sequence}"),
            Some(Retry::TurnEnd),
            move |owner| {
                Box::pin(async move {
                    owner.resolved().await;
                    let skip = {
                        let state = owner.state.lock().unwrap();
                        state.role.is_some()
                            || state.fold.turn_end.as_ref().map(|end| end.sequence)
                                != Some(sequence)
                    };
                    if owner.stopped() || skip {
                        return Ok(());
                    }
                    owner.do_turn_end(sequence).await
                })
            },
        );
    }

    fn turn_decision(self: &Arc<Self>, sequence: u64, turn_start: u64, end: TurnEndData) {
        self.task(
            format!("turn:{sequence}"),
            Some(Retry::TurnEnd),
            move |owner| {
                Box::pin(async move {
                    owner.resolved().await;
                    if owner.stopped() {
                        return Ok(());
                    }
                    let (role, decide) = {
                        let state = owner.state.lock().unwrap();
                        (
                            state.role.clone(),
                            state.fold.running() && !state.fold.is_decided(sequence),
                        )
                    };
                    if role.is_some() {
                        return owner.evaluated(sequence, turn_start, &end).await;
                    }
                    if decide {
                        owner.do_turn_end(sequence).await
                    } else {
                        Ok(())
                    }
                })
            },
        );
    }

    async fn evaluated(
        self: &Arc<Self>,
        sequence: u64,
        turn_start: u64,
        end: &TurnEndData,
    ) -> Result<(), AgentError> {
        let _write = self.write_guard().await?;
        let role = self.state.lock().unwrap().role.clone();
        let Some(role) = role else {
            return Ok(());
        };
        if self
            .state
            .lock()
            .unwrap()
            .fold
            .turn_end
            .as_ref()
            .map(|end| end.sequence)
            != Some(sequence)
        {
            return Ok(());
        }
        if !matches!(end.outcome, TurnOutcome::Completed { .. }) {
            return self
                .report(&role, "failed", "the evaluator's turn did not complete")
                .await;
        }
        let text = self.reply(turn_start, sequence, &end.turn_id).await?;
        if let Some((result, body)) = fold::reply_conclusion(&text) {
            return self.report(&role, result_name(result), &body).await;
        }
        if self.state.lock().unwrap().fold.turn_ends == 1 {
            self.write(text::evaluate_again(&self.branch_id, sequence))
                .await?;
            return Ok(());
        }
        self.report(&role, "continue", &fold::truncate(&text)).await
    }

    async fn write_line(&self, line: &str, data: InputMessageData) -> Result<(), AgentError> {
        self.write_input(line, "input", &data).await.map(|_| ())
    }

    async fn report(&self, role: &Role, result: &str, text: &str) -> Result<(), AgentError> {
        self.write_line(
            &role.branch,
            text::conclusion(
                &role.branch,
                &self.branch_id,
                &role.evaluation.to_string(),
                result,
                text,
            ),
        )
        .await
    }

    async fn reply(
        &self,
        turn_start: u64,
        through: u64,
        turn_id: &str,
    ) -> Result<String, AgentError> {
        let mut query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: Some(dim_agent_types::TimelinePosition {
                branch_id: self.branch_id.clone(),
                sequence: turn_start,
            }),
            through: Some(through),
            include_publishing: false,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["step/model-start".into()],
                        },
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "data.turn_id".into(),
                            },
                            values: vec![turn_id.into()],
                        },
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["data.request_id".into()],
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
        let reply = self.timeline.query(query.clone()).await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        let Some(row) = rows.first() else {
            return Ok(String::new());
        };
        let [QueryValue::Value { value: request }] = row.values.as_slice() else {
            unreachable!("model start has a request id")
        };
        let Some(QueryFilter::And { conditions }) = &mut query.query.filter else {
            unreachable!()
        };
        conditions[0] = QueryFilter::In {
            value: QueryOperand::Field {
                path: "kind".into(),
            },
            values: vec!["step/text".into()],
        };
        conditions.push(QueryFilter::In {
            value: QueryOperand::Field {
                path: "data.request_id".into(),
            },
            values: vec![request.clone()],
        });
        query.query.select = QuerySelect::Fields {
            fields: vec!["data.delta".into()],
        };
        query.query.pick = None;
        query.page.as_mut().unwrap().limit = NonZeroU64::new(REPLY_PAGE).unwrap();
        let mut text = String::new();
        loop {
            let reply = self.timeline.query(query.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("field selection returns rows")
            };
            for row in rows {
                let [
                    QueryValue::Value {
                        value: serde_json::Value::String(delta),
                    },
                ] = row.values.as_slice()
                else {
                    unreachable!("text event has a delta")
                };
                text.push_str(delta);
            }
            query.page.as_mut().unwrap().after = reply.next;
            if query.page.as_ref().unwrap().after.is_none() {
                return Ok(text);
            }
        }
    }

    fn evaluation_failed(self: &Arc<Self>, evaluation: u64, at: u64) {
        let paused = text::State::Paused("evaluation_failed".to_owned());
        let kept = paused.clone();
        let admission = self.task(format!("failed:{evaluation}"), None, move |owner| {
            Box::pin(async move {
                let current = owner.state.lock().unwrap().fold.is_current(evaluation);
                if !current {
                    return Ok(());
                }
                owner
                    .record(at, Some(paused), Answers::EvaluationFailed(evaluation))
                    .await
                    .map(|_| ())
            })
        });
        if admission == Admission::Held {
            self.keep_deferred(DeferredRecord {
                after: at,
                status: kept,
                answers: Answers::EvaluationFailed(evaluation),
            });
        }
    }

    fn conclude(self: &Arc<Self>, sequence: u64, conclusion: Conclusion) {
        let kept = conclusion.clone();
        let admission = self.task(
            format!("conclusion:{sequence}"),
            Some(Retry::Settle),
            move |owner| {
                Box::pin(async move {
                    let result = owner.run_conclusion(sequence, conclusion).await;
                    #[cfg(feature = "testing")]
                    crate::testing::stage_held(
                        &owner.session_id,
                        &owner.branch_id,
                        crate::testing::Stage::Done,
                        sequence,
                    )
                    .await;
                    result
                })
            },
        );
        if admission == Admission::Held
            && let Some(record) = self.report_record(sequence, &kept)
        {
            self.keep_deferred(record);
        }
    }

    fn report_record(&self, sequence: u64, conclusion: &Conclusion) -> Option<DeferredRecord> {
        let state = self.state.lock().unwrap();
        let (status, answers) = match fold::decide_conclusion(&state.fold, sequence, conclusion)? {
            ConclusionAction::Completed(text) => (text::State::Completed(text), Answers::Evaluated),
            ConclusionAction::Blocked(text) => (text::State::Blocked(text), Answers::Evaluated),
            ConclusionAction::Failed => (
                text::State::Paused("evaluation_failed".to_owned()),
                Answers::Conclusion(conclusion.evaluation),
            ),
            ConclusionAction::Continue => return None,
        };
        Some(DeferredRecord {
            after: sequence,
            status,
            answers,
        })
    }

    fn keep_deferred(&self, record: DeferredRecord) {
        self.state.lock().unwrap().deferred.push_back(record);
    }

    async fn run_conclusion(
        self: &Arc<Self>,
        sequence: u64,
        conclusion: Conclusion,
    ) -> Result<(), AgentError> {
        let evaluation = conclusion.evaluation;
        let action = {
            let state = self.state.lock().unwrap();
            fold::decide_conclusion(&state.fold, sequence, &conclusion)
        };
        let Some(action) = action else {
            return Ok(());
        };
        let named = evaluation.to_string();
        match action {
            ConclusionAction::Failed => {
                self.record(
                    sequence,
                    Some(text::State::Paused("evaluation_failed".to_owned())),
                    Answers::Conclusion(evaluation),
                )
                .await?;
            }
            ConclusionAction::Completed(text) => {
                self.record(
                    sequence,
                    Some(text::State::Completed(text)),
                    Answers::Evaluated,
                )
                .await?;
            }
            ConclusionAction::Blocked(text) => {
                self.record(
                    sequence,
                    Some(text::State::Blocked(text)),
                    Answers::Evaluated,
                )
                .await?;
            }
            ConclusionAction::Continue => {
                #[cfg(feature = "testing")]
                crate::testing::stage_held(
                    &self.session_id,
                    &self.branch_id,
                    crate::testing::Stage::Continue,
                    sequence,
                )
                .await;
                let Ok(limit) = self.limit().await else {
                    return Ok(());
                };
                if self.stopped() {
                    return Ok(());
                }
                let current = {
                    let state = self.state.lock().unwrap();
                    fold::decide_conclusion(&state.fold, sequence, &conclusion)
                        == Some(ConclusionAction::Continue)
                        && state.fold.turn_end.as_ref().map(|end| end.sequence) == Some(evaluation)
                };
                if !current {
                    return Ok(());
                }
                loop {
                    let write = self.write_guard().await?;
                    let decision = {
                        let state = self.state.lock().unwrap();
                        if state.written.contains(&sequence) {
                            return Ok(());
                        }
                        state
                            .fold
                            .evaluated_continuation(sequence, evaluation, limit)
                    };
                    match decision {
                        None => return Ok(()),
                        Some(Decision::Pause { .. }) => {
                            drop(write);
                            if self
                                .record(
                                    sequence,
                                    None,
                                    Answers::EvaluatedContinuation { evaluation, limit },
                                )
                                .await?
                            {
                                return Ok(());
                            }
                        }
                        Some(Decision::Continuation { .. }) => {
                            #[cfg(feature = "testing")]
                            crate::testing::write_held(
                                &self.session_id,
                                &self.branch_id,
                                evaluation,
                            )
                            .await;
                            loop {
                                let through = self.await_dispatched().await?;
                                let decision = {
                                    let state = self.state.lock().unwrap();
                                    if self.timeline.committed() != through {
                                        continue;
                                    }
                                    if state.written.contains(&sequence) {
                                        return Ok(());
                                    }
                                    state
                                        .fold
                                        .evaluated_continuation(sequence, evaluation, limit)
                                };
                                let Some(Decision::Continuation { count, idle }) = decision else {
                                    return Ok(());
                                };
                                let input = text::evaluated_continuation(
                                    &self.branch_id,
                                    count,
                                    limit,
                                    idle,
                                    evaluation,
                                    &named,
                                );
                                if self.state.lock().unwrap().written.contains(&sequence) {
                                    return Ok(());
                                }
                                if self.write_if_head(input, through).await?.is_some() {
                                    self.state.lock().unwrap().written.insert(sequence);
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn settle(self: &Arc<Self>) {
        let evaluations: Vec<(u64, String)> = {
            let state = self.state.lock().unwrap();
            state
                .fold
                .evaluations
                .iter()
                .map(|(evaluation, branch)| (*evaluation, branch.clone()))
                .collect()
        };
        for (evaluation, evaluator) in evaluations {
            let wanted = {
                let state = self.state.lock().unwrap();
                !state.fold.ended.contains(&evaluator)
                    && !state.fold.failed.contains(&evaluator)
                    && state.fold.wants_evaluator(evaluation)
            };
            if wanted {
                continue;
            }
            self.task(format!("settle:{evaluation}"), None, move |owner| {
                Box::pin(async move {
                    owner.resolved().await;
                    if !owner.session.activated().await {
                        return Ok(());
                    }
                    let skip = {
                        let state = owner.state.lock().unwrap();
                        state.fold.ended.contains(&evaluator)
                            || state.fold.wants_evaluator(evaluation)
                    };
                    if owner.stopped() || skip {
                        return Ok(());
                    }
                    match owner
                        .tree
                        .end(
                            evaluator.clone(),
                            BranchSource::Host {
                                operation_id: fold::evaluation_operation(evaluation),
                            },
                            None,
                        )
                        .await
                    {
                        Ok(()) | Err(AgentError::BranchEnded(_)) => Ok(()),
                        Err(error) => Err(error),
                    }
                })
            });
        }
    }

    async fn inherited_keys(&self) -> Result<Live, AgentError> {
        let mut live = Live::default();
        for (key, slot) in [
            (text::STATE_KEY, &mut live.state),
            (text::OBJECTIVE_KEY, &mut live.objective),
            (text::STATUS_KEY, &mut live.status),
        ] {
            for (branch, cut) in self.timeline.ancestors().iter().rev() {
                if let Some(value) = self.key_at(branch, *cut, key, false).await? {
                    *slot = value;
                    break;
                }
            }
        }
        Ok(live)
    }
}

fn result_name(result: fold::ConclusionKind) -> &'static str {
    match result {
        fold::ConclusionKind::Done => "done",
        fold::ConclusionKind::Continue => "continue",
        fold::ConclusionKind::Blocked => "blocked",
        fold::ConclusionKind::Failed => "failed",
    }
}

pub(crate) fn key_block(key: &str) -> QueryFilter {
    QueryFilter::And {
        conditions: vec![
            QueryFilter::Any {
                field: "data.blocks".into(),
                condition: Box::new(QueryFilter::In {
                    value: QueryOperand::Element { path: "key".into() },
                    values: vec![key.into()],
                }),
            },
            QueryFilter::TextCandidate {
                field: "data".into(),
                partition_by: vec![],
                terms: vec![key.into()],
            },
        ],
    }
}

pub(crate) fn live_inputs(condition: QueryFilter) -> QueryFilter {
    QueryFilter::And {
        conditions: vec![
            QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: vec!["input/message".into()],
            },
            condition,
            QueryFilter::Not {
                condition: Box::new(QueryFilter::Exists {
                    condition: Box::new(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["input/deleted".into()],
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
        ],
    }
}
